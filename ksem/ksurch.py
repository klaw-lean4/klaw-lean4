"""과징금 산정 사슬 검사 (결정적, LLM 없음, #224).

법률이 과징금 상한을 두고("기준액에 100분의 r을 곱한 금액을 초과하지 아니하는 범위에서",
"기준액의 k배를 초과하지 아니하는", "N원을 초과하지 아니하는 범위에서"), 시행령 별표가 산정을 단계로 나누고
(기본 단계 → 가중·감경 조정 → 부과과징금), 고시가 세부 기준을 둔 사슬이 법률 상한 안에 머무는지 본다.

한 사슬 = (법률 상한, 시행령 별표의 기본 단계 상한, 가중 단계 상한 목록, 자르는 문장이 있는 층).
판정은 Lean `KLawC.Surcharge` 가 한다: 단계 목록에 대한 일반 정리(`stages_within`, `clamp_within`)와
생성기가 낸 증인 궤적(`Wit.breaks`). 파이썬은 문구를 읽고 숫자와 증인을 낼 뿐이다.

읽기 갈림 두 개는 고르지 않고 매개변수로 남긴다.
  - adjUp: 별표가 "… 범위에서 조정한다"고만 쓴 단계가 가중을 포함하는가(포함 / 감경만)
  - sumOne: 고시의 "여러 개의 위반행위를 함께 심리하여 … 부과과징금의 한도는 … 법상 한도를 합산하여 적용한다"가
            위반행위 한 건에도 법상 한도를 적용하는가(적용 / 여러 건일 때만)
"""
import json
import os
import re
import sys
from collections import Counter
from fractions import Fraction
from math import lcm

_HERE = os.path.dirname(os.path.abspath(__file__))
if _HERE not in sys.path:
    sys.path.insert(0, _HERE)

from ktax import krw, NUMK

WS = re.compile(r"\s+")
DOTS = str.maketrans({"·": "ㆍ", "・": "ㆍ", "•": "ㆍ"})
FRAC = r"(\d[\d,]*)\s*분\s*의\s*(\d+(?:\.\d+)?)"
NOT_EXCEED = r"(?:을|를)?\s*(?:초과하지|넘지)\s*(?:아니하는|않는)\s*범위"
# 법률 쪽 상한 문구. 순서대로 처음 맞는 것.
LAW_RATE = re.compile(r"(?P<base>[^,.]{0,60}?)에\s*" + FRAC + r"\s*(?:을|를)\s*곱한\s*금액" + NOT_EXCEED)
LAW_TIMES = re.compile(r"(?P<base>[^,.]{0,60}?)의\s*(?P<k>\d+)\s*배" + NOT_EXCEED)
LAW_AMT = re.compile(r"(?P<amt>" + NUMK + r")\s*원\s*(?:" + NOT_EXCEED + r"|이하의\s*(?:범위에서\s*)?과징금|의\s*범위에서\s*과징금)")
LAW_BASE = re.compile(r"(?P<base>대통령령으로\s*정하는\s*[^,.을를]{1,40}?)" + NOT_EXCEED)
SURCH = re.compile(r"과징금을\s*부과(?:ㆍ징수)?할\s*수\s*있다|과징금을\s*부과한다")
LAWREF = re.compile(r"(?<![가-힣」])법\s*제(\d+)조(?:의(\d+))?(?:\s*제(\d+)항)?")


def frac(den, num):
    d = krw(den)
    return Fraction(num) / d if d else None


def won(s):
    return Fraction(krw(WS.sub("", s)))


def sentences(text):
    """문장 단위: 괄호 안의 '다.' 에서는 자르지 않는다."""
    out, depth, cur = [], 0, []
    for k, ch in enumerate(text):
        cur.append(ch)
        depth += (ch == "(") - (ch == ")")
        if ch == "." and depth <= 0 and k and text[k - 1] == "다":
            out.append("".join(cur).strip())
            cur, depth = [], 0
    if "".join(cur).strip():
        out.append("".join(cur).strip())
    return out


def cap_of(s):
    """법률 문장 하나의 과징금 상한 → (상대인가, 값 Fraction, 기준 문구) 또는 None."""
    m = LAW_RATE.search(s)
    if m:
        v = frac(m.group(2), m.group(3))
        return (True, v, m.group("base").strip()) if v else None
    m = LAW_TIMES.search(s)
    if m:
        return True, Fraction(int(m.group("k"))), m.group("base").strip()
    m = LAW_AMT.search(s)
    if m:
        return False, won(m.group("amt")), ""
    m = LAW_BASE.search(s)
    if m:
        return True, Fraction(1), m.group("base").strip()
    return None


def law_caps(law, units):
    """법률 → {(조, 항): {"main": 상한, "fallback": 금액 상한 또는 None, "text": 원문}}.
    본문 문장의 상한이 main, '다만 …' 또는 '이 경우 …'(매출액이 없는 경우 등) 문장의 금액 상한이 fallback."""
    out = {}
    for art, para, item, text in units:
        if item or "과징금" not in text:
            continue
        main = fb = None
        viol = []
        for s in sentences(text):
            if not SURCH.search(s):
                continue
            c = cap_of(s)
            if c is None:
                continue
            if main is None and not s.startswith(("다만", "이 경우")):
                main = c
                # 위반한 조항('제3조제1항을 위반하여'): 시행령 표의 근거 칸이 이것을 적기도 한다(표시광고법 시행령 별표 1)
                viol = [(int(m.group(1)) * 1000 + int(m.group(2) or 0), int(m.group(3) or 0))
                        for m in re.finditer(r"(?<![가-힣」])제(\d+)조(?:의(\d+))?(?:\s*제(\d+)항)?", s[: s.find("과징금")])]
            elif main is not None and not c[0] and fb is None:
                fb = c
        if main is not None:
            out[(art, para)] = {"main": main, "fallback": fb, "viol": viol, "text": text}
    return out


# ------------------------------------------------------------------ 시행령 별표
BOX = re.compile(r"[│┃]")
SEP = re.compile(r"^\s*[┌├┠┏└┗┣┝]")


def table_rows(text):
    """상자 표 → 행 글 목록(칸마다 물리 줄을 공백 없이 이어 붙인 뒤 칸을 ' | ' 로 잇는다). 표 밖 글은 따로 돌려준다.
    칸 일부만 가르는 줄('│   ├──┼──┤')도 행 경계로 본다(합친 칸의 글은 위 행에 남는다)."""
    rows, outside, cur = [], [], None

    def flush():
        if cur:
            rows.append(" | ".join(WS.sub("", "".join(c)) for c in cur))

    for ln in text.split("\n"):
        part = cur is not None and "─" in ln and re.search(r"[├┼┤┠┨]", ln)
        if part:
            cells = re.split(r"[│┃├┼┤┠┨]", ln)[1:-1]
            if cells and cells[-1].strip("─━ "):  # 마지막 칸(기본 산정기준)은 이어진다: 행 경계가 아니다
                while len(cur) < len(cells):
                    cur.append([])
                for k, c in enumerate(cells):
                    if c.strip("─━ "):
                        cur[k].append(c.strip())
                continue
        if SEP.match(ln) or part:
            flush()
            cur = None if ln.lstrip()[:1] in "└┗" else []
            continue
        if cur is not None and BOX.search(ln):
            cells = BOX.split(ln)[1:-1]
            while len(cur) < len(cells):
                cur.append([])
            for k, c in enumerate(cells):
                cur[k].append(c.strip())
            continue
        outside.append(ln)
    flush()
    return rows, "\n".join(outside)


BASIC_RATE = re.compile(FRAC + r"\s*(?:을|를)\s*곱한\s*금액(?:의\s*범위(?:에서|\s*내에서|\s*안에서)|" + NOT_EXCEED + r")")
BASIC_AMT = re.compile(r"(?P<amt>" + NUMK + r")\s*원\s*(?:이내에서|의\s*범위(?:에서|\s*내에서))")
STAGE = re.compile(r"(?:산정기준|과징금|금액|산정금액)의\s*" + FRAC + r"\s*(?:의\s*)?범위(?:에서|\s*내에서|\s*안에서)")
UP_WORD = re.compile(r"가중|가산")
ADJ_WORD = re.compile(r"조정(?:한다|하되|하며|할\s*수)")
DOWN_ONLY = re.compile(r"감경|감액|줄여")
DECREE_CLAMP = re.compile(r"(?:과징금의\s*총액|부과과징금|과징금(?:의\s*금액)?)[은는이가]?\s*[^.]{0,60}?(?:초과할|넘을)\s*수\s*없다")
GOSI_CLAMP = re.compile(r"법정\s*한도액?을\s*(?:넘는|초과하는)\s*경우[^.]{0,30}법정\s*한도액?을\s*부과과징금으로")
GOSI_SUM = re.compile(r"여러\s*(?:개의\s*|유형의\s*)?위반행위를\s*함께\s*심리하여[^.]{0,200}?(?:한도|상한액?)[^.]{0,120}")


def basic_bounds(rows):
    """표 행마다 기본 단계 상한: {(법 조 코드, 항): (비율 또는 None, 금액 또는 None)}.
    행의 끝에서 둘째 칸(근거 법조문)이 가리키는 조·항의 것이다. 항이 없으면 0."""
    per = {}
    for r in rows:
        cells = r.split(" | ")
        if len(cells) < 2:
            continue
        refs = [(int(m.group(1)) * 1000 + int(m.group(2) or 0), int(m.group(3) or 0)) for m in LAWREF.finditer(cells[-2])]
        mr, ma = BASIC_RATE.search(cells[-1]), BASIC_AMT.search(cells[-1])
        if not (mr or ma):
            continue
        rate = frac(mr.group(1), mr.group(2)) if mr else None
        amt = won(ma.group("amt")) if ma else None
        for a in refs:
            per.setdefault(a, (rate, amt))
    return per


def stage_text(outside):
    """표 밖 글에서 기본 단계(가목)와 조정 단계(나목 이후) 글. 공백을 하나로."""
    # 별표 본문은 칸 폭에서 낱말 중간에 줄을 바꾼다('기본 산\n정기준'). 공백을 모두 지우고 읽는다.
    t = WS.sub("", outside)
    hs = [i for i in (t.find(w) for w in ("기본산정", "산정기준", "기본과징금")) if i >= 0]
    return t[min(hs):] if hs else None


def stages(t):
    """가중 단계 상한 목록 → [(u, 종류)] 종류: 'up'(가중·가산이 글에 있음) / 'adj'(조정만, 읽기에 따라 가중 포함).
    감경·감액만 있는 단계와 다른 금액과 견주어 큰 것을 고르는 단계('큰 금액')는 따로 알린다."""
    out, flags = [], set()
    for s in sentences(t):
        if re.search(r"큰\s*금액", s) and "범위" in s:
            flags.add("maxOther")
        for m in STAGE.finditer(s):
            u = frac(m.group(1), m.group(2))
            seg = s[m.end(): m.end() + 80]
            tail = re.split(r"하고,|하며,|하되,", seg)[0]
            if re.match(r"\s*를\s*초과할\s*수\s*없다", s[m.end() - 6: m.end() + 20]) or re.search(r"초과할\s*수\s*없다", tail[:20]):
                continue
            if UP_WORD.search(tail):
                kind = "up"
            elif ADJ_WORD.search(tail) or re.search(r"조정", tail):
                kind = "adj"
            elif DOWN_ONLY.search(tail):
                continue
            else:
                continue
            n = 2 if re.search(r"각각\s*(?:기본\s*)?(?:산정기준|과징금)", s[max(0, m.start() - 12): m.end()]) else 1
            for _ in range(n):
                out.append((u, kind))
    return out, flags


def decree_clamp(t, cap):
    """시행령 별표 안의 자르는 문장. 단계 비율 상한('100분의 50의 범위를 초과할 수 없다')은 제외."""
    for s in sentences(t):
        for m in DECREE_CLAMP.finditer(s):
            seg = m.group(0)
            if re.search(FRAC + r"\s*의\s*범위를\s*초과", seg):
                continue
            if re.search(r"법(?:\s*제\s*\d|정|률|상)|한도", seg):
                return seg
            if cap and cap[0]:  # 법률 상한과 같은 기준액·배수를 다시 쓴 문장 ('하도급대금의 2배')
                words = re.findall(r"[가-힣]{3,}", cap[2])
                m = re.search(r"(\d+)\s*배", seg)
                if words and words[-1] in seg and (m is None or Fraction(int(m.group(1))) == cap[1]):
                    return seg
    return None


def gosi_link(gosi, by_name):
    """고시 목적 문장 「법률」 … 같은 법 시행령 … 별표 N → (시행령 이름, 별표 코드)."""
    t = WS.sub(" ", gosi.get("plain_text") or " ".join(u[3] for u in _units(gosi))[:4000])
    m = re.search(r"「([^」(]+)(?:\([^)]*\))?」[^.]{0,120}?같은\s*법\s*시행령[^.]{0,120}?\[?별표\s*(\d+)(?:의(\d+))?", t)
    if not m:
        return None
    name = m.group(1).translate(DOTS).strip() + " 시행령"
    return (name, int(m.group(2)) * 1000 + int(m.group(3) or 0)) if name in by_name else None


def gosi_clamp(gosi):
    t = WS.sub(" ", gosi.get("plain_text") or " ".join(u[3] for u in _units(gosi)))
    m = GOSI_CLAMP.search(t)
    if m:
        return "all", m.group(0)
    m = GOSI_SUM.search(t)
    if m:
        return "sum", m.group(0)
    return None, None


def _units(law):
    import klawc
    return klawc.units(law)


# ------------------------------------------------------------------ 사슬과 증인
def item(basic, basic_rel, cap_rel, cap, ups, clamp):
    return {"basic": None if basic is None else [basic.numerator, basic.denominator], "basicRel": basic_rel,
            "cap": [cap.numerator, cap.denominator], "capRel": cap_rel,
            "ups": [[u.numerator, u.denominator] for u in ups], "clamp": clamp}


def closed_by_stages(it):
    if it["basic"] is None or it["basicRel"] != it["capRel"]:
        return False
    g = Fraction(it["basic"][0], it["basic"][1])
    for n, d in it["ups"]:
        g *= 1 + Fraction(n, d)
    return g <= Fraction(*it["cap"])


def witness(it):
    """증인 궤적: 기본 단계를 끝까지, 가중 단계를 모두 끝까지. 모두 자연수가 되게 기준액을 고른다.
    기본 단계 상한이 없으면 v₀ = 상한 + 1 (기준액 1원). 넘지 않으면 None."""
    cap = Fraction(*it["cap"])
    if it["basic"] is None:
        b = 1
        lim = cap * (b if it["capRel"] else 1)
        v0 = int(lim) + 1
        vs, v = [], Fraction(v0)
        for n, d in it["ups"]:
            v = v * (1 + Fraction(n, d))
            vs.append(v)
        # 분모를 없애도록 v₀ 를 키운다(기준액 1, 상한 그대로이므로 여전히 넘는다)
        k = lcm(*[x.denominator for x in vs]) if vs else 1
        v0 *= k
        vs = [int(x * k) for x in vs]
        return {"b": b, "v0": v0, "vs": vs}
    rho = Fraction(*it["basic"])
    mult = [1 + Fraction(n, d) for n, d in it["ups"]]
    if it["basicRel"] == it["capRel"]:
        b = 1
    elif it["basicRel"]:  # 기본은 비율, 법률 상한은 금액: 기준액을 키운다
        g = rho
        for x in mult:
            g *= x
        b = int(cap / g) + 1 if g else None
        if b is None:
            return None
    else:  # 기본은 금액, 법률 상한은 비율: 기준액 1원
        b = 1
    # 정수화
    vals = [rho * (b if it["basicRel"] else 1)]
    for x in mult:
        vals.append(vals[-1] * x)
    k = lcm(*[v.denominator for v in vals])
    if it["basicRel"]:
        b *= k
    vals = [v * (k if it["basicRel"] else 1) for v in vals]
    if not it["basicRel"] and any(v.denominator != 1 for v in vals):
        return None  # 금액 기본 단계는 기준액을 키워 정수화할 수 없다(드묾): 증인 없음
    vals = [int(v) for v in vals]
    last = vals[-1]
    if last * cap.denominator <= (b if it["capRel"] else 1) * cap.numerator:
        return None
    return {"b": b, "v0": vals[0], "vs": vals[1:]}


def readings(ups, gclamp):
    """읽기 조합 → (이름, 가중 단계 목록, 고시 자르는 문장이 이 읽기에서 있는가)."""
    has_adj = any(k == "adj" for _, k in ups)
    out = []
    for adj_up in ((True, False) if has_adj else (True,)):
        for sum_one in ((True, False) if gclamp == "sum" else (True,)):
            us = [u for u, k in ups if k == "up" or adj_up]
            g = gclamp == "all" or (gclamp == "sum" and sum_one)
            name = ",".join(x for x in ((("adjUp" if adj_up else "adjDown") if has_adj else ""),
                                          (("sumOne" if sum_one else "sumMany") if gclamp == "sum" else "")) if x)
            out.append((name or "only", us, g))
    return out


def scan(laws):
    """법령들 → (사슬 목록, 집계)."""
    import klawc
    by_name = {l["name"].translate(DOTS): l for l in laws if not l.get("context")}
    st = Counter()
    gosis = {}
    for g in laws:
        if g.get("context") or "과징금" not in g["name"] or g["kind"] in ("법률", "대통령령") or g["kind"].endswith("령"):
            continue
        lk = gosi_link(g, by_name)
        if lk:
            gosis.setdefault(lk, []).append(g)
    chains = []
    for law in laws:
        if law.get("context") or law["kind"] != "법률":
            continue
        caps = law_caps(law, klawc.units(law))
        if not caps:
            continue
        st["lawCaps"] += len(caps)
        dec = by_name.get(law["name"].translate(DOTS) + " 시행령")
        if not dec:
            st["noDecree"] += len(caps)
            continue
        staged = [a for a in dec.get("annexes", []) if a["kind"] == 1 and "과징금" in a.get("title", "")
                  and a.get("text") and STAGE.search(WS.sub("", a["text"]))]
        if not staged:
            st["noStagedAnnex"] += len(caps)
            continue
        # 별표마다 이 별표를 부르는 시행령 조문이 인용한 법 조
        dunits = list(klawc.units(dec))
        for ax in staged:
            code = ax["code"]
            lab = f"별표 {code // 1000}" + (f"의{code % 1000}" if code % 1000 else "")
            cited = set()
            for _, _, _, t in dunits:
                if re.search(re.escape(lab) + r"(?!의\d|\d)", t):
                    cited |= {int(m.group(1)) * 1000 + int(m.group(2) or 0) for m in LAWREF.finditer(t)}
            rows, outside = table_rows(ax["text"])
            per = basic_bounds(rows)
            cited |= {a for a, _ in per}
            mine = {k: v for k, v in caps.items() if k[0] in cited or (set(v["viol"]) & set(per))}
            if not mine:
                st["annexNoCitedCap"] += 1
                continue
            t = stage_text(outside)
            if t is None:
                st["notStaged"] += 1  # 기본 산정기준이 없는 표(영업정지 1일당 금액 등): 이 검사의 대상이 아니다
                continue
            ups, flags = stages(t)
            gl = gosis.get((dec["name"].translate(DOTS), code), [])
            gkind, gtext = (None, None)
            for g in gl:
                gkind, gtext = gosi_clamp(g)
                if gkind:
                    gname = g["name"]
                    break
            else:
                gname = gl[0]["name"] if gl else None
            # 표 밖 전역 기본 상한(표가 없는 별표)
            mr = BASIC_RATE.search(t.split("나.")[0]) if not rows else None
            ma = BASIC_AMT.search(t.split("나.")[0]) if not rows else None
            for (art, para), c in sorted(mine.items()):
                rel, capv, base = c["main"]
                keys = [(art, para), (art, 0)] + [v for v in c["viol"]] + [(v[0], 0) for v in c["viol"]]
                prate, pamt = next((per[k] for k in keys if k in per), (None, None))
                if not rows and len({k[0] for k in mine}) == 1:
                    prate = frac(mr.group(1), mr.group(2)) if mr else None
                    pamt = won(ma.group("amt")) if ma else None
                dclamp = decree_clamp(t, c["main"])
                variants = [("main", prate if rel else (pamt if pamt is not None else None), rel, rel, capv)]
                if c["fallback"] is not None:
                    variants.append(("fallback", pamt, False, False, c["fallback"][1]))
                elif pamt is not None and rel:
                    variants.append(("fallbackNoLaw", pamt, False, True, capv))
                for which, basic, brel, crel, cv in variants:
                    rec = {"law": law["id"], "law_name": law["name"], "art": art, "para": para, "which": which,
                           "dec": dec["id"], "dec_name": dec["name"], "annex": code, "annex_title": ax.get("title", ""),
                           "gosi": gname, "decree_clamp": dclamp, "gosi_clamp": gtext, "gosi_clamp_kind": gkind,
                           "flags": sorted(flags), "law_text": c["text"][:300], "readings": []}
                    if "maxOther" in flags:
                        rec["status"] = "unread:maxOther"
                        st["unread:maxOther"] += 1
                        chains.append(rec)
                        continue
                    for rname, us, g in readings(ups, gkind):
                        it = item(basic, brel, crel, cv, us, bool(dclamp) or g)
                        layer = "decree" if dclamp or (not g and closed_by_stages(it)) else ("gosi" if g else None)
                        if closed_by_stages(it):
                            layer = "decree"
                        if layer is None and basic is None:
                            layer = "unbounded"  # 시행령이 기본 단계를 법률 기준액에 묶지 않음: 증인을 내지 않는다
                        r = {"reading": rname, "item": it, "closed": layer}
                        if layer is None:
                            w = witness(it)
                            if w is None:
                                r["closed"] = "noWitness"
                            r["wit"] = w
                        rec["readings"].append(r)
                    cl = [r["closed"] for r in rec["readings"]]
                    shut = [x in ("decree", "gosi") for x in cl]
                    bad = "open" if any(x is None for x in cl) else "unbounded"
                    rec["status"] = ("closed@decree" if all(x == "decree" for x in cl) else
                                     "closed@gosi" if all(shut) else
                                     f"{bad}@some" if any(shut) else f"{bad}@all")
                    st[rec["status"]] += 1
                    chains.append(rec)
    return chains, st


# ------------------------------------------------------------------ Lean
def lean_frac(f):
    return f"⟨{f[0]}, {f[1]}⟩"


def lean_item(it):
    b = lambda x: "true" if x else "false"
    basic = "none" if it["basic"] is None else f"some {lean_frac(it['basic'])}"
    ups = "[" + ", ".join(lean_frac(u) for u in it["ups"]) + "]"
    return (f"{{ basic := {basic}, basicRel := {b(it['basicRel'])}, cap := {lean_frac(it['cap'])}, "
            f"capRel := {b(it['capRel'])}, ups := {ups}, clamp := {b(it['clamp'])} }}")


def emit(chains, out, write_if_changed):
    """KLawC/Surcharges.lean: 읽기마다 Item. 닫힌 것은 일반 정리 적용, 열린 것은 증인 반례."""
    import klawc
    items = [(k, j, r) for k, c in enumerate(chains) for j, r in enumerate(c["readings"])]
    if not items:
        return []
    L = ["import KLawC.Core", "",
         "/-! 과징금 산정 사슬: 법률 상한 ↔ 시행령 별표 단계 ↔ 고시. 생성됨: 손으로 고치지 말 것 (#224). -/",
         "namespace KLawC.Surcharges", "open KLawC.Surcharge", ""]
    for k, j, r in items:
        c = chains[k]
        L.append(f"/-- {klawc.lean_doc(c['law_name'])} {klawc.artlabel(c['art'])}" + (f"제{c['para']}항" if c['para'] else "")
                 + f" ({c['which']}) ← {klawc.lean_doc(c['dec_name'])} 별표 {c['annex'] // 1000}, 읽기 {r['reading']} -/")
        L.append(f"def s{k}_{j} : Item := {lean_item(r['item'])}")
        if r["closed"] == "decree" and not r["item"]["clamp"]:
            L.append(f"/-- 모든 기준액·모든 궤적에서 법률 상한 안 (단계 곱으로 닫힘). -/")
            L.append(f"theorem s{k}_{j}_within : ∀ b v₀ vs, basicOk s{k}_{j} b v₀ = true → path s{k}_{j}.ups v₀ vs = true →"
                     f" within s{k}_{j} b (last v₀ vs) = true :=\n  stages_within s{k}_{j} (by decide +kernel)")
        elif r["item"]["clamp"]:
            L.append(f"theorem s{k}_{j}_ok : s{k}_{j}.ok = true := by decide +kernel")
        elif r.get("wit"):
            w = r["wit"]
            L.append(f"def w{k}_{j} : Wit := ⟨{w['b']}, {w['v0']}, [{', '.join(map(str, w['vs']))}]⟩")
            L.append(f"/-- [surchargeChainOpen] 시행령{'·고시' if c['gosi'] else ''}의 단계를 지키면서 법률 상한을 넘는 궤적. -/")
            L.append(f"theorem s{k}_{j}_open : w{k}_{j}.breaks s{k}_{j} = true := by decide +kernel")
        L.append("")
    L.append("end KLawC.Surcharges\n")
    write_if_changed(os.path.join(out, "lean", "KLawC", "Surcharges.lean"), "\n".join(L))
    return ["KLawC.Surcharges"]


def run(laws, out, write_if_changed=None):
    chains, st = scan(laws)
    with open(os.path.join(out, "surcharges.jsonl"), "w", encoding="utf-8") as fo:
        for c in chains:
            fo.write(json.dumps(c, ensure_ascii=False) + "\n")
    mods = emit(chains, out, write_if_changed) if write_if_changed else []
    return chains, st, mods


def summary_line(sch, sst):
    scnt = Counter(c["status"] for c in sch)
    return (f"[4f surch] 법률 과징금 상한 {sst['lawCaps']}개, 단계 사슬 {len(sch)}개"
            + "".join(f", {k} {v}" for k, v in sorted(scnt.items()))
            + "".join(f", {k} {sst[k]}" for k in ("noDecree", "noStagedAnnex", "notStaged", "annexNoCitedCap") if sst[k]))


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
    ap.add_argument("--no-lean", action="store_true")
    a = ap.parse_args(argv)
    with open(a.laws, encoding="utf-8") as fh:
        laws = [json.loads(x) for x in fh if x.strip()]
    wif = None if a.no_lean else klawc.write_if_changed
    sch, sst, mods = run(laws, a.out, wif)
    print(json.dumps({"mods": mods, "line": summary_line(sch, sst)}, ensure_ascii=False))


if __name__ == "__main__":
    import sys
    if len(sys.argv) > 1 and sys.argv[1] == "run":
        _cli_run(sys.argv[2:])
        sys.exit(0)
    s = ("공정거래위원회는 시장지배적사업자가 남용행위를 한 경우에는 그 사업자에게 대통령령으로 정하는 매출액(대통령령으로 정하는 "
         "사업자의 경우에는 영업수익을 말한다. 이하 같다)에 100분의 6을 곱한 금액을 초과하지 아니하는 범위에서 과징금을 부과할 수 있다. "
         "다만, 매출액이 없는 경우등에는 20억원을 초과하지 아니하는 범위에서 과징금을 부과할 수 있다.")
    ss = sentences(s)
    assert len(ss) == 2, ss
    assert cap_of(ss[0])[:2] == (True, Fraction(6, 100)) and cap_of(ss[1]) == (False, Fraction(2 * 10**9), "")
    assert cap_of("하도급대금의 2배를 초과하지 아니하는 범위에서 과징금을 부과할 수 있다.")[:2] == (True, Fraction(2))
    assert cap_of("대통령령으로 정하는 법 위반 금액을 초과하지 아니하는 범위에서 과징금을 부과할 수 있다.")[:2] == (True, Fraction(1))
    assert cap_of("사업자단체에 10억원의 범위에서 과징금을 부과할 수 있다.")[:2] == (False, Fraction(10**9))
    us, fl = stages("나. 기본 산정기준의 100분의 100 범위에서 공정거래위원회가 정하여 고시하는 기준에 따라 조정한다. "
                    "다. 가중의 경우 1차 조정된 기본 산정기준의 100분의 50의 범위에서 고시하는 기준에 따라 가중하고, "
                    "감경의 경우 1차 조정된 기본 산정기준의 100분의 70의 범위에서 감경한다. "
                    "라. 2차 조정된 산정기준의 100분의 50의 범위에서 감액하여 부과과징금으로 정할 수 있다.")
    assert us == [(Fraction(1), "adj"), (Fraction(1, 2), "up")], us
    it = item(Fraction(2, 100), True, True, Fraction(4, 100), [Fraction(1, 2), Fraction(3, 10)], False)
    assert closed_by_stages(it)
    it = item(Fraction(2, 100), True, True, Fraction(4, 100), [Fraction(1), Fraction(3, 10)], False)
    w = witness(it)
    assert not closed_by_stages(it) and w and w["vs"][-1] * 100 > w["b"] * 4, w
    assert witness(item(None, True, True, Fraction(6, 100), [Fraction(1)], False))["v0"] >= 1
    assert decree_clamp("다만, 가중하는 경우에도 라목에 따라 부과되는 과징금의 총액은 하도급대금의 2배를 초과할 수 없다.",
                        (True, Fraction(2), "제조등의 위탁을 받은 하도급대금"))
    assert not decree_clamp("나목에 따라 조정된 산정기준의 100분의 50의 범위를 초과할 수 없다.", None)
    assert [r[0] for r in readings([(Fraction(1), "adj")], "sum")] == ["adjUp,sumOne", "adjUp,sumMany", "adjDown,sumOne", "adjDown,sumMany"]
    print("ksurch ok")

import difflib
#!/usr/bin/env python3
"""ksemcheck: 의미층 패스 (5~7단계). klawc 의 AST 를 받아 모든 문장을 공통 IR 로 바꾸고,
커버리지를 재고, 결함을 찾아 Lean 증명으로 내보낸다.

  5. sem       : 조·항·호·목의 모든 문장 → ksem IR (실패는 이유와 함께 '형식화 실패')
                 법령마다 작업자 프로세스가 결과를 바로 디스크(sem/<id>.jsonl)에 쓰고, 부모는 통계와
                 검사용 레코드만 받는다. 레코드는 키 해시로 샤드 파일(shards/*.jsonl)에 흘려 보낸다 → 메모리 O(법령 하나).
                 캐시: 원문 sha256 + 문법 버전이 같으면 다시 파싱하지 않는다 (증분 검증).
  6. coverage  : 단위·위계·문형별 커버리지, 실패 사유, 다음 문법 작업 후보
  7. checks    : 샤드 하나씩 읽어 검사 (샤드 크기만큼만 메모리)
     conflict  : 같은 (법령 가족, 주체, 행위) 에 반대 양상. 긍정(의무·허용) × 부정(금지·불허) 쌍만 본다.
                 같은 서명(양상·조건·예외)의 규범은 한 번만 판정한다 (거대 그룹 대책).
                 단서·특칙은 기본 논리로 해소. 조건이 배타면 무모순 인증서(모든 진리값 배정 검사)를 Lean 으로.
     quantity  : 같은 (가족, 주체, 행위, 단위) 의 수치 구간이 서로소면 수치 모순 (Lean: 구간 교집합이 빔)
     typing    : 법률 아래 위계가 위임 근거 인용 없이 의무·금지를 지우면 법률유보 타입 오류 후보 (M)
     definition: 같은 가족 안에서 같은 용어를 다르게 정의 (M)
"""
import json, os, re, sys, hashlib, glob
from collections import Counter, defaultdict
from fractions import Fraction
from math import lcm
from multiprocessing import Pool

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import ksem

# 캐시 열쇠: 문장 파서(ksem.py) 전체 + 법령 단위 분석 결과의 형식 번호. 검사 단계(7)만 고치면 캐시는 그대로 쓴다.
# sem_law / _worker 가 내놓는 레코드 모양을 바꾸면 SEM_FORMAT 을 올릴 것.
SEM_FORMAT = b"sem-format-1"
VERSION = hashlib.sha256(open(os.path.join(HERE, "ksem.py"), "rb").read() + SEM_FORMAT).hexdigest()[:16]
NSHARD = 64

LEVEL = {"헌법": 0, "법률": 1, "대통령령": 2, "총리령": 3, "부령": 3, "대법원규칙": 3, "국회규칙": 3, "헌법재판소규칙": 3,
         "중앙선거관리위원회규칙": 3, "감사원규칙": 3, "훈령": 4, "예규": 4, "고시": 4, "공고": 4, "지침": 4,
         "조례": 5, "규칙": 6}

def level_of(kind, name):
    if re.fullmatch(r"C\d{4}", kind or ""):
        return 5 if kind == "C0001" else 6  # 자치법규종류: C0001 조례, 그 밖(규칙·훈령·예규)은 조례 아래
    for k, v in LEVEL.items():
        if k and k in (kind or ""):
            return v
    n = name or ""
    if n.endswith("시행령"):
        return 2
    if n.endswith("시행규칙"):
        return 3
    if n.endswith("조례"):
        return 5
    return 1

def family_key(name):
    """법령 가족: 법률과 그 시행령·시행규칙, 조례와 그 시행규칙은 같은 가족. 이름에 지자체가 들어 있어 관할도 갈린다."""
    n = re.sub(r"\s+", "", name or "")
    for suf in ("시행규칙", "시행령"):
        if n.endswith(suf):
            return n[: -len(suf)]
    return n

def ksem_label(r):
    s = f"제{r['art']//1000}조" + (f"의{r['art']%1000}" if r['art'] % 1000 else "")
    if r.get("para"):
        s += f" 제{r['para']}항"
    if r.get("item"):
        s += f" 제{r['item']//1000}호"
    return s

# ---------------------------------------------------------------- IR → 검사 레코드
POS, NEG = {"OBL", "PERM"}, {"PROH", "NOPOWER"}
DEONTIC = POS | NEG
NEG_RX = re.compile(r"(?:이|가)?\s*(?:아닌|아니한|않은|없는|아니하는|않는)\s*(경우|때)$")

# 문장 안의 예외: "직접 진료하지 아니하고는", "다음 각 호의 경우를 제외하고는". 이 원자가 참이면 규범이 적용되지 않는다.
# ("…에도 불구하고"는 예외가 아니라 우선순위 표지이므로 여기에 넣지 않는다.)
INLINE_EXC_RX = re.compile(r"(?:아니하고는|않고는|아니하고서는|제외하고는|제외하고|외에는|아니면)$")

def norm_np(s):
    if not s:
        return ""
    s = re.sub(r"[()\[\]]", "", s)
    s = re.sub(r"^(?:그|이|해당|당해|각)\s+", "", s)
    return re.sub(r"\s+", "", s)

def canon(x):
    x = re.sub(r"\s+", "", x)
    while True:
        y = re.sub(r"(?:하지|되지|지|하는|되는|한|된|하|인|이|가|는|은|하면|되면|면)$", "", x)
        if y == x or not y:
            return x
        x = y

def cond_atom(c):
    """조건 → (원자, 부정 여부). 'X하지 아니한 경우' 와 'X하는 경우' 는 같은 원자의 부정/긍정."""
    c = re.sub(r"\s+", " ", c).strip()
    m = NEG_RX.search(c)
    if m:
        return canon(c[: m.start()]), True
    c2 = re.sub(r"\s*(?:경우|때)$", "", c)
    return canon(c2), False

def lemma(v):
    """술어 어간 → 행위 표제어: '공개하' ·'공개' → '공개'."""
    return re.sub(r"(?:하|되|시키|받)$", "", v or "")

# 수치: 값 + 단위 + 관계
NUM = r"(\d+(?:,\d{3})*(?:\.\d+)?)"
QTY_RX = re.compile(NUM + r"\s*(년|개월|월|주|일|시간|분|억\s*원|천만\s*원|백만\s*원|만\s*원|천\s*원|원|명|퍼센트|%)"
                    r"\s*(이내|이상|이하|미만|초과|까지|전까지)?")
RATIO_RX = re.compile(r"(\d+)\s*분의\s*(\d+)\s*(이상|이하|미만|초과)?")
UNIT = {"년": ("month", 12), "개월": ("month", 1), "월": ("month", 1), "주": ("day", 7), "일": ("day", 1),
        "시간": ("minute", 60), "분": ("minute", 1), "억원": ("won", 10 ** 8), "천만원": ("won", 10 ** 7),
        "백만원": ("won", 10 ** 6), "만원": ("won", 10 ** 4), "천원": ("won", 1000), "원": ("won", 1),
        "명": ("person", 1), "퍼센트": ("ratio", None), "%": ("ratio", None)}

def quantities(text):
    """절 하나의 수치 조건 → {단위종류: (lo, hi)} (Fraction, hi None = 열림). 같은 단위의 여러 조건은 교집합."""
    out = {}
    def put(kind, lo, hi):
        if kind in out:
            plo, phi = out[kind]
            lo = max(lo, plo)
            hi = hi if phi is None else (phi if hi is None else min(hi, phi))
        out[kind] = (lo, hi)
    text = RATIO_RX.sub(lambda m: m.group(0).replace("분의", "⁄"), text)  # '3분의 2' 의 '분'을 시간 단위로 읽지 않게
    text = mask_nonbounds(text)
    # 복합 기간 "1년 6개월" = 18개월, 복합 금액 "1억 5천만원" = 1억5천만원 은 값 하나다
    text = re.sub(r"(\d+)\s*년\s*(\d+)\s*개월", lambda m: f"{int(m.group(1)) * 12 + int(m.group(2))}개월", text)
    text = re.sub(r"(\d+)\s*억\s*(\d+)\s*천만\s*원", lambda m: f"{int(m.group(1)) * 10 + int(m.group(2))}천만원", text)
    exact = Counter()
    for m in QTY_RX.finditer(text):
        if PERIOD_AFTER.match(text, m.end()) or PERIOD_BEFORE.search(text, 0, m.start()):
            continue  # 주기("3년마다", "매 2년")는 범위가 아니다
        v = Fraction(m.group(1).replace(",", ""))
        u = re.sub(r"\s+", "", m.group(2))
        kind, mul = UNIT[u]
        v = v / 100 if kind == "ratio" else v * mul
        rel = m.group(3)
        lo, hi = {None: (v, v), "이상": (v, None), "이하": (Fraction(0), v), "이내": (Fraction(0), v),
                  "까지": (Fraction(0), v), "전까지": (Fraction(0), v), "미만": (Fraction(0), v), "초과": (v, None)}[rel]
        if rel in ("미만", "초과"):
            if kind == "ratio" or v.denominator != 1:
                continue  # 유리수 엄격 부등호는 정수 구간으로 정확히 못 옮긴다 → 판단 보류
            lo, hi = (lo, hi - 1) if rel == "미만" else (lo + 1, hi)
        if rel is None:
            exact[kind] += 1
        put(kind, lo, hi)
    for m in re.finditer(r"(\d+)\s*⁄\s*(\d+)\s*(이상|이하|미만|초과)?", text):
        den, num = int(m.group(1)), int(m.group(2))
        rel = m.group(3)
        if den == 0 or rel in ("미만", "초과"):
            continue
        v = Fraction(num, den)
        put("ratio", *({None: (v, v), "이상": (v, None), "이하": (Fraction(0), v)}[rel]))
    # 관계어 없는 값이 한 절에 둘 이상이면 범위가 아니라 목록("홍보 3명, 통계 1명 …")이다. 한 절 안에서
    # 구간이 비면 분석이 틀린 것이다. 둘 다 버린다(모르는 것은 비교하지 않는다).
    return {k: v for k, v in out.items() if exact[k] < 2 and (v[1] is None or v[0] <= v[1])}

# 날짜("2025년 1월 1일", "6월 30일"), 괄호 속 보충 설명은 범위 조건이 아니다
DATE_RX = re.compile(r"\d{4}\s*년(?:\s*\d{1,2}\s*월)?(?:\s*\d{1,2}\s*일)?|\d{1,2}\s*월\s*\d{1,2}\s*일|"
                     r"\d{1,2}\s*월\s*(?:말일?|초|중|분)|(?:매년|매월|매분기)\s*\d{1,2}\s*(?:월|일)")
# 비율("1주일에 80시간", "1일 8시간", "연 2회")은 한 번의 범위가 아니라 단위 시간당 양이다
RATE_RX = re.compile(r"\d+\s*(?:주일|주|일|개월|월|년|시간)\s*(?:에|당|마다)?\s*[\d,.]+\s*(?:시간|분|일|회|명|원|만원)")
PERIOD_AFTER = re.compile(r"\s*(?:이내|이상|이하)?\s*마다")
PERIOD_BEFORE = re.compile(r"매\s*$")

SCOPED_QTY = re.compile(r"^\s*(?:이|그)\s?경우|불구하고|준용되는|준용하는")

def mask_nonbounds(text):
    text = DATE_RX.sub(" ", text)
    text = RATE_RX.sub(" ", text)
    prev = None
    while prev != text:  # 안쪽 괄호부터
        prev = text
        text = re.sub(r"\([^()]*\)", " ", text)
    return text

# 값을 정하는 문장: "위원의 임기는 2년으로 한다", "정원은 5명으로 한다", "수수료는 1만원이다".
# 같은 대상의 값을 서로 겹치지 않는 구간으로 두 번 정하면, 어떤 상황에서도 둘 다 참일 수 없다 (산술 모순).
BODY_RX = re.compile(r"([가-힣·ㆍ]{2,}(?:위원회|심의회|협의회|심의위원회|조정위원회))")
DEFIN_QTY = re.compile(r"(?:은|는)\s.*\d[\d,.]*\s*(?:년|개월|월|일|시간|분|명|인|원|퍼센트|%)\s*(?:이내|이하|이상|미만|초과)?\s*(?:으로|로)\s*한다$|"
                       r"(?:은|는)\s.*\d[\d,.]*\s*(?:년|개월|월|일|시간|분|명|인|원)\s*(?:이내|이하|이상)?(?:으)?(?:로\s*)?(?:이다|한다)$")
# 값 정의로 보면 안 되는 문장: 준용·간주 치환("…"은 "…"로 본다), 단서, 각각, 주기(마다), 날짜, 적용 기간
NONDEF_QTY = re.compile(r"[\"“”]|다만|각각|마다|\d{4}\s*년\s*\d{1,2}\s*월|부터|까지|본다|경우|에\s*한정|외의|초과하는|이내의\s")
BAD_SUBJ = re.compile(r"(?:해서|대해서|대하여|하려|끝나|있는|하는|되는|한|된|하여|에서|으로|로|에게|경우)$")
# 법률유보(헌법 제37조제2항)는 국민의 권리를 제한하거나 의무를 지우는 규정에 걸린다. 행정기관 내부의 직무 규정
# (장관·청장·위원회·의장·공무원 …에게 지우는 의무)은 대상이 아니다.
PUBLIC_SUBJ = re.compile(r"(?:장관|청장|처장|국장|과장|실장|기관의?장|기관|위원회|위원장|위원|의장|공무원|법관|판사|검사|장|대통령|국무총리|"
                         r"정부|국가|지방자치단체|시ㆍ도지사|시·도지사|시장|군수|구청장|도지사|교육감|감사원|법원|사무처|사무국|본부|센터|공단|공사)$")

def law_records(law, res, ctx):
    """한 법령의 결과 → 검사 레코드 (규범·수치·정의·타입 후보). 작업자 프로세스 안에서 만든다."""
    fam, lv = ctx["fam"], ctx["level"]
    exempt = defaultdict(list)
    art_basis = defaultdict(bool)
    for r in res:
        if r.get("ok") and r.get("role") == "proviso" and r.get("ir") and r["ir"][0].get("mod") == "EXEMPT":
            ir0 = r["ir"][0]
            atom_txt = " ".join(ir0.get("conds", []) + list(ir0.get("args", [])) + ([ir0["subj"]] if ir0.get("subj") else []))
            exempt[(r["art"], r["para"], r["item"], r["sent"] - 1)].append(canon(atom_txt) or r["text"])
        for t in r.get("refs", []):
            if re.match(r"^(?:「|법\s*제|영\s*제|같은\s?법)", t.strip()):
                art_basis[r["art"]] = True
    # 조마다 그 조가 다루는 합의제 기관 이름 (맨 처음 나오는 '…위원회/심의회/협의회'). '위원의 임기'처럼 기관을
    # 말하지 않는 주어를 그 기관으로 한정한다 — 서로 다른 위원회의 '위원의 임기'를 같은 대상으로 보지 않기 위해.
    art_body = {}
    for r in res:
        if r["art"] not in art_body:
            art_body[r["art"]] = None
        if art_body[r["art"]] is None:
            mb = BODY_RX.search(r.get("text", ""))
            if mb:
                art_body[r["art"]] = mb.group(1)
    norms, qtys, defs, typing = [], [], [], []
    for k, r in enumerate(res):
        if not r.get("ok"):
            continue
        for ri, ir in enumerate(r.get("ir", [])):
            mod = ir.get("mod")
            if mod == "DEF" and ri == 0:
                body = re.sub(r"[\s\"'“”]", "", ir.get("body", ""))
                # 한 단위에 정의가 둘 이상 붙은 경우(본문만 있는 조문을 통째로 읽은 것)는 건너뛴다
                multi = len(re.findall(r"[\"“][^\"”]{1,60}[\"”]\s*(?:\([^)]*\)\s*)?(?:이)?(?:란|라\s*함은)", r["text"])) > 1
                # 용어 열쇠는 원문의 따옴표 속 그대로: "비수기(평일)" 과 "비수기(주말)" 은 다른 용어다
                qt = re.match(r"^\s*(?:\d+\.\s*)?[\"“]([^\"”]{1,60})[\"”]", r["text"])
                term = re.sub(r"\s+", "", qt.group(1)) if qt else ir.get("term", "").strip()
                if body and not multi:
                    defs.append({"fam": fam, "term": term, "body": body, "law": law["id"],
                                 "law_name": law["name"], "art": r["art"], "para": r.get("para", 0), "item": r.get("item", 0),
                                 "text": r["text"][:240]})
                continue
            if r["unit"] in ("item", "mok") or not ir.get("subj"):
                continue
            subj = unref(norm_np(ir["subj"]), r.get("refs", []))
            if BAD_SUBJ.search(subj):
                continue  # 주어 자리에 동사·부사어 조각이 온 분석('…에 대해서는', '…이 끝나'): 비교 대상에서 뺀다
            act = unref(f"{norm_np(ir.get('obj'))}|{lemma(ir.get('verb', ''))}", r.get("refs", []))
            if re.search(r"다음\s?각\s?(?:호|목)", (ir.get("obj") or "") + " " + " ".join(ir.get("args", []))):
                act += f"@{r['art']}.{r['para']}"  # '다음 각 호의 행위'는 그 항에 딸린 목록을 가리킨다: 항마다 다른 행위
            qual = sorted(canon(a) for a in ir.get("args", []) if a)  # 부사어(때·곳·방법·횟수): 행위를 좁히는 한정어
            base = {"law": law["id"], "law_name": law["name"], "level": lv, "fam": fam, "art": r["art"],
                    "para": r["para"], "item": r.get("item", 0), "sent": r["sent"], "role": r["role"], "subj": subj,
                    "act": act, "obj_raw": re.sub(r"\s+", "", ir.get("obj") or "") + (act[act.index("@"):] if "@" in act else ""), "qual": qual, "text": r["text"][:300], "reading": ri, "readings": r.get("readings", 1), "idx": k}
            if ri == 0:
                defin = bool(DEFIN_QTY.search(r["text"])) and not NONDEF_QTY.search(r["text"]) and not ir.get("conds") \
                    and r["role"] == "main"
                qsubj = subj
                if not BODY_RX.search(subj) and re.search(r"위원|임기|정원|의장", subj):
                    qsubj = f"{art_body.get(r['art']) or '?'}/{subj}"
                anaph = bool(ANAPH_RX.match(ir.get("subj") or "") or ANAPH_RX.match(ir.get("obj") or "")
                             or (ir.get("obj") or "").strip() in ("이", "그", "이를", "그것"))
                qqual = sorted({re.sub(r"\d[\d,.]*\s*[가-힣%]{0,2}", "#", unref(a, r.get("refs", [])))
                                for a in ir.get("args", []) if a})
                if r["text"].count("(") != r["text"].count(")"):
                    qqual = None  # 괄호 안에서 잘린 문장 조각: 무엇의 값인지 모른다
                for kind, (lo, hi) in (quantities(r["text"]).items() if qqual is not None else ()):
                    qtys.append({**base, "subj": qsubj, "mod": mod, "kind": kind, "defin": defin,
                                 "anaph": anaph, "qqual": qqual,
                                 "conds": sorted(cond_atom(c)[0] for c in ir.get("conds", [])), "lo": [lo.numerator, lo.denominator],
                                 "hi": None if hi is None else [hi.numerator, hi.denominator]})
            if mod not in DEONTIC or act == "|":
                continue
            n = {**base, "mod": mod, "conds": [cond_atom(c) for c in ir.get("conds", [])],
                 "overrides": ir.get("excs", []),
                 "excs": (exempt.get((r["art"], r["para"], r["item"], r["sent"]), []) if r["role"] == "main" else [])
                         + [canon(e) for e in ir.get("excs", []) if INLINE_EXC_RX.search(e.strip())],
                 "refs": r.get("refs", [])}
            norms.append(n)
            if ri == 0 and lv >= 2 and mod in ("OBL", "PROH", "NOPOWER") and not art_basis[r["art"]] \
                    and not PUBLIC_SUBJ.search(subj) \
                    and not r.get("refs") and r["art"] not in ctx.get("skip_arts", ()):
                typing.append({**base, "mod": mod})
    return norms, qtys, defs, typing

# ---------------------------------------------------------------- 5. sem (작업자)
def sem_law(law):
    out = []
    def put(res, a, p, i, m, unit):
        res.update({"law": law["id"], "art": a, "para": p, "item": i, "mok": m, "unit": unit})
        out.append(res)
    for art in law["articles"]:
        if art.get("deleted"):
            continue
        a = art["code"]
        if ksem.clean(art["text"], article=True):
            for r in ksem.analyze_text(art["text"], article=True):
                put(r, a, 0, 0, 0, "article")
        for para in art["paras"]:
            if para.get("deleted"):
                continue
            if para["text"]:
                for r in ksem.analyze_text(para["text"]):
                    put(r, a, para["no"], 0, 0, "para")
            for it in para["items"]:
                t = ksem.clean(it["text"])
                if t and t != "삭제":
                    ok, r = ksem.analyze_item(it["text"])
                    r["ok"] = ok; r["text"] = t
                    put(r, a, para["no"], it["no"], 0, "item")
                for sub in it.get("subs", []):
                    t = ksem.clean(sub["text"])
                    if t and t != "삭제":
                        ok, r = ksem.analyze_item(sub["text"])
                        r["ok"] = ok; r["text"] = t
                        put(r, a, para["no"], it["no"], sub["no"], "mok")
    return out

def new_stats():
    return {"unit": Counter(), "level": Counter(), "mod": Counter(), "rule": Counter(), "fail": Counter(),
            "tail": Counter(), "at": Counter(), "tags": Counter(), "ambiguous": 0, "examples": defaultdict(list)}

def _stats(law, res, lv):
    st = new_stats()
    for r in res:
        key = "ok" if r["ok"] else "fail"
        st["unit"][(r["unit"], key)] += 1
        st["level"][(lv, key)] += 1
        if r["ok"]:
            st["mod"][(r.get("ir") or [{}])[0].get("mod", "?")] += 1
            st["rule"][r.get("rule", "?")] += 1
            if r.get("readings", 1) > 1:
                st["ambiguous"] += 1
                if len(st["examples"]["ambiguous"]) < 2:
                    st["examples"]["ambiguous"].append({"law": law["name"], "art": ksem_label(r), "text": r["text"][:200],
                                                        "readings": [x.get("subj") for x in r["ir"]]})
        else:
            reason = r.get("reason", "?")
            st["fail"][reason] += 1
            if reason == "unknownPredicate":
                st["tail"][r.get("tail", "")] += 1
            if reason == "grammar":
                st["at"][r.get("at", "")] += 1
                st["tags"][",".join(r.get("tags", []))] += 1
            if len(st["examples"][reason]) < 2:
                st["examples"][reason].append({"law": law["name"], "art": ksem_label(r), "text": r["text"][:200],
                                               "at": r.get("at") or r.get("tail")})
    return st

def _worker(job):
    law, out, ctx = job
    path = os.path.join(out, "sem", f"{law['id']}.jsonl")
    try:
        res, cached = None, False
        try:  # 캐시: 원문 해시와 문법 버전이 같으면 이전 결과를 그대로 쓴다
            with open(path, encoding="utf-8") as f:
                meta = json.loads(f.readline())
                if meta.get("_meta") and meta.get("sha256") == law["sha256"] and meta.get("version") == VERSION:
                    res = [json.loads(l) for l in f]
                    cached = True
        except (FileNotFoundError, ValueError):
            pass
        if res is None:
            res = sem_law(law)
            with open(path + ".tmp", "w", encoding="utf-8") as f:
                f.write(json.dumps({"_meta": True, "sha256": law["sha256"], "version": VERSION}) + "\n")
                for r in res:
                    f.write(json.dumps(r, ensure_ascii=False) + "\n")
            os.replace(path + ".tmp", path)
        recs = law_records(law, res, ctx)
        return law["id"], _stats(law, res, ctx["level"]), recs, cached, None
    except Exception as e:  # 한 법령의 실패가 전체를 멈추지 않게. 실패도 결과다.
        return law["id"], None, ([], [], [], []), False, f"{type(e).__name__}: {e}"

def shard_of(key):
    return int(hashlib.md5(key.encode()).hexdigest()[:8], 16) % NSHARD

def run_sem(laws, out, jobs=None):
    """모든 법령을 병렬로 분석하고, 통계는 합치고, 레코드는 샤드 파일로 흘려 보낸다."""
    os.makedirs(os.path.join(out, "sem"), exist_ok=True)
    sd = os.path.join(out, "shards")
    os.makedirs(sd, exist_ok=True)
    for f in glob.glob(os.path.join(sd, "*.jsonl")):
        os.remove(f)
    files = {}
    def shard(kind, key):
        k = (kind, shard_of(key))
        if k not in files:
            files[k] = open(os.path.join(sd, f"{kind}-{k[1]:02d}.jsonl"), "a", encoding="utf-8")
        return files[k]
    total = new_stats()
    errors, cached_n, typing_all = {}, 0, []
    def ctx_of(l):
        skip = {a["code"] for a in l["articles"] if re.search(r"목적|정의|시행일|적용\s*범위", a.get("title", "") or "")}
        return {"fam": family_key(l["name"]) + ("@" + l["org"] if l.get("org") else ""), "level": level_of(l["kind"], l["name"]), "skip_arts": skip}
    jobs_iter = ((l, out, ctx_of(l)) for l in laws)
    with Pool(jobs or os.cpu_count()) as pool:
        for lid, st, (norms, qtys, defs, typing), cached, err in pool.imap_unordered(_worker, jobs_iter, chunksize=2):
            if err:
                errors[lid] = err
                continue
            cached_n += cached
            for k in ("unit", "level", "mod", "rule", "fail", "tail", "at", "tags"):
                total[k].update(st[k])
            total["ambiguous"] += st["ambiguous"]
            for k, v in st["examples"].items():
                if len(total["examples"][k]) < 40:
                    total["examples"][k] += v
            for n in norms:
                shard("norm", f"{n['fam']}|{n['subj']}|{n['act']}").write(json.dumps(n, ensure_ascii=False) + "\n")
            for q in qtys:
                shard("qty", f"{q['fam']}|{q['subj']}|{q['act']}|{q['kind']}").write(json.dumps(q, ensure_ascii=False) + "\n")
            for d in defs:
                shard("def", f"{d['fam']}|{d['term']}").write(json.dumps(d, ensure_ascii=False) + "\n")
            typing_all += typing
    for f in files.values():
        f.close()
    return total, errors, cached_n, typing_all

# ---------------------------------------------------------------- 6. coverage
def coverage(total, errors):
    unit = defaultdict(lambda: {"ok": 0, "fail": 0})
    for (u, k), v in total["unit"].items():
        unit[u][k] += v
    level = defaultdict(lambda: {"ok": 0, "fail": 0})
    for (lv, k), v in total["level"].items():
        level[str(lv)][k] += v
    for d in list(unit.values()) + list(level.values()):
        d["rate"] = round(d["ok"] / (d["ok"] + d["fail"]), 4) if d["ok"] + d["fail"] else 0
    ok = sum(d["ok"] for d in unit.values()); tot = ok + sum(d["fail"] for d in unit.values())
    return {"grammar_version": VERSION, "units": tot, "parsed": ok, "coverage": round(ok / tot, 4) if tot else 0,
            "by_unit": dict(unit), "by_level": dict(level), "by_mod": dict(total["mod"].most_common()),
            "by_rule": dict(total["rule"].most_common()), "ambiguous": total["ambiguous"],
            "fail_reason": dict(total["fail"].most_common()),
            "next_grammar_work": {"unknown_predicate_tails": total["tail"].most_common(60),
                                  "grammar_stuck_words": total["at"].most_common(60),
                                  "grammar_stuck_tags": total["tags"].most_common(30)},
            "law_errors": errors, "examples": total["examples"]}

# ---------------------------------------------------------------- 7. 검사 (샤드 단위)
REF_ART = re.compile(r"제(\d+)조(?:의(\d+))?")
OTHER_LAW = re.compile(r"^(?:「|같은\s?법|같은\s?영|같은\s?규칙|법\s*제|영\s*제|규칙\s*제)")

def ref_points_to(refs_texts, art_code):
    """특칙 문구의 인용이 같은 법의 바로 그 조를 가리키는가. 다른 법을 부르는 인용은 제외하고, 조 번호는 정확히 비교."""
    for t in refs_texts:
        t = t.strip()
        if OTHER_LAW.match(t):
            continue
        for m in REF_ART.finditer(t):
            if int(m.group(1)) * 1000 + (int(m.group(2)) if m.group(2) else 0) == art_code:
                return True
    return False

FIT_RX = re.compile(r"(?:이|같은)\s?(?:법|영|규칙|조례)(?:[^⟧]{0,30})?에\s?(?:적합|맞|위반되지\s?아니)")
FIT_WHY = "'이 법에 적합' 요건 (같은 법의 금지 조건과 양립 불가, Lean fit_resolves)"

def fit_atom(n):
    for c, ng in n["conds"]:
        if not ng and FIT_RX.search(c):
            return c
    return None

def resolved(a, b):
    """기본 논리(default logic)로 해소되는가. 해소 근거를 돌려준다 (없으면 None)."""
    if a["law"] == b["law"] and a["art"] == b["art"] and a["para"] == b["para"] and {a["role"], b["role"]} == {"main", "proviso"}:
        return "같은 항의 단서(다만)"
    for x, y in ((a, b), (b, a)):
        if x["overrides"] and x["law"] == y["law"] and ref_points_to(x["refs"], y["art"]):
            return f"'{x['overrides'][0]}' (특칙이 상대 조문을 가리킴)"
        if x["law"] == y["law"] and x["art"] == y["art"] and x["overrides"]:
            return "같은 조 안의 '불구하고'·'제외하고' 특칙"
    # '이 법에 적합하면 …하여야/할 수 있다' 와 같은 법의 금지: '적합'은 그 금지 조건과 양립하지 않는다 (Lean fit_resolves)
    for x, y in ((a, b), (b, a)):
        if x["mod"] in POS and y["mod"] not in POS and x["law"] == y["law"] and fit_atom(x) is not None:
            return FIT_WHY
    # 묵시적 특별규정: 같은 위계에서 한쪽 요건이 다른 쪽 요건을 모두 포함하고 더 있으면, 더 구체적인 쪽이 예외로 우선한다
    # (lex specialis). 위계가 다르면 상위법 우선이 먼저이므로 여기서 해소하지 않는다.
    if a["level"] == b["level"]:
        ca, cb = {tuple(c) for c in a["conds"]}, {tuple(c) for c in b["conds"]}
        if ca < cb or cb < ca:
            return "묵시적 특별규정 (요건이 더 구체적인 쪽이 우선)"
    return None

RESTRICT_WHY = "금지 쪽 한정어 가운데 의무·허용 쪽에 없는 것이 있다: 그 한정어를 만족하지 않는 방법으로 이행하면 둘 다 지킨다 (Lean Restrict.coexist, 한정어 원자를 해석하지 않을 때)"

def covers(pos_qual, neg_qual):
    """금지의 한정어가 모두 의무·허용 쪽에도 있는가 (Lean Restrict.covers)."""
    return set(neg_qual) <= set(pos_qual)

def sig(n):
    return (n["mod"], tuple(tuple(c) for c in n["conds"]), tuple(n["excs"]))

def compatible_sig(sa, sb):
    """두 서명의 조건이 동시에 성립할 수 있는가 (원자 수준)."""
    pos = {c for c, ng in sa[1] + sb[1] if not ng}
    neg = {c for c, ng in sa[1] + sb[1] if ng}
    return not (pos & neg)

def brief(n):
    return {"law": n["law_name"], "art": ksem_label(n), "mod": n["mod"], "role": n["role"],
            "conds": [("¬" if ng else "") + c for c, ng in n["conds"]], "exempt": n["excs"], "text": n["text"][:240]}

PAIR_CAP = 20  # 서명 쌍 하나에서 낱낱이 내보낼 규범 쌍의 상한. 나머지는 개수만 센다.
ATOM_CAP = 12  # 무모순 인증서에서 커널이 2^k 배정을 확인하는 원자 수 상한

def size_bucket(n):
    b = 1
    while b * 10 <= n:
        b *= 10
    return b

def check_norm_shard(path, stats):
    groups = defaultdict(list)
    with open(path, encoding="utf-8") as f:
        for line in f:
            n = json.loads(line)
            groups[(n["fam"], n["subj"], n["act"])].append(n)
    conflicts, resolved_pairs, certs = [], [], []
    for key, ns in groups.items():
        stats["group_size"][size_bucket(len(ns))] += 1
        pos, neg = defaultdict(list), defaultdict(list)
        for n in ns:
            (pos if n["mod"] in POS else neg)[sig(n)].append(n)
        if not pos or not neg:
            continue
        for sa, A in pos.items():
            for sb, B in neg.items():
                stats["sig_pairs"] += 1
                if not compatible_sig(sa, sb):
                    a, b = A[0], B[0]
                    resolved_pairs.append({"a": brief(a), "b": brief(b), "why": "조건이 서로 배타", "pairs": len(A) * len(B)})
                    certs.append((a, b))
                    continue
                emitted, extra = 0, 0
                for a in A:
                    for b in B:
                        if a["law"] == b["law"] and a["idx"] == b["idx"]:
                            continue  # 같은 문장의 다른 해석끼리
                        why = resolved(a, b)
                        if why:
                            rp = {"a": brief(a), "b": brief(b), "why": why}
                            if why == FIT_WHY:
                                rp["a_full"], rp["b_full"] = (a, b) if a["mod"] in POS else (b, a)
                                rp["act"] = a["act"]
                            resolved_pairs.append(rp)
                            continue
                        # 한정어(곳·때·방법) 비교: a 는 의무·허용, b 는 금지·권한없음 쪽이다.
                        if not covers(a.get("qual", []), b.get("qual", [])):
                            resolved_pairs.append({"a": brief(a), "b": brief(b), "why": RESTRICT_WHY,
                                                   "qa": a.get("qual", []), "qb": b.get("qual", [])})
                            continue
                        if emitted >= PAIR_CAP:
                            extra += 1
                            continue
                        emitted += 1
                        uncond = not a["conds"] and not b["conds"] and not a["excs"] and not b["excs"]
                        # B(모든 상황에서 충돌)는 두 규범이 같은 행위를 말할 때만: 목적어 문구가 같고, 금지의 한정어가
                        # 의무·허용 쪽에 모두 있어야 한다(Restrict.unavoidable: 의무를 지키는 모든 이행이 금지에 걸림).
                        same_act = bool(a.get("obj_raw")) and a.get("obj_raw") == b.get("obj_raw")
                        uncond = uncond and same_act
                        ambig = a["readings"] > 1 or b["readings"] > 1
                        conflicts.append({
                            "grade": "B" if uncond and not ambig else "C",
                            "kind": "의무-금지" if {"OBL", "PROH"} == {a["mod"], b["mod"]} else
                                    "허용-금지" if {"PERM", "PROH"} == {a["mod"], b["mod"]} else "권한 충돌",
                            "scope": "상위법 충돌" if a["level"] != b["level"] else "같은 위계",
                            "subj": a["subj"], "act": a["act"], "a": brief(a), "b": brief(b), "a_full": a, "b_full": b,
                            "reading_dependent": ambig, "same_act": same_act,
                            "anaphoric": bool(re.match(r"^(?:이|그)\s?경우", a["text"]) or re.match(r"^(?:이|그)\s?경우", b["text"]))})
                stats["capped_pairs"] += extra
    return conflicts, resolved_pairs, certs

# 앞 문장을 받는 지시어 주어·목적어("그 임기", "그 기간", "이를"): 같은 조 밖에서는 무엇을 가리키는지 모른다
ANAPH_RX = re.compile(r"^\s*(?:그|이)\s+(?!법|영|규칙|조례)")

def unref(s, refs):
    """⟦Rn⟧ 자리표시를 실제 인용문으로 되돌린다: 서로 다른 조문을 가리키는 주어·목적어가 같아 보이지 않게."""
    def sub(m):
        n = int(m.group(1))
        return re.sub(r"\s+", "", refs[n]) if n < len(refs) else m.group(0)
    return re.sub(r"⟦R(\d+)⟧", sub, s) if s else s

def frac(x):
    return None if x is None else Fraction(x[0], x[1])

def check_qty_shard(path):
    groups = defaultdict(list)
    with open(path, encoding="utf-8") as f:
        for line in f:
            q = json.loads(line)
            groups[(q["fam"], q["subj"], q["act"], q["kind"])].append(q)
    out = []
    for key, qs in groups.items():
        seen = {}
        for q in qs:  # 같은 구간은 하나로
            seen.setdefault((tuple(q["lo"]), tuple(q["hi"]) if q["hi"] else None), q)
        reps = list(seen.values())
        for i in range(len(reps)):
            for j in range(i + 1, len(reps)):
                a, b = reps[i], reps[j]
                if a["law"] == b["law"] and a["art"] == b["art"] and a["para"] == b["para"]:
                    continue  # 같은 항 안 (본문과 단서 등)
                if a.get("conds", []) != b.get("conds", []):
                    continue  # 요건이 다르면 서로 다른 경우의 값이다 ("…에 해당하는 경우 60일", 다른 경우 30일)
                if "PENALTY" in (a.get("mod"), b.get("mod")) or "DEEM" in (a.get("mod"), b.get("mod")):
                    continue  # 벌칙 범위는 범죄마다 다르고, 간주 기간은 값 정의가 아니다 (벌칙 상한은 kfine 불변식이 본다)
                if "다음각호" in a["subj"] and not (a["law"] == b["law"] and a["art"] == b["art"]):
                    continue  # "다음 각 호의 어느 하나에 해당하는 사람"은 조마다 다른 사람이다
                if any(SCOPED_QTY.search(x["text"]) for x in (a, b)):
                    continue  # "이 경우", "…에도 불구하고", "준용되는": 값이 그 문맥 안에서만 정해진다 (우선순위·문맥 문제)
                if len(re.sub(r"[^가-힣]", "", a["subj"].split("/")[-1])) < 2:
                    continue  # 주어 분석 실패 ("두")
                same_art = a["law"] == b["law"] and a["art"] == b["art"]
                if not same_art and (a.get("anaph") or b.get("anaph") or a["subj"].startswith("?/")):
                    continue  # 지시어("그 임기")나 어느 위원회인지 모르는 주어: 다른 조의 값과는 대상이 같은지 모른다
                if a.get("qqual") != b.get("qqual"):
                    continue  # 한정어(기준 시점 "…받은 날부터", 비율의 모수 "…직위 총수의")가 다르면 다른 양이다
                if a["act"].startswith("|") and not (a.get("defin") and b.get("defin")):
                    continue  # 목적어가 없는 행위("제출", "통지"): 무엇을 내는지 모르면 같은 행위인지 모른다
                lo = max(frac(a["lo"]), frac(b["lo"]))
                his = [h for h in (frac(a["hi"]), frac(b["hi"])) if h is not None]
                hi = min(his) if his else None
                if hi is not None and hi < lo:
                    # B(모든 상황에서 모순): 두 문장이 모두 '값을 정하는 문장'이고, 조건·단서가 없고, 한 가지로만 읽히며,
                    # 같은 조 안에 있거나 주어가 특정 기관을 이름으로 가리킬 때. 나머지는 대상이 같은지 불확실 → C
                    strict = a.get("defin") and b.get("defin") and a["readings"] == 1 and b["readings"] == 1 and \
                        a["subj"] == b["subj"] and "의" in a["subj"].split("/")[-1] and (
                            (a["law"] == b["law"] and a["art"] == b["art"]) or
                            (not a["subj"].startswith("?/") and BODY_RX.search(a["subj"]) and "⟦" not in a["subj"]))
                    out.append({"grade": "B" if strict else "C", "kind": "수치 불일치",
                                "unit": key[3], "subj": key[1], "act": key[2], "a": a, "b": b})
    return out

def norm_def_body(b):
    return re.sub(r"(?:을|를|의|및|또는|·|,|\.)", "", b)

def check_def_shard(path):
    groups = defaultdict(list)
    with open(path, encoding="utf-8") as f:
        for line in f:
            d = json.loads(line)
            groups[(d["fam"], d["term"])].append(d)
    out = []
    for key, ds in groups.items():
        bodies = defaultdict(list)
        for d in ds:  # 문구만 조금 다른 정의(유사도 0.9 이상)는 같은 정의로 묶는다
            nb = norm_def_body(d["body"])
            hit = next((k for k in bodies if difflib.SequenceMatcher(None, k, nb).ratio() >= 0.9), None)
            bodies[hit if hit is not None else nb].append(d)
        if len(bodies) > 1:
            vs = list(bodies.values())
            out.append({"grade": "M", "kind": "정의 불일치", "term": key[1], "family": key[0],
                        "variants": [{"law": v[0]["law_name"], "art": ksem_label(v[0]), "text": v[0]["text"], "count": len(v)}
                                     for v in vs[:6]]})
    return out

def run_checks(out):
    sd = os.path.join(out, "shards")
    stats = {"group_size": Counter(), "sig_pairs": 0, "capped_pairs": 0}
    conflicts, res_pairs, certs, qconf, dconf = [], [], [], [], []
    for p in sorted(glob.glob(os.path.join(sd, "norm-*.jsonl"))):
        c, r, ce = check_norm_shard(p, stats)
        conflicts += c; res_pairs += r; certs += ce
    for p in sorted(glob.glob(os.path.join(sd, "qty-*.jsonl"))):
        qconf += check_qty_shard(p)
    for p in sorted(glob.glob(os.path.join(sd, "def-*.jsonl"))):
        dconf += check_def_shard(p)
    return conflicts, res_pairs, certs, qconf, dconf, stats

# ---------------------------------------------------------------- Lean
def lean_doc(t):
    return (t or "").replace("/-", "/ -").replace("-/", "- /")

def kernel_files():
    return {}  # 커널은 klawc.kernel_tree 가 lean/KLawC 에서 복사한다

M = {"OBL": ".obl", "PERM": ".perm", "PROH": ".proh", "NOPOWER": ".nopower"}

def emit_checks(conflicts, certs, qconf, typing, out, write, res_pairs=()):
    """규범 충돌(증인·전칭), 무모순 인증서, 수치 모순, 타입 오류 후보를 Lean 정리로. write = 바뀐 파일만 쓰는 함수."""
    lean = os.path.join(out, "lean", "KLawC")
    for name, text in kernel_files().items():
        write(os.path.join(lean, name), text)
    atoms, acts = {}, {}
    def atom(c):
        return atoms.setdefault(c, len(atoms))
    def actn(a):
        return acts.setdefault(a, len(acts))
    def norm_lit(n, act):
        cs = ", ".join(f"({atom(x)}, {'true' if ng else 'false'})" for x, ng in n["conds"])
        ex = ", ".join(str(atom('EXC:' + e)) for e in n["excs"])
        return f"{{ mod := {M[n['mod']]}, act := {actn(act)}, conds := [{cs}], excs := [{ex}] }}"
    mods, chunk = [], 400

    def flush(prefix, items, render):
        for start in range(0, len(items), chunk):
            part = items[start: start + chunk]
            name = f"{prefix}{start // chunk:04d}"
            L = ["import KLawC.Core\nimport KLawC.Theories", "\n/-! 생성됨: 손으로 고치지 말 것. -/",
                 f"namespace KLawC.Checks.{name}", "open KLawC.Deontic KLawC.Arith KLawC.Typing\n"]
            for k, it in enumerate(part, start):
                L += render(k, it, name)
            L.append(f"end KLawC.Checks.{name}\n")
            write(os.path.join(lean, "Checks", f"{name}.lean"), "\n".join(L))
            mods.append(f"KLawC.Checks.{name}")

    def r_conflict(k, c, mod):
        a, b = c["a_full"], c["b_full"]
        witness = sorted({atom(x) for n in (a, b) for x, ng in n["conds"] if not ng})
        L = [f"/-- [{c['grade']}·{c['kind']}·{c['scope']}] 주체 '{lean_doc(c['subj'])}', 행위 '{lean_doc(c['act'])}'\n"
             f"  A: 「{lean_doc(a['law_name'])}」 {ksem_label(a)}: {lean_doc(a['text'][:200])}\n"
             f"  B: 「{lean_doc(b['law_name'])}」 {ksem_label(b)}: {lean_doc(b['text'][:200])} -/",
             f"def c{k}a : Norm := {norm_lit(a, c['act'])}", f"def c{k}b : Norm := {norm_lit(b, c['act'])}"]
        if c["grade"] == "B":
            L.append(f"theorem c{k}_all : ∀ v, clash c{k}a c{k}b v = true := clash_all _ _ rfl rfl rfl rfl rfl rfl\n")
            c["lean"] = f"KLawC.Checks.{mod}.c{k}_all"
        else:
            L.append(f"/-- 증인 상황: 원자 {witness} 만 참. -/")
            L.append(f"theorem c{k}_witness : clash c{k}a c{k}b (ofList {witness}) = true := by decide +kernel\n")
            c["lean"] = f"KLawC.Checks.{mod}.c{k}_witness"
        return L

    certs_ok = []
    for a, b in certs:
        A = sorted({atom(x) for n in (a, b) for x, _ in n["conds"]} | {atom('EXC:' + e) for n in (a, b) for e in n["excs"]})
        if len(A) <= ATOM_CAP:
            certs_ok.append((a, b, A))

    def r_cert(k, t, mod):
        a, b, A = t
        act = a["act"]
        return [f"/-- 무모순: 「{lean_doc(a['law_name'])}」 {ksem_label(a)} 와 「{lean_doc(b['law_name'])}」 {ksem_label(b)} 는\n"
                f"  조건이 서로 배타라 어떤 상황에서도 함께 적용되지 않는다. -/",
                f"def k{k}a : Norm := {norm_lit(a, act)}", f"def k{k}b : Norm := {norm_lit(b, act)}",
                f"theorem k{k}_consistent : ∀ v, clash k{k}a k{k}b v = false :=\n"
                f"  consistent_of_check _ _ {A} (by decide) (by decide) (by decide +kernel)\n"]

    def scale(q, L_):
        lo = Fraction(*q["lo"]) * L_
        hi = None if q["hi"] is None else Fraction(*q["hi"]) * L_
        return int(lo), (None if hi is None else int(hi))

    def r_qty(k, c, mod):
        a, b = c["a"], c["b"]
        dens = [a["lo"][1], b["lo"][1]] + [x[1] for x in (a["hi"], b["hi"]) if x]
        L_ = lcm(*dens)
        (alo, ahi), (blo, bhi) = scale(a, L_), scale(b, L_)
        fmt = lambda lo, hi: f"⟨{lo}, {'none' if hi is None else f'some {hi}'}⟩"
        c["lean"] = f"KLawC.Checks.{mod}.q{k}_disjoint"
        return [f"/-- [{c['grade']}·수치 불일치·{c['unit']} (×{L_})] 주체 '{lean_doc(c['subj'])}'\n"
                f"  A: 「{lean_doc(a['law_name'])}」 {ksem_label(a)}: {lean_doc(a['text'][:200])}\n"
                f"  B: 「{lean_doc(b['law_name'])}」 {ksem_label(b)}: {lean_doc(b['text'][:200])} -/",
                f"def q{k}a : Iv := {fmt(alo, ahi)}", f"def q{k}b : Iv := {fmt(blo, bhi)}",
                f"theorem q{k}_disjoint : ∀ x, ¬ (q{k}a.mem x ∧ q{k}b.mem x) := disjoint_sound _ _ (by decide)\n"]

    def r_typing(k, t, mod):
        lv = t["level"]
        t["lean"] = f"KLawC.Checks.{mod}.t{k}_illtyped"
        return [f"/-- [M·법률유보 타입 오류 후보] 「{lean_doc(t['law_name'])}」 {ksem_label(t)} (위계 {lv}): 상위법 인용 없이 {t['mod']}\n"
                f"  {lean_doc(t['text'][:200])} -/",
                f"def t{k} : Clause := ⟨{lv}, {M[t['mod']]}, false⟩",
                f"theorem t{k}_illtyped : wellTyped t{k} = false := by decide\n"]

    def r_fit(k, r, mod):
        a, b = r["a_full"], r["b_full"]
        fa = atom(fit_atom(a))
        r["lean"] = f"KLawC.Checks.{mod}.f{k}_resolved"
        return [f"/-- [해소·적합 요건] 「{lean_doc(a['law_name'])}」 {ksem_label(a)}: {lean_doc(a['text'][:200])}\n"
                f"  「{lean_doc(b['law_name'])}」 {ksem_label(b)}: {lean_doc(b['text'][:200])}\n"
                f"  '이 법에 적합'(원자 {fa})이 B 의 금지 조건과 양립할 수 없다는 제약 아래, 모든 상황에서 충돌이 없다. -/",
                f"def f{k}a : Norm := {norm_lit(a, r['act'])}", f"def f{k}b : Norm := {norm_lit(b, r['act'])}",
                f"theorem f{k}_resolved : ∀ v, sat [fitClause {fa} f{k}b] v = true → clash f{k}a f{k}b v = false :=\n"
                f"  fun v h => fit_resolves _ _ {fa} (by decide) v h\n"]
    fits = [r for r in res_pairs if r.get("a_full") is not None]

    def r_restrict(k, r, mod):
        qa = ", ".join(str(atom("Q:" + x)) for x in r["qa"])
        qb = ", ".join(str(atom("Q:" + x)) for x in r["qb"])
        a, b = r["a"], r["b"]
        r["lean"] = f"KLawC.Checks.{mod}.r{k}_coexist"
        return [f"/-- [공존·한정어] 「{lean_doc(a['law'])}」 {a['art']}: {lean_doc(a['text'][:200])}\n"
                f"  「{lean_doc(b['law'])}」 {b['art']}: {lean_doc(b['text'][:200])}\n"
                f"  금지 쪽에만 있는 한정어를 만족하지 않는 이행이 의무·허용을 지키면서 금지를 피한다. -/",
                f"theorem r{k}_coexist : ∃ w : Nat → Bool, KLawC.Restrict.meets w [{qa}] = true ∧ KLawC.Restrict.meets w [{qb}] = false :=\n"
                f"  KLawC.Restrict.coexist _ _ (by decide)\n"]
    restricts = [r for r in res_pairs if r.get("why") == RESTRICT_WHY]

    flush("C", conflicts, r_conflict)
    flush("F", fits, r_fit)
    flush("R", restricts, r_restrict)
    flush("K", certs_ok, r_cert)
    flush("Q", qconf, r_qty)
    flush("T", typing, r_typing)
    json.dump({"atoms": {v: k for k, v in atoms.items()}, "acts": {v: k for k, v in acts.items()}},
              open(os.path.join(out, "check_symbols.json"), "w", encoding="utf-8"), ensure_ascii=False)
    return mods, len(certs_ok), len(certs) - len(certs_ok)

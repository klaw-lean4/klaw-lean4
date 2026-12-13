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
                 자치법규(조례·규칙)는 지방자치법 제28조제1항 단서·제29조대로 받는 쪽과 근거를 나누고 읽기로 남김 (#212)
     definition: 같은 가족 안에서 같은 용어를 다르게 정의 (M)
"""
import json, os, pickle, re, sys, hashlib, glob
from collections import Counter, defaultdict
from fractions import Fraction
from math import lcm

try:
    import orjson as _orjson
    _loads = _orjson.loads
    def _dumps_line(obj):
        return _orjson.dumps(obj).decode("utf-8") + "\n"
    def _dumps_bytes_line(obj):
        return _orjson.dumps(obj) + b"\n"
except ImportError:
    _orjson = None
    _loads = json.loads
    def _dumps_line(obj):
        return json.dumps(obj, ensure_ascii=False) + "\n"
    def _dumps_bytes_line(obj):
        return (json.dumps(obj, ensure_ascii=False) + "\n").encode("utf-8")

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from kmem import Pool  # fork 전 gc.freeze (#180)
import ksem
import knp as _knp
import analysis
import kdocs

# 캐시 열쇠: 문장 파서(ksem.py) 전체 + 법령 단위 분석 결과의 형식 번호. 검사 단계(7)만 고치면 캐시는 그대로 쓴다.
# sem_law / _worker 가 내놓는 레코드 모양을 바꾸면 SEM_FORMAT 을 올릴 것.
SEM_FORMAT = b"sem-format-2"
_C_FAST_SRC = os.path.join(HERE, "_ksem_fast.c")
_C_FAST_BYTES = open(_C_FAST_SRC, "rb").read() if os.path.exists(_C_FAST_SRC) else b""
_NORM_BYTES = b"".join(open(os.path.join(HERE, f), "rb").read() for f in ("knorm.py", "norm_rules.json"))  # 표기 규칙 표도 문법이다 (#273)
VERSION = hashlib.sha256(open(os.path.join(HERE, "ksem.py"), "rb").read() + _C_FAST_BYTES + _NORM_BYTES + SEM_FORMAT).hexdigest()[:16]
REC_VERSION = hashlib.sha256(
    open(os.path.abspath(__file__), "rb").read() + open(os.path.join(HERE, "knp.py"), "rb").read()
).hexdigest()[:16]
NSHARD = 64

def _canon(o):
    if isinstance(o, (set, frozenset)):
        return sorted(o, key=repr)
    return str(o)

def law_input_sig(law):
    """문장층에 들어가는 법령 AST 의 해시. 원문이 같아도 klawc 파서가 조·항·호를 다르게 나누면 달라진다(#300).
    원문 파일 이름(file)과 기준일별 만료 표지(expired, _ctx_sig 가 따로 본다)는 뺀다."""
    return hashlib.sha256(json.dumps({k: v for k, v in law.items() if k not in ("file", "expired")}, sort_keys=True,
                                     ensure_ascii=False, default=_canon).encode("utf-8")).hexdigest()[:16]
_KIND_CODE_RX = re.compile(r"C\d{4}")

LEVEL = {"헌법": 0, "법률": 1, "대통령령": 2, "총리령": 3, "부령": 3, "대법원규칙": 3, "국회규칙": 3, "헌법재판소규칙": 3,
         "중앙선거관리위원회규칙": 3, "감사원규칙": 3, "훈령": 4, "예규": 4, "고시": 4, "공고": 4, "지침": 4,
         "조례": 5, "규칙": 6}
_LEVEL_KEYS_LONGEST_FIRST = sorted((k for k in LEVEL if k), key=len, reverse=True)

def level_of(kind, name):
    if _KIND_CODE_RX.fullmatch(kind or ""):
        return 5 if kind == "C0001" else 6  # 자치법규종류: C0001 조례, 그 밖(규칙·훈령·예규)은 조례 아래
    if kind in LEVEL:
        return LEVEL[kind]
    # 부분 일치는 긴 이름부터 본다. 표 순서대로 보면 "헌법재판소규칙"이 "헌법"(0)에 먼저 걸린다 (#94).
    for k in _LEVEL_KEYS_LONGEST_FIRST:
        if k in (kind or ""):
            return LEVEL[k]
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
    n = "".join((name or "").split())
    for suf in ("시행규칙", "시행령"):
        if n.endswith(suf):
            return n[: -len(suf)]
    return n

def ksem_label(r):
    if r["art"] >= kdocs.SEC:  # 판결요지, 별표 1 같은 칸 (#258)
        return kdocs.section_label(r["art"]) + (f" 문단 {r['para']}" if r.get("para") else "")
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
INLINE_EXC_RX = re.compile(r"(?:아니하고는|않고는|아니하고서는|제외하고는|제외하고|제외하며|외에는|외에도|외에|아니면)$")
_EXC_TAIL_RX = re.compile(r"(?:(?:은|는|을|를)?\s*(?:제외하고는|제외하고|제외하며|제외한다|제외한)|(?:하지|되지)?\s*(?:아니하고는|않고는|아니하고서는|아니면)|(?:외에는|외에도|외에))$")

def exc_atom(e, refs=()):
    """예외·괄호 제외·단서를 조건과 같은 명제 원자 공간으로 정규화한다."""
    s = unref(re.sub(r"\s+", " ", e or "").strip(), refs)
    stem = _EXC_TAIL_RX.sub("", s).strip()
    return cond_atom(stem)[0] or canon(s)

_NORM_NP_BRACKET = str.maketrans("", "", "()[]")
_NORM_NP_DET_RX = re.compile(r"^(?:그|이|해당|당해|각)\s+")
_CANON_TAIL_RX = re.compile(r"(?:하지|되지|지|하는|되는|한|된|하|인|이|가|는|은|하면|되면|면)$")
_COND_TAIL_RX = re.compile(r"\s*(?:경우|때)$")
_LEMMA_TAIL_RX = re.compile(r"(?:하|되|시키|받)$")

def norm_np(s):
    if not s:
        return ""
    s = s.translate(_NORM_NP_BRACKET)
    s = _NORM_NP_DET_RX.sub("", s)
    return "".join(s.split())

def canon(x):
    x = "".join(x.split())
    while True:
        y = _CANON_TAIL_RX.sub("", x)
        if y == x or not y:
            return x
        x = y

def sort_conj(t):
    """한 가지 접속어(및, 또는)로만 이어진 조건은 항목을 정렬한다: 'A 및 B' 와 'B 및 A' 는 같은 원자. 및·또는이 섞이면 묶음을 모르므로 그대로 둔다."""
    for op, other in (("및", "또는"), ("또는", "및")):
        if op in t and other not in t:
            parts = [x for x in t.split(op) if x]
            if len(parts) > 1:
                return op + "(" + ",".join(sorted(parts)) + ")"
    return t

def cond_atom(c):
    """조건 → (원자, 부정 여부). 'X하지 아니한 경우' 와 'X하는 경우' 는 같은 원자의 부정/긍정."""
    c = " ".join(c.split())
    m = NEG_RX.search(c)
    if m:
        return sort_conj(canon(c[: m.start()])), True
    c2 = _COND_TAIL_RX.sub("", c)
    return sort_conj(canon(c2)), False

# 책임 사유 조건: "채권자의 책임있는 사유로", "당사자쌍방의 책임없는 사유로" (#40)
# 당사자별 책임 리터럴로 떼어 내면 "채권자 책임 있음"과 "쌍방 책임 없음"이 같은 원자의 긍정·부정이 된다.
# 채무 관계의 당사자는 채권자와 채무자 둘뿐이므로 "당사자쌍방"은 두 리터럴의 부정으로 펼친다.
_FAULT_RX = re.compile(r"(?<![가-힣0-9])(당사자\s*쌍방|쌍방|채권자|채무자)의\s*(?:귀)?책임\s*(?:이\s*)?(있는|없는)\s*사유(?:로\s*인하여|로)?\s*")
_FAULT_PARTY = {"당사자쌍방": ("채권자", "채무자"), "쌍방": ("채권자", "채무자"), "채권자": ("채권자",), "채무자": ("채무자",)}

_FAULT_CONJ = {"또는", "및", "나", "이나", "혹은", "그리고", "와", "과"}
_FAULT_PREV_OK = re.compile(r"(?:[가이은는을를에도]|에서|으로|로|에게|하여|하고|하거나|하면|되어|된|한|,)$")

def cond_lits(c):
    """조건 → 리터럴 목록. 책임 사유 구절은 당사자별 리터럴로, 나머지는 cond_atom 하나로."""
    m = _FAULT_RX.search(c)
    if not m:
        return [cond_atom(c)]
    # 당사자 앞 어절이 접속어('채권자 또는 채무자의')이거나 조사로 끝나지 않는 수식 명사('연대 채무자의')면 펼치지 않는다.
    # 앞 어절은 조사로 끝나야 한다('채무가 당사자쌍방의') (#42 리뷰)
    prev = c[: m.start()].split()
    if prev and (prev[-1] in _FAULT_CONJ or not _FAULT_PREV_OK.search(prev[-1])):
        return [cond_atom(c)]
    who, pol = "".join(m.group(1).split()), m.group(2)
    if pol == "있는" and len(_FAULT_PARTY[who]) > 1:
        return [cond_atom(c)]  # "쌍방의 책임있는"은 '둘 다'인지 '어느 한쪽'인지 갈려 펼치지 않는다
    rest = cond_atom(c[: m.start()] + c[m.end():])
    lits = [("책임:" + p, pol == "없는") for p in _FAULT_PARTY[who]]
    return lits + ([rest] if rest[0] else [])

def lemma(v):
    """술어 어간 → 행위 표제어: '공개하' ·'공개' → '공개'."""
    return _LEMMA_TAIL_RX.sub("", v or "")

# 수치: 값 + 단위 + 관계
NUM = r"(\d+(?:,\d{3})*(?:\.\d+)?)"
QTY_RX = re.compile(NUM + r"\s*(년|개월|월|주|일|시간|분|억\s*원|천만\s*원|백만\s*원|만\s*원|천\s*원|원|명|퍼센트|%)"
                    r"\s*(이내|이상|이하|미만|초과|까지|전까지)?")
RATIO_RX = re.compile(r"(\d+)\s*분의\s*(\d+)\s*(이상|이하|미만|초과)?")
UNIT = {"년": ("month", 12), "개월": ("month", 1), "월": ("month", 1), "주": ("day", 7), "일": ("day", 1),
        "시간": ("minute", 60), "분": ("minute", 1), "억원": ("won", 10 ** 8), "천만원": ("won", 10 ** 7),
        "백만원": ("won", 10 ** 6), "만원": ("won", 10 ** 4), "천원": ("won", 1000), "원": ("won", 1),
        "명": ("person", 1), "퍼센트": ("ratio", None), "%": ("ratio", None)}

QTY_DROPPED = 0  # quantities_ex가 버린 수치 구간 수 (작업자 프로세스별 delta로 추적)

def quantities_ex(text):
    """절 하나의 수치 조건 → {단위종류: (lo, hi, lo_open, hi_open)} (Fraction, hi None = 열림)."""
    out = {}
    def put(kind, lo, hi, lo_o=False, hi_o=False):
        if kind in out:
            plo, phi, plo_o, phi_o = out[kind]
            if lo > plo:
                lo_o = lo_o
            elif plo > lo:
                lo, lo_o = plo, plo_o
            else:
                lo_o = lo_o or plo_o
            if phi is None:
                pass
            elif hi is None:
                hi, hi_o = phi, phi_o
            elif hi < phi:
                pass
            elif phi < hi:
                hi, hi_o = phi, phi_o
            else:
                hi_o = hi_o or phi_o
        out[kind] = (lo, hi, lo_o, hi_o)
    text = RATIO_RX.sub(lambda m: m.group(0).replace("분의", "⁄"), text)  # '3분의 2' 의 '분'을 시간 단위로 읽지 않게
    text = mask_nonbounds(text)
    # 복합 기간 "1년 6개월" = 18개월, 복합 금액 "1억 5천만원" / "2만 5천원" 은 값 하나다
    text = re.sub(r"(\d+)\s*년\s*(\d+)\s*개월", lambda m: f"{int(m.group(1)) * 12 + int(m.group(2))}개월", text)
    text = re.sub(r"(\d+)\s*억\s*(\d+)\s*천만\s*원", lambda m: f"{int(m.group(1)) * 10 + int(m.group(2))}천만원", text)
    text = re.sub(r"(\d+)\s*만\s*(\d+)\s*천\s*원", lambda m: f"{int(m.group(1)) * 10 + int(m.group(2))}천원", text)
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
        lo_o, hi_o = (rel == "초과"), (rel == "미만")
        if rel in ("미만", "초과") and kind == "person" and v.denominator == 1:
            lo, hi = (lo, hi - 1) if rel == "미만" else (lo + 1, hi)
            lo_o, hi_o = False, False
        if rel is None:
            exact[kind] += 1
        put(kind, lo, hi, lo_o, hi_o)
    for m in re.finditer(r"(\d+)\s*⁄\s*(\d+)\s*(이상|이하|미만|초과)?", text):
        den, num = int(m.group(1)), int(m.group(2))
        rel = m.group(3)
        if den == 0:
            continue
        v = Fraction(num, den)
        lo, hi = {None: (v, v), "이상": (v, None), "이하": (Fraction(0), v), "미만": (Fraction(0), v), "초과": (v, None)}[rel]
        put("ratio", lo, hi, rel == "초과", rel == "미만")
    # 관계어 없는 값이 한 절에 둘 이상이면 범위가 아니라 목록("홍보 3명, 통계 1명 …")이다. 한 절 안에서
    # 구간이 비면 분석이 틀린 것이다. 둘 다 버린다(모르는 것은 비교하지 않는다).
    kept = {k: v for k, v in out.items()
            if exact[k] < 2 and (v[1] is None or v[0] < v[1] or (v[0] == v[1] and not v[2] and not v[3]))}
    global QTY_DROPPED
    QTY_DROPPED += len(out) - len(kept)
    return kept

def quantities(text):
    """닫힌 구간(lo, hi)만 돌려주는 호환 래퍼."""
    return {k: (lo, hi) for k, (lo, hi, lo_o, hi_o) in quantities_ex(text).items() if not lo_o and not hi_o}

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

# 자치법규의 법률유보 (지방자치법 제28조제1항 단서, 제29조; #212). 받는 쪽 어휘 표: 행정 내부 → 수익·계약 상대방 → 주민·사인 차례로 본다.
# 사물 주어(계획·장부·기금)는 thing 으로 빼고, 어느 표에도 없는 주어는 other: 주민으로 볼지는 읽기(otherIsResident)로 남긴다.
# 표는 데이터다. 판정(읽기마다 단서를 지키는가)은 Lean KLawC.LocalReserve 가 한다.
LOCAL_ADDR_OFFICIAL = re.compile(
    r"(?:장관|청장|처장|국장|과장|실장|기관의?장|기관|위원회|위원장|위원|의장|공무원|법관|판사|검사|장|대통령|국무총리|정부|국가|"
    r"지방자치단체|시ㆍ도지사|시·도지사|시장|군수|구청장|도지사|교육감|감사원|법원|사무처|사무국|본부|센터|공단|공사|"
    r"의원|간사|서기|출납원|출납공무원|관리관|운용관|보호관|감사관|징수관|분임관|담당자|근무자|당직사령|사령|공무관|운전원|지출원|"
    r"분과|협의회|협의체|자문단|심의회|회의|의회|재단|소송수행자|소송대리인|직원|인계자|인수자|권자|이사|감사|평가단|조사반|"
    r"[시군구도읍면동리])(?:등)?$")
LOCAL_ADDR_BENEF = re.compile(
    r"(?:수탁자|수탁관리자|수탁기관|수탁법인|위탁받은자|대상자|보조사업자|받은자|받으려는자|받고자하는자|받는자|신청인|신청자|선정된자|합격한사람|"
    r"합격한자|대행업자|대행자|대행기관|금고|가맹점|대행점|입주자|입주기업|임차인|회원|참여자|수상자|장학생|수혜자|입소자|운영자|운영주체|"
    r"운영기관|계약상대자|사업시행자|허가를받은자|되려는자|되고자하는자)(?:등)?$")
LOCAL_ADDR_RESIDENT = re.compile(
    r"(?:주민|시민|도민|군민|구민|누구든지|누구|국민|사람|소유자|점유자|사업자|사업주|영업자|이용자|사용자|운전자|관람자|방청인|보호자|"
    r"입장자|방문자|거주자|세대주|납세자|납세의무자|건축주|관리주체|배출자|흡연자|보행자|자)(?:등)?$")
# 공무원도 사인도 될 수 있는 말: 어느 쪽으로도 세지 않는다 (지방공기업 '관리자', 시설 '책임자', 단체 '대표자')
LOCAL_ADDR_AMBIG = re.compile(r"(?<!건축물)(?:관리자|책임자|대표자)(?:등)?$")
# 사람이 아닌 주어: 단서의 대상이 아님을 확실히 아는 경우만 (thing). 모르는 주어는 other 로 두고 읽기로 남긴다 (PR #248 리뷰)
# 꼬리에 고정: 주어의 머리 명사가 사물일 때만. "사용료를 체납한 자"는 사람이다 (PR #248 재리뷰)
LOCAL_ADDR_THING = re.compile(r"(?:잔액|이자|기금|계획|장부|대책|회의록|사용료|수수료|의안|예산|재산|물품)(?:등)?$")
# 불이익 처분의 상대방은 수익 상대방이 아니다 ("시정명령을 받은 자", "과태료 처분을 받은 자")
LOCAL_ADDR_SANCTIONED = re.compile(r"(?:처분|명령|통지|고지|부과)을받은")

# 주어 안 어디에 있든 쪽을 정하는 말 (꼬리만 보면 '위원 및 사무보조자'가 '…자'로, '지원받고자 하는 보호자'가 '보호자'로 간다)
LOCAL_ADDR_OFFICIAL_IN = re.compile(r"위원|공무원|공무직|직원|위촉된|사무보조|인계|대리하는자|대리자|담당자|결재자|감사반|공용차량|소속")
LOCAL_ADDR_BENEF_IN = re.compile(r"받고자|받으려|받은|받는|신청|응시|위탁|수탁|하고자하는|하려는")
# 훈시 문장: 노력·협조·참여를 바라는 꼴 (구속력 있는 의무로 볼지는 읽기로 남긴다)
LOCAL_HORTATORY = re.compile(r"노력하여야|노력해야|힘써야|협조하여야|협조해야|협력하여야|협력해야|이바지하여야|참여하여야|"
                             r"적극(?:적으로|적인)?\s|최대한")
_LOCAL_REF_LAW = re.compile(r"^\s*(?:「(?P<n>[^」]+)」|(?:법|영|같은\s?법|시행령|시행규칙)\s*(?:제|에))")
_LOCAL_REF_ORD = re.compile(r"^\s*(?:조례|이\s?조례|같은\s?조례)\s*제")

def local_addr(subj):
    """자치법규 의무·금지 문장의 받는 쪽: resident · benef · official · thing · other(모름)."""
    s = re.sub(r"[\s⟨⟩]", "", subj or "")
    if LOCAL_ADDR_THING.search(s):
        return "thing"
    if s.startswith("누구"):
        return "resident"  # "누구도"가 꼬리 '도'로 행정 내부에 가지 않게
    if LOCAL_ADDR_SANCTIONED.search(s) and LOCAL_ADDR_RESIDENT.search(s):
        return "resident"
    if LOCAL_ADDR_AMBIG.search(s):
        return "other"
    if LOCAL_ADDR_OFFICIAL.search(s) or LOCAL_ADDR_OFFICIAL_IN.search(s):
        return "official"
    if LOCAL_ADDR_BENEF.search(s) or LOCAL_ADDR_BENEF_IN.search(s):
        return "benef"
    if LOCAL_ADDR_RESIDENT.search(s):
        return "resident"
    return "other"

def local_law_name(n, org=""):
    """「…」 이름이 자치법규인가: '조례'가 들었거나, 이 자치법규의 지자체 이름(원문 지자체기관명의 낱말)으로 시작한다.
    국가 부령(「주차장법 시행규칙」, 「도로와 다른 시설의 연결에 관한 규칙」)은 법령이다 (PR #248 리뷰).
    지자체 이름을 접두 패턴으로 추측하지 않는다: '도시 …', '군 …' 으로 시작하는 국가 법령이 있다."""
    if "조례" in n:
        return True
    k = "".join(n.split())
    return any(k.startswith(t) for t in (org or "").split() if len(t) >= 2)

def local_basis(ref_texts, lv, org=""):
    """인용 문구가 위임 근거인가. 조례(5)는 법령만(자치법규 「…조례」·「○○시 …규칙」은 아님, 국가 부령은 법령),
    규칙(6)은 법령 또는 조례."""
    for t in ref_texts:
        m = _LOCAL_REF_LAW.match(t or "")
        if m:
            n = (m.group("n") or "").strip()
            local = bool(n) and local_law_name(n, org)
            if not local or lv >= 6 and "조례" in n:
                return True
        if lv >= 6 and _LOCAL_REF_ORD.match(t or ""):
            return True
    return False

def local_purpose_basis(res, lv, org=""):
    """제1조(목적)가 상위 법령을 드는가 ("「갑법」에서 위임된 사항", "「갑법」에 따라 필요한 사항").
    이것을 조마다의 위임 근거로 볼지는 읽기(KLawC.LocalReserve.Reading.purposeDelegates)로 남긴다."""
    for r in res:
        if r.get("art") == 1000:
            names = re.findall(r"「([^」]+)」", r.get("text") or "")
            if local_basis([f"「{n}」" for n in names] + list(r.get("refs") or []), lv, org):
                return True
    return False

ORD_DELEG_RX = re.compile(r"조례(?:로|가)\s*정하(?:는|ㄴ|여|도록|ㄹ|고)|조례로\s*정한다")
_ORD_WS_RX = re.compile(r"\s+")

def _norm_law_name(name):
    return "".join((name or "").split())

def extract_ordinance_delegations(laws):
    """법령(헌법·법률·대통령령·총리령/부령, lv <= 3)에서 '조례로 정한다/정하는' 위임 조 표를 결정적으로 추출한다 (#249)."""
    rows = []
    for l in laws:
        if l.get("context") or l.get("doc"):
            continue
        lv = level_of(l["kind"], l["name"])
        if lv > 3:
            continue
        lid, lname = str(l["id"]), l["name"]
        for art in l.get("articles") or ():
            if art.get("deleted") or art.get("future"):
                continue
            code = art["code"]
            t0 = art.get("text") or ""
            if ORD_DELEG_RX.search(t0):
                rows.append({"law": lid, "law_name": lname, "level": lv, "art": code, "para": 0,
                             "snippet": _ORD_WS_RX.sub(" ", t0).strip()[:120]})
            for p in art.get("paras") or ():
                if p.get("deleted"):
                    continue
                hit = None
                pt = p.get("text") or ""
                if ORD_DELEG_RX.search(pt):
                    hit = pt
                else:
                    for it in p.get("items") or ():
                        itt = it.get("text") or ""
                        if ORD_DELEG_RX.search(itt):
                            hit = itt; break
                        for sub in it.get("subs") or ():
                            st = sub.get("text") or ""
                            if ORD_DELEG_RX.search(st):
                                hit = st; break
                        if hit is not None:
                            break
                if hit is not None:
                    rows.append({"law": lid, "law_name": lname, "level": lv, "art": code, "para": p["no"],
                                 "snippet": _ORD_WS_RX.sub(" ", hit).strip()[:120]})
    rows.sort(key=lambda r: (r["law"], r["art"], r["para"]))
    return rows

def write_ordinance_delegations(laws, path):
    rows = extract_ordinance_delegations(laws)
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        for r in rows:
            f.write(json.dumps(r, ensure_ascii=False) + "\n")
    return rows

def load_ordinance_delegation_names(paths):
    names = set()
    for p in paths or ():
        if not p or not os.path.exists(p):
            continue
        with open(p, encoding="utf-8") as f:
            for ln in f:
                ln = ln.strip()
                if not ln:
                    continue
                r = json.loads(ln)
                nm = _norm_law_name(r.get("law_name") or "")
                if nm:
                    names.add(nm)
    return frozenset(names)

def ord_deleg_sig(names):
    if not names:
        return None
    return hashlib.sha256("\n".join(sorted(names)).encode("utf-8")).hexdigest()[:16]

def local_law_names(ref_texts, lv, org=""):
    """인용 문구에서 상위 법령 이름(공백 제거) 집합을 뽑는다 (#249)."""
    out = set()
    for t in ref_texts:
        for n in re.findall(r"「([^」]+)」", t or ""):
            n = n.strip()
            if n and not local_law_name(n, org):
                out.add(_norm_law_name(n))
    return out

def local_purpose_names(res, lv, org=""):
    """제1조(목적)에서 인용한 상위 법령 이름 집합 (#249)."""
    out = set()
    for r in res:
        if r.get("art") == 1000:
            out |= local_law_names([r.get("text") or ""] + list(r.get("refs") or []), lv, org)
    return out

def local_law_delegates(art_refs, purpose_names, lv, org, ord_deleg_names):
    """조 안 또는 제1조에서 인용한 상위 법령에 조례 위임 조가 있는가 (#249)."""
    if not ord_deleg_names:
        return False
    names = local_law_names(art_refs, lv, org) | purpose_names
    return any(n in ord_deleg_names for n in names)

ANAPH_COND = re.compile(r"^(?:이|그)\s*(?:경우|때)$")
PARA_COND = re.compile(r"^(?:(전)항|제(\d+)항)(?:의|에\s*따른)?\s*(?:경우|때)$")
EACH_ITEM = re.compile(r"다음\s*각\s*호")
MAX_FOLD = 25

def resolve_anaphora(res):
    """같은 조·항 안의 조응어를 앞 문장의 조건·주체로 푼다. 풀 수 없으면 그대로 둔다 (추측하지 않는다).
    '이 경우' → 바로 앞 본문 문장의 첫 '…경우' 조건, '전항의 경우'·'제N항의 경우' → 그 항의 첫 '…경우' 조건, '그 임기' → 앞 문장의 주체의 임기."""
    out = list(res)
    para_cond = {}     # (조, 항) → 가장 최근 본문 문장의 첫 '…경우' 조건
    last_subj = {}     # 조 → 가장 최근 문장의 주체
    for k, r in enumerate(res):
        if not r.get("ok") or r["unit"] not in ("article", "para") or not r.get("ir"):
            continue
        art, para, changed = r["art"], r["para"], False
        new_irs = []
        for ir in r["ir"]:
            ir2, conds = dict(ir), []
            for c in ir.get("conds", []):
                c0, pm = c.strip(), None
                pm = PARA_COND.match(c0)
                ref = None
                if ANAPH_COND.match(c0):
                    ref = para_cond.get((art, para))
                elif pm:
                    ref = para_cond.get((art, para - 1 if pm.group(1) else int(pm.group(2))))
                if ref:
                    conds.append(ref); changed = True
                else:
                    conds.append(c)
            ir2["conds"] = conds
            sj = (ir.get("subj") or "").strip()
            ms = ANAPH_RX.match(sj)
            if ms and art in last_subj and re.match(r"임기", sj[ms.end():].strip()):
                ir2["subj"] = f"{last_subj[art]}의 {sj[ms.end():].strip()}"; changed = True
            new_irs.append(ir2)
        if changed:
            out[k] = {**r, "ir": new_irs, "anaph_res": True}
        ir0 = r["ir"][0]
        if r["role"] == "main":
            keep = [c for c in ir0.get("conds", []) if re.search(r"(?:경우|때)$", c.strip()) and not ANAPH_COND.match(c.strip())]
            if keep:
                para_cond[(art, para)] = keep[0]
            sj = (ir0.get("subj") or "").strip()
            if sj and not ANAPH_RX.match(sj):
                last_subj[art] = sj
    return out

def fold_items(res):
    """'다음 각 호의 어느 하나에 해당하는 …' 머리말은 각 호를 하나씩 대입한 규범을 덧붙인다 (호마다 한 가지 갈래). 요약 규범은 그대로 둔다."""
    items = defaultdict(list)
    for r in res:
        if r.get("ok") and r["unit"] == "item" and r.get("ir") and r["ir"][0].get("mod") == "ITEM":
            items[(r["art"], r["para"])].append(r)
    extra = []
    for r in res:
        if not r.get("ok") or r["unit"] not in ("article", "para") or not r.get("ir") or r["ir"][0].get("mod") not in DEONTIC:
            continue
        its = items.get((r["art"], r["para"]), [])
        if not its or len(its) > MAX_FOLD:
            continue
        ir0 = r["ir"][0]
        in_cond = [i for i, c in enumerate(ir0.get("conds", [])) if EACH_ITEM.search(c)]
        in_obj = EACH_ITEM.search(ir0.get("obj") or "")
        in_subj = EACH_ITEM.search(ir0.get("subj") or "")
        if not (in_cond or in_obj or in_subj):
            continue
        for it in its:
            x = it["ir"][0]
            irefs = it.get("refs", [])
            ir2 = dict(ir0)
            if x.get("cond") and in_cond:
                cv = unref(x["cond"], irefs)
                ir2["conds"] = [cv if i in in_cond else c for i, c in enumerate(ir0["conds"])]
            elif x.get("np") and (in_obj or in_subj):
                nv = unref(x["np"], irefs)
                if in_obj:
                    ir2["obj"] = nv
                if in_subj:
                    ir2["subj"] = nv
            else:
                continue
            extra.append({**r, "ir": [ir2], "orig_item": r.get("item", 0), "item": it["item"], "folded": True,
                          "readings": max(r.get("readings", 1), it.get("readings", 1)),
                          "readings_truncated": bool(r.get("readings_truncated") or it.get("readings_truncated")),
                          "text": (r["text"] + " ⟨" + it["text"] + "⟩")[:300]})
    return res + extra

# 기한의 차이 제약: x_to - x_from <= w (일 단위). 사건은 어간(명사)으로만 식별한다.
DL_BEFORE = re.compile(r"(?P<e1>[가-힣]{2,8}?)일\s*(?P<d>\d+)\s*일\s*전까지\s*(?P<e2>[가-힣]{2,8}?)(?:하여야|하여야\s*한다)")
DL_WITHIN = re.compile(r"(?P<e2>[가-힣]{2,8}?)(?:한|된)\s*날부터\s*(?P<d>\d+)\s*일\s*이내에\s*(?:[가-힣]{1,8}\s*){0,3}?(?P<e1>[가-힣]{2,8}?)(?:하여야|하여야\s*한다)")
DL_AFTER = re.compile(r"(?P<e1>[가-힣]{2,8}?)일부터\s*(?P<d>\d+)\s*일\s*이상\s*경과한\s*(?:후|날)[에는]*\s*(?:[가-힣]{1,8}\s*){0,3}?(?P<e2>[가-힣]{2,8}?)(?:하여야|할\s*수)")

def deadlines(law, fam, res):
    """조·항 본문에서 두 사건 사이의 일수 제약을 뽑는다: [{fam, law, art, para, e_from, e_to, w, text}]."""
    out = []
    for r in res:
        if not r.get("ok") or r["unit"] not in ("article", "para") or r.get("folded"):
            continue
        t = r.get("text", "")
        for rx, mk in ((DL_BEFORE, lambda m: (m["e1"], m["e2"], -int(m["d"]))),   # e1 일 d 일 전까지 e2: e2 - e1 <= -d
                       (DL_WITHIN, lambda m: (m["e2"], m["e1"], int(m["d"]))),    # e2 한 날부터 d 일 이내 e1: e1 - e2 <= d
                       (DL_AFTER, lambda m: (m["e2"], m["e1"], -int(m["d"])))):   # e1 일부터 d 일 이상 경과한 후 e2: e1 - e2 <= -d
            for m in rx.finditer(t):
                a, b, w = mk(m)
                out.append({"fam": fam, "law": law["id"], "law_name": law["name"], "art": r["art"], "para": r["para"],
                            "item": 0, "e_from": a, "e_to": b, "w": w, "text": t[:240]})
    return out

SCOPE_RX = re.compile(r"이\s*(법|영|규칙|조례|조|항|장|절)에서")
LABEL_SUBJ = re.compile(r"^(제\d+조(?:의\d+)?제\d+호)에따른(?:자|것|사람)$")

def expiry_of(rows, art, para, item):
    """그 조·항·호를 덮는 효력 기한(klawc.mark_expired)이 모두 기준일 전에 지났으면 가장 늦은 기한 [연, 월, 일], 아니면 None (#214)."""
    hit = [r for r in rows or () if r[0] == art and (not r[1] and not r[2] or r[1] == para) and r[2] in (0, item)]
    return list(max(r[3] for r in hit)) if hit and all(r[4] for r in hit) else None

def law_records(law, res, ctx, counts=None):
    """한 법령의 결과 → 검사 레코드 (규범·수치·정의·타입 후보). 작업자 프로세스 안에서 만든다.
    counts: 자치법규 의무·금지 문장의 받는 쪽·근거별 수 (coverage.json local_reserve 의 분모)."""
    fam, lv = ctx["fam"], ctx["level"]
    doc, case_atom = ctx.get("doc", ""), ctx.get("case_atom")
    exempt = defaultdict(list)
    art_basis = defaultdict(bool)
    art_refs = defaultdict(list)  # 조 안 어느 문장이든 상위·다른 법령을 인용한 문구: 위임 근거 확인용 (#45 리뷰)
    para_refs = defaultdict(list)  # 같은 것을 항 단위로: 항 자신의 인용을 먼저 본다 (#45 리뷰 2)
    all_refs = defaultdict(list)  # 조 안의 모든 인용 문구: 자치법규 위임 근거(local_basis)용
    for r in res:
        if r.get("ok") and r.get("role") == "proviso" and r.get("ir") and r["ir"][0].get("mod") == "EXEMPT":
            ir0 = r["ir"][0]
            atom_txt = " ".join(ir0.get("conds", []) + list(ir0.get("args", [])) + ([ir0["subj"]] if ir0.get("subj") else []))
            ex_v = exc_atom(atom_txt or r["text"], r.get("refs", []))
            if ex_v:
                exempt[(r["art"], r["para"], r["item"], r["sent"] - 1)].append(ex_v)
        for t in r.get("refs", []):
            all_refs[r["art"]].append(t)
            if re.match(r"^(?:「|법\s*제|영\s*제|같은\s?법)", t.strip()):
                art_basis[r["art"]] = True
                art_refs[r["art"]].append(t.strip())
                para_refs[(r["art"], r["para"])].append(t.strip())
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
    res = fold_items(resolve_anaphora(res))
    # 정의의 스코프: 정의 조항의 머리말이 "이 조에서"·"이 항에서" 면 그 조·항 안에서만 통한다.
    art_scope = {}
    for r in res:
        if r["unit"] in ("article", "para") and r["art"] not in art_scope and re.search(r"용어|정의|뜻", r.get("text", "")):
            ms = SCOPE_RX.search(r.get("text", ""))
            if ms:
                art_scope[r["art"]] = (ms.group(1), r["para"] if ms.group(1) == "항" else 0)
    # "제2조제3호에 따른 자" 는 그 호가 정의한 용어와 같다 (union-find 로 라벨과 용어를 묶는다)
    uf, lab2term = analysis.UnionFind(), {}
    for r in res:
        if r.get("ok") and r.get("item") and r.get("ir") and r["ir"][0].get("mod") == "DEF":
            qt = re.match(r"^\s*(?:\d+\.\s*)?[\"“]([^\"”]{1,60})[\"”]", r["text"])
            if qt:
                lab = f"제{r['art'] // 1000}조" + (f"의{r['art'] % 1000}" if r["art"] % 1000 else "") + f"제{r['item'] // 1000}호"
                term = re.sub(r"\s+", "", qt.group(1))
                uf.union(lab, term); lab2term[lab] = term
    norms, qtys, defs, typing = [], [], [], []
    purpose = None  # 제1조 위임 선언: 자치법규 후보가 처음 나올 때 한 번 계산
    for k, r in enumerate(res):
        if not r.get("ok"):
            continue
        for ri, ir in enumerate(r.get("ir", [])):
            mod = ir.get("mod")
            if mod == "DEF" and ri == 0:
                if case_atom:
                    continue  # 판례의 "'갑'이란 …"은 법령의 정의 조항이 아니다 (#258)
                # 인용 자리표시 ⟦Rn⟧ 는 원문으로 되돌린다: 「관외 승진전출자」·「관외 감찰전출자」가 같은 ⟦R0⟧ 로 묶이면 안 된다 (#3)
                body = re.sub(r"[\s\"'“”]", "", unref(ir.get("body", ""), r.get("refs", [])))
                # 한 단위에 정의가 둘 이상 붙은 경우(본문만 있는 조문을 통째로 읽은 것)는 건너뛴다
                multi = len(re.findall(r"[\"“][^\"”]{1,60}[\"”]\s*(?:\([^)]*\)\s*)?(?:이)?(?:란|라\s*함은)", r["text"])) > 1
                # 용어 열쇠는 원문의 따옴표 속 그대로: "비수기(평일)" 과 "비수기(주말)" 은 다른 용어다
                qt = re.match(r"^\s*(?:\d+\.\s*)?[\"“]([^\"”]{1,60})[\"”]", r["text"])
                term = re.sub(r"\s+", "", qt.group(1)) if qt else ir.get("term", "").strip()
                term = unref(term, r.get("refs", [])).strip("「」")
                # "제6조제9호에 따른 항공기를 말한다" 는 다른 정의를 가리키기만 한다: 정의 불일치 비교 대상이 아니다 (#3)
                if DEF_RECITE_RX.fullmatch(body) and DEF_RECITE_RX.fullmatch(body).group("t") == term:
                    continue
                sc = art_scope.get(r["art"], ("법", 0))
                skey = "" if sc[0] in ("법", "영", "규칙", "조례") else f"{law['id']}:{r['art']}:{sc[1]}"
                # 조약의 '네덜란드에 있어서는' 은 '네덜' 의 정의가 아니다: 낱말 가운데의 '란' 을 정의 표지로 읽은 것 (#258)
                if law.get("doc") and not qt and re.search(re.escape(term) + r"란[가-힣]", r["text"]):
                    continue
                if body and not multi:
                    xp = expiry_of(ctx.get("expired"), r["art"], r.get("para", 0), r.get("item", 0))
                    defs.append({**({"expired": xp} if xp else {}), "fam": fam, "term": term, "scope": sc[0], "scope_key": skey, "body": body, "law": law["id"],
                                 "law_name": law["name"], "art": r["art"], "para": r.get("para", 0), "item": r.get("item", 0),
                                 "text": r["text"][:240]})
                continue
            if r["unit"] in ("item", "mok") or not ir.get("subj"):
                continue
            subj = unref(norm_np(ir["subj"]), r.get("refs", []))
            ml = LABEL_SUBJ.match(subj)
            if ml and ml.group(1) in lab2term and uf.same(ml.group(1), lab2term[ml.group(1)]):
                subj = lab2term[ml.group(1)]  # "제2조제3호에따른자" → 그 호가 정의한 용어
            if BAD_SUBJ.search(subj):
                continue  # 주어 자리에 동사·부사어 조각이 온 분석('…에 대해서는', '…이 끝나'): 비교 대상에서 뺀다
            act = unref(f"{norm_np(ir.get('obj'))}|{lemma(ir.get('verb', ''))}", r.get("refs", []))
            if re.search(r"다음\s?각\s?(?:호|목)", (ir.get("obj") or "") + " " + " ".join(ir.get("args", []))):
                act += f"@{r['art']}.{r['para']}"  # '다음 각 호의 행위'는 그 항에 딸린 목록을 가리킨다: 항마다 다른 행위
            refs_r = r.get("refs", [])
            qual = sorted(canon(unref(a, refs_r)) for a in ir.get("args", []) if a)  # 부사어(때·곳·방법·횟수): 행위를 좁히는 한정어
            # 명사구 층: 주체의 범위가 갈리면("A 및 B의 대표자") 읽기마다 다른 주체 열쇠를 낸다. 모두 남기고 하나를 고르지 않는다.
            variants, sheads, ntrunc = [subj], None, False
            if _knp.available() and ir.get("subj"):
                na = _knp.analyze(ir["subj"])
                if na["ok"]:
                    ntrunc = na["truncated"]
                    sheads = sorted({"".join(unref(h, r.get("refs", [])) for h in hs) for hs in na["heads"]})
                    keys = sorted({_knp.np_key(x) for x in na["readings"]})
                    if len(keys) > 1:
                        variants = [f"{subj}⟨{unref(k, r.get('refs', []))}⟩" for k in keys]
            # art 는 정수 조 코드(제N조의M = N*1000+M): group_conflicts 의 x·y 순서와 항 쌍 방향이 이 전제에 기댄다 (#55)
            base = {"law": law["id"], "law_name": law["name"], "level": lv, "fam": fam, "art": r["art"],
                    "para": r["para"], "item": r.get("item", 0), "sent": r["sent"], "role": r["role"], "subj": subj,
                    "act": act, "obj_raw": re.sub(r"\s+", "", ir.get("obj") or "") + (act[act.index("@"):] if "@" in act else ""), "qual": qual, "text": r["text"][:300], "reading": ri, "readings": max(r.get("readings", 1), len(variants)), "truncated": bool(r.get("readings_truncated")) or ntrunc, "anaph_res": bool(r.get("anaph_res")), "folded": bool(r.get("folded")),
                    "idx": k, "subj_heads": sheads, **({"doc": doc} if doc else {})}
            xp = r.get("expired") or expiry_of(ctx.get("expired"), r["art"], r["para"], r.get("item", 0))
            if xp:
                base["expired"] = xp  # 부칙이 정한 효력 기한이 기준일 전에 지났다: 짝을 만들 때 뺀다 (#214)
            # 판례류의 규범은 그 문서의 사안을 전제로 한다. 사안은 형식화하지 않았으므로 원자 하나로 남긴다 (#258)
            case_conds = [(case_atom, False)] if case_atom else []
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
                for kind, (lo, hi, lo_o, hi_o) in (quantities_ex(r["text"]).items() if qqual is not None else ()):
                    qtys.append({**base, "subj": qsubj, "mod": mod, "kind": kind, "defin": defin,
                                 "anaph": anaph, "qqual": qqual,
                                 "conds": sorted([list(cond_atom(unref(c, refs_r))) for c in ir.get("conds", [])] + [list(c) for c in case_conds]),
                                 "lo": [lo.numerator, lo.denominator],
                                 "hi": None if hi is None else [hi.numerator, hi.denominator],
                                 "lo_open": lo_o, "hi_open": hi_o})
            if mod not in DEONTIC or act == "|":
                continue
            ex_inline = [exc_atom(e, refs_r) for e in ir.get("excs", []) if INLINE_EXC_RX.search(e.strip())]
            ex_paren = [exc_atom(e, refs_r) for e in r.get("paren_excl", [])]
            ex_prov = exempt.get((r["art"], r["para"], r.get("orig_item", r.get("item", 0)), r["sent"]), []) if r["role"] == "main" else []
            ex_all = list(dict.fromkeys(e for e in (ex_prov + ex_inline + ex_paren) if e))
            over_all = [unref(e, refs_r) for e in ir.get("excs", []) if not INLINE_EXC_RX.search(e.strip())]
            conds = case_conds + [l for c in ir.get("conds", []) for l in cond_lits(unref(c, refs_r))]
            # 위임 범위 원자는 conds 에 넣지 않고 따로 둔다. 다른 비교(특별규정 등)에 끼어들지 않게 하고,
            # 위임 해소의 Lean 증명을 만들 때만 조건에 붙인다 (#44, 산림문화휴양법 제11조의4 ①/⑤)
            deleg = deleg_atoms(ir.get("args", []), refs_r) if mod in POS else []
            for sv in variants:
                n = {**base, "subj": sv, "mod": mod, "conds": list(conds), "deleg": list(deleg),
                     "overrides": over_all,
                     "excs": ex_all,
                     "refs": refs_r, "art_refs": sorted(set(art_refs.get(r["art"], []))),
                     "para_refs": sorted(set(para_refs.get((r["art"], r["para"]), [])))}
                # 요지·회답은 문서가 인용한 법령 가족마다 넣는다(없으면 문서 안에서만). 주문은 당사자에게만 미친다 (#258)
                fams = ctx.get("fams") if r["art"] != kdocs.ORDER else None
                norms += [{**n, "fam": x} for x in fams] if fams else [n]
            if ri == 0 and not doc and lv >= 5 and mod in ("OBL", "PROH", "NOPOWER") and r["art"] not in ctx.get("skip_arts", ()):
                # 자치법규: 받는 쪽과 위임 근거를 나눠 적고, 어떤 읽기에서 단서에 걸리는 것만 후보로 낸다 (KLawC.LocalReserve)
                addr = local_addr(subj)
                abasis = local_basis(all_refs.get(r["art"], []), lv, law.get("org", ""))
                if purpose is None:
                    purpose = local_purpose_basis(res, lv, law.get("org", ""))
                    pnames = local_purpose_names(res, lv, law.get("org", ""))
                ld = local_law_delegates(all_refs.get(r["art"], []), pnames, lv, law.get("org", ""), ctx.get("ord_deleg"))
                hort = bool(LOCAL_HORTATORY.search(r["text"]))
                if counts is not None:
                    counts[f"{addr}|{'basis' if abasis else 'law_deleg' if ld else 'purpose' if purpose else 'none'}"] += 1
                if addr in ("resident", "benef", "other") and not abasis and not ld:
                    typing.append({**base, "mod": mod, "rooted": bool(ctx.get("chain")), "chain": ctx.get("chain") or [],
                                   "local": {"addr": addr, "art_basis": False, "purpose_basis": purpose, "hortatory": hort,
                                             "law_delegates": False,
                                             "all_readings": addr == "resident" and not purpose and not hort}})
            elif ri == 0 and not doc and lv >= 2 and mod in ("OBL", "PROH", "NOPOWER") and not art_basis[r["art"]] \
                    and not PUBLIC_SUBJ.search(subj) \
                    and not r.get("refs") and r["art"] not in ctx.get("skip_arts", ()):
                typing.append({**base, "mod": mod, "rooted": bool(ctx.get("chain")), "chain": ctx.get("chain") or []})
    dls = [] if case_atom else deadlines(law, fam, res)
    for d in dls:
        xp = expiry_of(ctx.get("expired"), d["art"], d["para"], 0)
        if xp:
            d["expired"] = xp
    return norms, qtys, defs, typing, dls

# ---------------------------------------------------------------- 5. sem (작업자)
def sem_law(law):
    out = []
    def put(res, a, p, i, m, unit):
        res.update({"law": law["id"], "art": a, "para": p, "item": i, "mok": m, "unit": unit})
        out.append(res)
    for art in law["articles"]:
        if art.get("deleted") or art.get("future"):
            continue
        a = art["code"]
        if not art.get("no_sem") and ksem.clean(art["text"], article=True):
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
            "tail": Counter(), "at": Counter(), "tags": Counter(), "ambiguous": 0, "trunc": 0, "unused_defs": 0, "use_before_def": 0, "qty_drop": 0, "local_reserve": Counter(), "expired": Counter(), "examples": defaultdict(list)}

_DEF_QT_RX = re.compile(r"^\s*(?:\d+\.\s*)?[\"“]([^\"”]{1,60})[\"”]")
_SKIP_TITLE_RX = re.compile(r"목적|정의|시행일|적용\s*범위")

def def_flow(res):
    """정의어 자료 흐름: 활성 변수(analysis.live_names)로 뒤에서 한 번도 쓰이지 않은 정의, 도달 정의(analysis.reaching_definitions)로
    정의보다 앞에서 쓰인 정의어를 센다. 직선 체인 0→1→…→M-1 위에서 O(M) 단일 순회로 동치 값을 계산한다."""
    terms = {}
    for k, r in enumerate(res):
        if r.get("ok") and r.get("ir") and r["ir"][0].get("mod") == "DEF":
            qt = _DEF_QT_RX.match(r.get("text", ""))
            if qt:
                terms.setdefault(k, "".join(qt.group(1).split()))
    if not terms:
        return 0, 0
    rx = re.compile("|".join(sorted((re.escape(t) for t in set(terms.values())), key=len, reverse=True)))
    use = {}
    for k, r in enumerate(res):
        body = "".join((r.get("text", "")).split())
        found = set(rx.findall(body))
        if k in terms:
            found.discard(terms[k])
        if found:
            use[k] = found
    # 역방향 활성 변수 동치 순회: live_set == live_names(nodes, edges, use, define)[k]
    unused = 0
    live_set = set()
    for k in range(len(res) - 1, -1, -1):
        t = terms.get(k)
        if t is not None:
            if t not in live_set:
                unused += 1
            live_set.discard(t)
        uk = use.get(k)
        if uk:
            live_set.update(uk)
    # 순방향 도달 정의 동치 순회: defined_so_far 에 없으면 입구의 ('?', t) 가 살아 도달함
    early = 0
    defined_so_far = set()
    for k in range(len(res)):
        uk = use.get(k)
        if uk:
            for t in uk:
                if t not in defined_so_far:
                    early += 1
        t = terms.get(k)
        if t is not None:
            defined_so_far.add(t)
    return unused, early

def _stats(law, res, lv):
    st = new_stats()
    st["unused_defs"], st["use_before_def"] = def_flow(res)
    for r in res:
        key = "ok" if r["ok"] else "fail"
        st["unit"][(r["unit"], key)] += 1
        st["level"][(lv, key)] += 1
        if r["ok"]:
            st["mod"][(r.get("ir") or [{}])[0].get("mod", "?")] += 1
            st["rule"][r.get("rule", "?")] += 1
            st["trunc"] += bool(r.get("readings_truncated"))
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

def _front_requests(law):
    """sem_law 가 부르는 ksem 함수들을 같은 차례의 ksem-front 요청으로 (#180). _front_assemble 이 같은 차례로 받는다.
    조 본문은 clean 결과를 보고 analyze_text 를 부르므로 둘을 함께 보내고, 받는 쪽에서 clean 이 비면 버린다."""
    for art in law["articles"]:
        if art.get("deleted") or art.get("future"):
            continue
        yield {"op": "clean", "text": art["text"], "article": True}
        yield {"op": "text", "text": art["text"], "article": True}
        for para in art["paras"]:
            if para.get("deleted"):
                continue
            if para["text"]:
                yield {"op": "text", "text": para["text"], "article": False}
            for it in para["items"]:
                yield {"op": "clean", "text": it["text"], "article": False}
                yield {"op": "item", "text": it["text"]}
                for sub in it.get("subs", []):
                    yield {"op": "clean", "text": sub["text"], "article": False}
                    yield {"op": "item", "text": sub["text"]}

def _front_assemble(law, nxt):
    """ksem-front 응답(nxt() 가 차례로 하나씩 줌)으로 sem_law(law) 와 같은 목록을 만든다."""
    out = []
    def put(res, a, p, i, m, unit):
        res.update({"law": law["id"], "art": a, "para": p, "item": i, "mok": m, "unit": unit})
        out.append(res)
    def item(a, p, i, m, unit):
        t, x = nxt()["out"], nxt()
        if t and t != "삭제":
            r = x["res"]
            r["ok"] = x["ok"]; r["text"] = t
            put(r, a, p, i, m, unit)
    for art in law["articles"]:
        if art.get("deleted") or art.get("future"):
            continue
        a = art["code"]
        c, t = nxt()["out"], nxt()["out"]
        if c:
            for r in t:
                put(r, a, 0, 0, 0, "article")
        for para in art["paras"]:
            if para.get("deleted"):
                continue
            if para["text"]:
                for r in nxt()["out"]:
                    put(r, a, para["no"], 0, 0, "para")
            for it in para["items"]:
                item(a, para["no"], it["no"], 0, "item")
                for sub in it.get("subs", []):
                    item(a, para["no"], it["no"], sub["no"], "mok")
    return out

def _sem_cached(law, path, sig=None):
    """_worker 가 sem 캐시를 쓸 수 있는가(같은 조건)."""
    if any(x.get("future") for x in law["articles"]):
        return False
    if sig is None:
        sig = law_input_sig(law)
    try:
        with open(path, "rb") as f:
            meta = _loads(f.readline())
        return bool(isinstance(meta, dict) and meta.get("_meta") and meta.get("sha256") == law["sha256"]
                    and meta.get("version") == VERSION and not meta.get("volatile") and meta.get("ast") == sig)
    except (FileNotFoundError, ValueError):
        return False

def _front_run(front, laws, pre_dir, jobs):
    """sem 캐시가 없는 법령의 문장 분석을 ksem-front 한 번으로 돌려 pre_dir/<id>.jsonl(IR 한 줄씩)에 둔다.
    _worker 는 sem_law 대신 이 파일을 읽는다. 요청과 응답은 파일·파이프로 흘려 법령 하나씩만 메모리에 든다."""
    import subprocess
    os.makedirs(pre_dir, exist_ok=True)
    req = os.path.join(pre_dir, "_requests.jsonl")
    with open(req, "w", encoding="utf-8") as fo:
        for l in laws:
            for q in _front_requests(l):
                fo.write(json.dumps(q, ensure_ascii=False) + "\n")
    with open(req, "rb") as fi, subprocess.Popen([front, "run", "--jobs", str(jobs or os.cpu_count() or 1)],
                                                 stdin=fi, stdout=subprocess.PIPE) as pr:
        nxt = lambda: json.loads(pr.stdout.readline())
        for l in laws:
            res = _front_assemble(l, nxt)
            with open(os.path.join(pre_dir, f"{l['id']}.jsonl"), "wb") as f:
                f.writelines(_dumps_bytes_line(r) for r in res)
        rest = pr.stdout.read()
    if pr.returncode != 0 or rest:
        raise RuntimeError(f"ksem-front 이 실패했습니다 (rc {pr.returncode}, 남은 출력 {len(rest)}바이트)")
    os.unlink(req)

def _worker(job):
    law, out, ctx = job[:3]
    sig = job[3] if len(job) > 3 else None  # 부모가 미리 계산한 law_input_sig(#300)
    pre = job[4] if len(job) > 4 else None  # ksem-front 가 미리 분석한 파일(_front_run)
    path = os.path.join(out, "sem", f"{law['id']}.jsonl")
    try:
        res, cached = None, False
        # 기준일에 따라 결과가 달라지는 법령(volatile)은 캐시로 읽지 않는다. 그래도 이번 결과는 써 둔다:
        # 벌칙 대상(penalty_targets)·준용 옮김(propagate_junyong)이 이 파일을 읽으므로, 안 쓰면 그 법령이 조용히 빠지거나
        # 다른 기준일에 쓴 옛 파일이 읽힌다(#299). _meta.volatile 이 참인 파일은 다음 실행도 캐시로 쓰지 않는다.
        volatile = any(x.get("future") for x in law["articles"])
        if sig is None:
            sig = law_input_sig(law)  # 원문 해시만으로는 파서 변경을 모른다(#300)
        try:  # 캐시: 원문 해시·문법 버전·파서 결과가 같고 기준일에 매이지 않은 결과면 그대로 쓴다
            if volatile:
                raise FileNotFoundError
            with open(path, "rb") as f:
                meta = _loads(f.readline())
                if isinstance(meta, dict) and meta.get("_meta") and meta.get("sha256") == law["sha256"] and meta.get("version") == VERSION \
                        and not meta.get("volatile") and meta.get("ast") == sig:
                    res = [_loads(l) for l in f]
                    cached = True
        except (FileNotFoundError, ValueError):
            pass
        if res is None:
            if pre:
                with open(pre, "rb") as f:
                    res = [_loads(l) for l in f]
            else:
                res = sem_law(law)
            with open(path + ".tmp", "wb") as f:
                f.write(_dumps_bytes_line({"_meta": True, "sha256": law["sha256"], "version": VERSION, "ast": sig,
                                           **({"volatile": True} if volatile else {})}))
                f.writelines(_dumps_bytes_line(r) for r in res)
            os.replace(path + ".tmp", path)
        q0 = QTY_DROPPED  # 모듈 카운터 delta: 이 법령의 law_records(→quantities_ex)가 버린 구간 수
        lr = Counter()
        recs = law_records(law, res, ctx, lr)
        st = _stats(law, res, ctx["level"])
        st["local_reserve"] = dict(lr)
        st["qty_drop"] = QTY_DROPPED - q0
        st["examples"] = dict(st["examples"])
        return law["id"], st, recs, cached, None, _knp.pop_new_templates()
    except Exception as e:  # 한 법령의 실패가 전체를 멈추지 않게. 실패도 결과다.
        return law["id"], None, ([], [], [], [], []), False, f"{type(e).__name__}: {e}", None

_REC_NAME_RX = re.compile(r"[0-9A-Za-z_.-]{1,120}")

def _rec_path(rec_dir, lid):
    """법령 하나의 레코드 캐시 파일. 법령ID 가 파일 이름으로 쓰기 어려우면 해시를 쓴다."""
    name = lid if _REC_NAME_RX.fullmatch(lid) and not lid.startswith(".") else "h" + hashlib.sha256(lid.encode()).hexdigest()
    return os.path.join(rec_dir, name + ".pkl")

def _worker_disk(job):
    """_worker 를 돌리고 (통계, 레코드)를 법령별 캐시 파일에 직접 쓴다. 주 프로세스에는 작은 값만 돌려준다 (#180).
    기준일에 따라 달라지는 법령(volatile)도 파일에 쓰지만, 색인에 넣지 않으므로 다음 실행이 캐시로 쓰지 않는다."""
    law, out, ctx, rec_path, ver_key = job[:5]
    sig = job[5] if len(job) > 5 else None
    pre = job[6] if len(job) > 6 else None  # ksem-front 가 미리 분석한 파일
    lid, st, recs, cached, err, new_knp = _worker((law, out, ctx, sig, pre))
    if err is None:
        tmp = f"{rec_path}.{os.getpid()}.tmp"
        with open(tmp, "wb") as f:
            pickle.dump((ver_key, law["sha256"], _ctx_sig(ctx), st, recs), f, protocol=pickle.HIGHEST_PROTOCOL)
        os.replace(tmp, rec_path)
    return lid, cached, err, new_knp

def _load_rec(rec_path, ver_key):
    with open(rec_path, "rb") as f:
        v, _sha, _csig, st, recs = pickle.load(f)
    if v != ver_key:
        raise RuntimeError(f"레코드 캐시 판이 다릅니다: {rec_path}")
    return st, recs

def shard_of(key):
    return int(hashlib.md5(key.encode()).hexdigest()[:8], 16) % NSHARD

def law_ctx(l, chains=None, ord_deleg=None):
    if l.get("doc"):
        return {"fam": l.get("fam") or l["id"], "level": l["level"], "skip_arts": set(), "chain": None,
                "doc": l["doc"], "case_atom": l.get("case_atom"), "fams": l.get("fams")}
    skip = {a["code"] for a in l["articles"] if _SKIP_TITLE_RX.search(a.get("title", "") or "")}
    lv = level_of(l["kind"], l["name"])
    c = {"fam": family_key(l["name"]) + ("@" + l["org"] if l.get("org") else ""), "level": lv, "skip_arts": skip,
         "chain": (chains or {}).get(l["id"]), "expired": l.get("expired") or ()}
    if lv >= 5 and ord_deleg:
        c["ord_deleg"] = ord_deleg
        c["ord_deleg_sig"] = ord_deleg_sig(ord_deleg)
    return c

def propagate_junyong(laws, junyong, out, chains=None):
    """준용 + '이 경우 "A"는 "B"로 본다': 피준용 조(항)의 규범을 호출 지점의 법령·조로 옮기며 A 를 B 로 바꿔 검사 샤드에 더한다.
    치환쌍이 있는 준용만 옮긴다. 조 단위 준용 순환(강연결 요소)에 든 간선은 건너뛴다. 한 단계만 옮긴다(옮긴 규범을 다시 옮기지 않는다)."""
    byid = {l["id"]: l for l in laws if not l.get("context")}
    g = defaultdict(set)
    for j in junyong:
        if j.get("dst"):
            g[(j["src"], j["src_art"])].add((j["dst"], j["dst_art"]))
    comp = {}
    for i, c in enumerate(analysis.sccs(g)):
        for x in c:
            comp[x] = i if len(c) > 1 or x in g.get(x, ()) else None
    edges = {}
    for j in junyong:
        if j.get("subs") and j.get("dst") and j["src"] in byid and j["dst"] in byid:
            a, b = (j["src"], j["src_art"]), (j["dst"], j["dst_art"])
            if comp.get(a) is not None and comp.get(a) == comp.get(b):
                continue
            edges[(j["src"], j["src_art"], j["src_para"], j["dst"], j["dst_art"], j["dst_para"])] = j
    files, n_moved, serial = {}, 0, 10_000_000
    dst_cache = {}
    audit = []  # 실제로 발화된 치환의 감사 추적: 복합명사 손상 등을 사후 검증한다
    def sub(x, subs, tag=None):
        if isinstance(x, list):
            return [sub(i, subs, tag) for i in x]
        if isinstance(x, str):
            pairs = sorted({a: b for a, b in subs if a}.items(), key=lambda kv: -len(kv[0]))
            if not pairs:
                return x
            mp = dict(pairs)
            pats = [re.escape(a) + (r"(?![서원관소청실표권금비율])" if re.search(r"[가-힣]$", a) else "") for a, _ in pairs]
            rx = re.compile("|".join(pats))
            def rep(m):
                if tag is not None:
                    audit.append({"field": tag, "before": x, "match": m.group(0), "replaced": mp[m.group(0)]})
                return mp[m.group(0)]
            return rx.sub(rep, x)
        return x
    for key, j in sorted(edges.items()):
        dst_id = j["dst"]
        if dst_id not in dst_cache:
            path = os.path.join(out, "sem", f"{dst_id}.jsonl")
            if not os.path.exists(path):
                dst_cache[dst_id] = None
            else:
                with open(path, "rb") as f:
                    f.readline()  # skip _meta
                    dst_cache[dst_id] = [_loads(line) for line in f]
        res = dst_cache[dst_id]
        if res is None:
            continue
        subres = []
        a0 = len(audit)
        for r in res:
            if r.get("ok") and r["art"] == j["dst_art"] and r["unit"] in ("article", "para") and (not j["dst_para"] or r["para"] == j["dst_para"]):
                irs = [{**ir, **{k: sub(ir.get(k), j["subs"], k) for k in ("subj", "obj", "verb", "conds", "args", "excs") if k in ir}} for ir in r.get("ir", [])]
                xp = expiry_of(byid[dst_id].get("expired"), r["art"], r["para"], 0)  # 효력 기한이 지난 조항을 준용한 규범
                subres.append({**r, **({"expired": xp} if xp else {}), "art": j["src_art"], "para": j["src_para"], "ir": irs, "text": sub(r.get("text", ""), j["subs"], "text")})
        for e in audit[a0:]:
            e.update({"src": j["src"], "src_art": j["src_art"], "src_para": j["src_para"],
                      "dst": j["dst"], "dst_art": j["dst_art"], "dst_para": j["dst_para"]})
        if not subres:
            continue
        src = byid[j["src"]]
        norms = law_records(src, subres, law_ctx(src, chains))[0]
        for n in norms:
            serial += 1
            n["idx"] = serial
            n["junyong_from"] = {"law": j["dst"], "art": j["dst_art"], "para": j["dst_para"], "subs": j["subs"]}
            sk = ("norm", shard_of(f"{n['fam']}|{n['subj']}|{n['act']}"))
            if sk not in files:
                files[sk] = open(os.path.join(out, "shards", f"norm-{sk[1]:02d}.jsonl"), "ab")
            files[sk].write(_dumps_bytes_line(n))
            n_moved += 1
    for f in files.values():
        f.close()
    if audit:
        with open(os.path.join(out, "junyong_audit.jsonl"), "w", encoding="utf-8", newline="\n") as f:
            for e in audit:
                f.write(_dumps_line(e))
    return n_moved

def _ctx_sig(ctx):
    return (ctx["fam"], ctx["level"], tuple(sorted(ctx.get("skip_arts", ()))), tuple(ctx.get("chain") or ()),
            tuple(ctx.get("expired") or ())) + (
        (ctx["doc"], ctx["case_atom"], tuple(ctx["fams"] or ())) if ctx.get("doc") else ()) + (
        (ctx["ord_deleg_sig"],) if ctx.get("ord_deleg_sig") else ())

_IMPORT_KEY = {"norm": ("fam", "subj", "act"), "qty": ("fam", "subj", "act", "kind"), "def": ("fam", "term", "scope_key")}

def import_norms(dirs, out):
    """법령 빌드(dirs)의 검사 레코드 가운데 이 빌드의 레코드와 비교 열쇠가 같은 것만 샤드에 더한다 (#258).
    샤드 번호는 열쇠의 해시라 두 빌드에서 같다. 더한 레코드에는 ext 를 달고, 둘 다 ext 인 쌍은 법령 빌드가 이미 봤으므로 내지 않는다."""
    n = Counter()
    for kind, ks in _IMPORT_KEY.items():
        for p in sorted(glob.glob(os.path.join(out, "shards", f"{kind}-*.jsonl"))):
            with open(p, "rb") as f:
                have = {tuple(r.get(k, "") for k in ks) for r in map(_loads, f)}
            with open(p, "ab") as fo:
                for d in dirs:
                    src = os.path.join(d, "shards", os.path.basename(p))
                    if not os.path.exists(src):
                        continue
                    with open(src, "rb") as f:
                        for r in map(_loads, f):
                            if tuple(r.get(k, "") for k in ks) in have:
                                fo.write(_dumps_bytes_line({**r, "ext": True}))
                                n[kind] += 1
    return n

def _sem_only(job):
    """_worker 의 sem 부분만: sem 캐시를 쓰거나 만든다. 기준일에 따라 달라지는(volatile) 법령도 sem/<id>.jsonl 에 쓰되
    _meta.volatile=True 로 표시해 다음 실행이 캐시로 쓰지 않게 한다(#299). (lid, 캐시 재사용 여부, 오류)"""
    law, out, pre, _vol_path, *rest = job
    sig = rest[0] if rest else None
    path = os.path.join(out, "sem", f"{law['id']}.jsonl")
    volatile = any(x.get("future") for x in law["articles"])
    if sig is None:
        sig = law_input_sig(law)
    try:
        if not volatile and _sem_cached(law, path, sig):
            return law["id"], True, None
        if pre:
            with open(pre, "rb") as f:
                res = [_loads(l) for l in f]
        else:
            res = sem_law(law)
        with open(path + ".tmp", "wb") as f:
            f.write(_dumps_bytes_line({"_meta": True, "sha256": law["sha256"], "version": VERSION, "ast": sig,
                                       **({"volatile": True} if volatile else {})}))
            f.writelines(_dumps_bytes_line(r) for r in res)
        os.replace(path + ".tmp", path)
        return law["id"], False, None
    except Exception as e:
        return law["id"], False, f"{type(e).__name__}: {e}"

KIWI_LIB_VERSION = "0.25.0"  # kiwipiepy 0.25.1 이 묶은 Kiwi(C++) 판. libkiwi 는 이 판이어야 결과가 같다
_RUST_KNP = None

def rust_knp():
    """klaw-rec·klaw-sem 이 명사구 층을 kiwipiepy 대신 libkiwi(rust/klaw-knp)로 그 자리에서 분석할 인자와, 못 쓰면 그 이유.
    (인자 목록, None) 또는 (None, 이유). libkiwi 는 KLAW_KIWI_LIB 또는 시스템 탐색(libkiwi.so), 모델은 KLAW_KIWI_MODEL 또는
    kiwipiepy_model 의 경로(모델 파일만 쓰고 kiwipiepy 는 적재하지 않는다). KLAW_KIWI=0 이면 끈다(kiwipiepy 로 표를 만든다)."""
    global _RUST_KNP
    if _RUST_KNP is None:
        _RUST_KNP = _probe_rust_knp()
    return _RUST_KNP

def _probe_rust_knp():
    import ctypes, ctypes.util
    if os.environ.get("KLAW_KIWI", "").strip() == "0":
        return None, "KLAW_KIWI=0"
    lib = os.environ.get("KLAW_KIWI_LIB", "").strip() or ctypes.util.find_library("kiwi")
    if not lib:
        return None, "libkiwi 를 찾지 못함 (KLAW_KIWI_LIB 로 경로를 줄 수 있음)"
    try:
        h = ctypes.CDLL(lib)
        h.kiwi_version.restype = ctypes.c_char_p
        v = h.kiwi_version().decode()
    except (OSError, AttributeError) as e:
        return None, f"libkiwi 를 불러오지 못함: {e}"
    if v != KIWI_LIB_VERSION:
        return None, f"libkiwi {v} (필요한 판 {KIWI_LIB_VERSION})"
    model = os.environ.get("KLAW_KIWI_MODEL", "").strip()
    if not model:
        try:
            import kiwipiepy_model
            model = kiwipiepy_model.get_model_path()
        except Exception:
            return None, "Kiwi 모델 폴더를 찾지 못함 (KLAW_KIWI_MODEL)"
    if not os.path.isfile(os.path.join(model, "sj.morph")):
        return None, f"Kiwi 모델 폴더가 아님 ({model})"
    return ["--kiwi-model", model, "--kiwi-lib", lib], None

def knp_note(live, why):
    """명사구 층을 무엇이 맡는지 한 줄로 알린다(조용히 바꾸지 않는다)."""
    if live:
        print(f"[5 sem] Rust 명사구 층(klaw-knp, libkiwi {KIWI_LIB_VERSION})으로 분석 (kiwipiepy 를 띄우지 않음)")
    else:
        print(f"[5 sem] Rust 명사구 층을 쓸 수 없어 kiwipiepy 로 표를 만듭니다 ({why})")

def _knp_templates(path, keep_new):
    """klaw-rec·klaw-sem --knp-templates 의 줄({"text","key","res"})에서 디스크 캐시에 없는 템플릿을 keep_new 에 더한다
    (파이썬 작업자가 _knp.pop_new_templates 로 넘기는 것과 같은 것)."""
    with open(path, encoding="utf-8") as fh:
        for ln in fh:
            r = json.loads(ln)
            k = tuple(r["key"])
            if k not in _knp._TEMPLATE_CACHE and k not in keep_new:
                keep_new[k] = r["res"]

def _knp_rows(texts):
    """명사구 층 표(klaw-rec --knp) 줄과 새 템플릿. law_records 가 쓰는 것만: ok, truncated, heads, keys."""
    rows = []
    for t in texts:
        na = _knp.analyze(t)
        rows.append({"text": t, "ok": na["ok"], "truncated": na["truncated"], "heads": na["heads"],
                     "keys": sorted({_knp.np_key(x) for x in na["readings"]}) if na["ok"] else []})
    return rows, _knp.pop_new_templates()

def knp_table(texts, path, jobs=None):
    """명사구 층 표(klaw-rec·klaw-sem 의 --knp)를 path 에 쓴다. texts 마다 knp.analyze 를 kiwipiepy 로 돌린다(새 템플릿은 버림).
    결과는 템플릿 캐시와 무관하므로 디스크 캐시를 먼저 읽어 빠르게 한다."""
    _knp.load_disk_cache(os.path.join(os.path.dirname(path), "_knp_cache.pkl"))
    chunks = [texts[i: i + 64] for i in range(0, len(texts), 64)]
    if len(chunks) > 1 and jobs != 1:
        _knp.kiwi()
        with Pool(min(jobs or (os.cpu_count() or 4), len(chunks))) as pool:
            outs = list(pool.imap(_knp_rows, chunks))
    else:
        outs = [_knp_rows(c) for c in chunks]
    with open(path, "w", encoding="utf-8") as fo:
        for rows, _ in outs:
            for r in rows:
                fo.write(json.dumps(r, ensure_ascii=False) + "\n")

def rec_ver_json():
    """법령별 레코드 캐시의 판(ver_key)을 klaw-rec·klaw-sem --rec-ver 에 넘길 JSON 으로"""
    return json.dumps([VERSION, REC_VERSION, _knp.available()], ensure_ascii=False)

def _rec_index_load(rec_index_path, rec_ver_key):
    try:
        with open(rec_index_path, "rb") as rf:
            rv, rdata = pickle.load(rf)
        if rv == rec_ver_key and isinstance(rdata, dict):
            return rdata
    except Exception:
        pass
    return {}

def knp_cache_add(out, tpl_path):
    """klaw-rec·klaw-sem --knp-templates 의 줄을 _knp_cache.pkl 에 더한다(run_sem 끝의 save_disk_cache 와 같음)."""
    if not _knp.available():
        return
    knp_cache_path = os.path.join(out, "sem", "_knp_cache.pkl")
    _knp.load_disk_cache(knp_cache_path)
    new_knp_all = {}
    if os.path.exists(tpl_path):
        _knp_templates(tpl_path, new_knp_all)
    if new_knp_all:
        _knp.save_disk_cache(knp_cache_path, new_knp_all)

def sem_caches_rust(laws, out, chains_path, sem_bin, rec_bin, base_args, all_texts, tmp, jobs=None, todo_path=None, ord_deleg_paths=None):
    """klaw-sem 모드(#180)에서 명사구 층을 kiwipiepy 로 돌릴 때(libkiwi 를 못 씀): 파이썬 run_sem 이 남기는 _knp_cache.pkl 을
    같은 내용으로 쓰고, klaw-sem 최종 실행에 넘길 명사구 표 파일 경로를 돌려준다. laws 는 문맥 전용이 아닌 법령, sem 캐시는 이미 채워져 있다.
    - todo_path: klaw-sem 첫 실행(--rec-todo-out)이 남긴, 다시 분석할 법령(레코드 캐시가 맞지 않는 것과 volatile) 목록.
    - 그 법령에서 law_records 가 부르는 주어 글 S1 을 모은다: volatile 이 아닌 법령은 klaw-rec --knp-collect,
      volatile(sem 캐시 없음) 법령은 준용 없이 klaw-sem --knp-collect(sem 폴더는 같은 곳).
    - S1 은 kiwipiepy 로 분석해 새 템플릿을 남기고(파이썬 작업자와 같음), 나머지 글(레코드 캐시 법령, 준용 치환 뒤)은 표에만 넣는다.
    법령별 레코드 캐시(sem/_rec)는 klaw-sem 최종 실행(--rec-ver --rec-todo)이 쓴다."""
    import subprocess
    def run(cmd):
        r = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        if r.returncode != 0:
            raise RuntimeError(f"{os.path.basename(cmd[0])} 실패 (rc {r.returncode}): {r.stderr[-3000:]}")
    def dump(path, rows):
        with open(path, "w", encoding="utf-8") as fo:
            for l in rows:
                fo.write(json.dumps(l, ensure_ascii=False) + "\n")
        return path
    np_avail = _knp.available()
    if not np_avail:
        return None
    os.makedirs(tmp, exist_ok=True)
    sem_dir = os.path.join(out, "sem")
    knp_cache_path = os.path.join(sem_dir, "_knp_cache.pkl")
    _knp.load_disk_cache(knp_cache_path)
    with open(todo_path, encoding="utf-8") as fh:
        todo_ids = set(json.load(fh))
    todo, vol = [], []
    for l in laws:
        if l["id"] not in todo_ids:
            continue
        (vol if any(x.get("future") for x in l["articles"]) else todo).append(l)
    od_arg = ["--ord-deleg", ",".join(ord_deleg_paths)] if ord_deleg_paths else []
    rec_base = [rec_bin, "records", "--sem-dir", sem_dir, "--chains", chains_path, "--sem-version", VERSION,
                "--jobs", str(jobs or os.cpu_count() or 1)] + od_arg
    s1 = set()
    if todo:
        cp = os.path.join(tmp, "s1.jsonl")
        run(rec_base + ["--laws", dump(os.path.join(tmp, "todo.jsonl"), todo), "--knp-collect", cp, "--out", os.devnull])
        with open(cp, encoding="utf-8") as fh:
            s1.update(json.loads(x) for x in fh)
    if vol:
        vd = os.path.join(tmp, "vol")
        os.makedirs(vd, exist_ok=True)
        if not os.path.exists(os.path.join(vd, "sem")):
            src_sem, dst_sem = os.path.abspath(sem_dir), os.path.join(vd, "sem")
            try:
                os.symlink(src_sem, dst_sem)
            except OSError:
                import shutil
                shutil.copytree(src_sem, dst_sem)
        cp = os.path.join(tmp, "s1v.jsonl")
        run([sem_bin, "run", "--laws", dump(os.path.join(tmp, "vol.jsonl"), vol), "--out", vd, "--chains", chains_path,
             "--knp-collect", cp] + base_args)
        with open(cp, encoding="utf-8") as fh:
            s1.update(json.loads(x) for x in fh)
    kp = os.path.join(tmp, "knp.jsonl")
    new_knp_all = {}
    rest = sorted(set(all_texts) - s1)
    rows_all = []
    for texts, keep in ((sorted(s1), True), (rest, False)):
        chunks = [texts[i: i + 64] for i in range(0, len(texts), 64)]
        if not chunks:
            continue
        if len(chunks) > 1 and jobs != 1:
            _knp.kiwi()
            with Pool(min(jobs or (os.cpu_count() or 4), len(chunks))) as pool:
                outs = list(pool.imap(_knp_rows, chunks))
        else:
            n0 = set(_knp._TEMPLATE_CACHE)
            outs = [_knp_rows(c) for c in chunks]
            if not keep:  # 이 프로세스 캐시에 새로 든 템플릿은 저장 대상이 아니다
                for k in set(_knp._TEMPLATE_CACHE) - n0:
                    del _knp._TEMPLATE_CACHE[k]
        for rows, nt in outs:
            rows_all += rows
            if keep and nt:
                new_knp_all.update(nt)
    dump(kp, rows_all)
    if new_knp_all:
        _knp.save_disk_cache(knp_cache_path, new_knp_all)
    return kp

_COUNTER_STATS = ("unit", "level", "mod", "rule", "fail", "tail", "at", "tags", "expired")

def _st_from_rec(st):
    """klaw-rec 의 st(Counter 는 [[열쇠, 수], …], 튜플 열쇠는 배열)를 _worker 가 돌려주는 꼴로."""
    for k in _COUNTER_STATS:
        st[k] = Counter({tuple(x) if isinstance(x, list) else x: n for x, n in st[k]})
    return st

def _recs_from_rec(recs):
    """klaw-rec 의 recs(배열 다섯)를 law_records 의 꼴로: 바깥은 튜플, 규범(norms)의 conds 의 (원자, 부정) 는 튜플
    (수치 레코드의 conds 는 파이썬에서도 목록이다)."""
    for r in recs[0]:
        if "conds" in r:
            r["conds"] = [tuple(c) for c in r["conds"]]
    return tuple(recs)

def _run_sem_rec(laws, out, jobs, chains, rec_bin, front, tmp, ord_deleg=None, ord_deleg_paths=None):
    """run_sem 을 klaw-rec 로(#180): 문장 분석(sem_law 또는 ksem-front)만 파이썬 작업자가 하고, 레코드 추출·통계·샤드 쓰기는
    klaw-rec 이 한다. 명사구 층(kiwipiepy)은 파이썬이 돌린다: klaw-rec --knp-collect 로 law_records 가 부를 주어 글을 먼저
    모으고, 그 글만 분석해 표로 넘긴다(파이썬이 부르는 글과 같으므로 _knp_cache.pkl 도 같다).
    파이썬과 같게 맞춘 것: 캐시 재사용 수, 법령별 레코드 캐시(sem/_rec/<법령>.pkl 과 색인, klaw-rec --rec-dir 이 씀) 내용,
    샤드 바이트, 통계, typing 차례."""
    import subprocess
    sem_dir = os.path.join(out, "sem")
    os.makedirs(sem_dir, exist_ok=True)
    sd = os.path.join(out, "shards")
    os.makedirs(sd, exist_ok=True)
    for f in glob.glob(os.path.join(sd, "*.jsonl")):
        os.remove(f)
    os.makedirs(tmp, exist_ok=True)
    knp_cache_path = os.path.join(sem_dir, "_knp_cache.pkl")
    old_rec_cache = os.path.join(sem_dir, "_rec_cache.pkl")  # 옛 단일 파일은 지운다(run_sem 과 같음)
    if os.path.exists(old_rec_cache):
        os.remove(old_rec_cache)
    rec_dir = os.path.join(sem_dir, "_rec")
    os.makedirs(rec_dir, exist_ok=True)
    rec_index_path = os.path.join(sem_dir, "_rec_index.pkl")
    np_avail = _knp.available()
    if np_avail:
        _knp.load_disk_cache(knp_cache_path)
    rec_ver_key = (VERSION, REC_VERSION, np_avail)
    rec_index = _rec_index_load(rec_index_path, rec_ver_key)
    cached_flag, todo, errors = {}, [], {}
    for l in laws:
        ctx = law_ctx(l, chains, ord_deleg)
        lid = l["id"]
        volatile = any(x.get("future") for x in l["articles"])
        sig = law_input_sig(l)
        if not volatile and rec_index.get(lid) == (l["sha256"], _ctx_sig(ctx), sig) and os.path.exists(_rec_path(rec_dir, lid)) \
                and os.path.exists(os.path.join(sem_dir, f"{lid}.jsonl")):
            cached_flag[lid] = True
            continue
        todo.append((l, ctx, volatile, sig))
    # 1. 문장 분석: 캐시가 없는 법령만 (ksem-front 또는 파이썬 sem_law)
    vol_dir = os.path.join(tmp, "vol")
    os.makedirs(vol_dir, exist_ok=True)
    pre = {}
    if front and todo:
        need = [l for l, _, volatile, sig in todo if volatile or not _sem_cached(l, os.path.join(sem_dir, f"{l['id']}.jsonl"), sig)]
        if need:
            _front_run(front, need, os.path.join(tmp, "front"), jobs)
            pre = {l["id"]: os.path.join(tmp, "front", f"{l['id']}.jsonl") for l in need}
        print(f"[5 sem] Rust 문장 앞단(ksem-front)으로 법령 {len(need)}개 분석")
    sjobs = [(l, out, pre.get(l["id"]), os.path.join(vol_dir, f"{l['id']}.jsonl"), sig) for l, _, _, sig in todo]
    if len(sjobs) > 1 and jobs != 1:
        with Pool(min(jobs or (os.cpu_count() or 4), len(sjobs))) as pool:
            sres = list(pool.imap(_sem_only, sjobs, chunksize=1))
    else:
        sres = [_sem_only(j) for j in sjobs]
    for lid, cached, err in sres:
        if err:
            errors[lid] = err
        else:
            cached_flag[lid] = cached
    # 2. klaw-rec 입력: 법령(오류 난 것 빼고), sem 디렉터리(volatile 은 임시 파일로 잇는다), 위임 사슬
    live = [l for l in laws if l["id"] not in errors]
    rd = os.path.join(tmp, "sem")
    os.makedirs(rd, exist_ok=True)
    laws_p = os.path.join(tmp, "laws.jsonl")
    with open(laws_p, "w", encoding="utf-8") as fo:
        for l in live:
            fo.write(json.dumps(l, ensure_ascii=False) + "\n")
            v = os.path.join(vol_dir, f"{l['id']}.jsonl")
            src_f = v if os.path.exists(v) else os.path.abspath(os.path.join(sem_dir, f"{l['id']}.jsonl"))
            dst_f = os.path.join(rd, f"{l['id']}.jsonl")
            try:
                os.symlink(src_f, dst_f)
            except OSError:
                import shutil
                shutil.copy2(src_f, dst_f)
    chains_p = os.path.join(tmp, "chains.json")
    with open(chains_p, "w", encoding="utf-8") as fo:
        json.dump(chains or {}, fo, ensure_ascii=False)
    nj = str(jobs or os.cpu_count() or 1)
    od_arg = ["--ord-deleg", ",".join(ord_deleg_paths)] if ord_deleg_paths else []
    base = [rec_bin, "records", "--sem-dir", rd, "--chains", chains_p, "--sem-version", VERSION, "--jobs", nj] + od_arg
    def run(cmd):
        r = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        if r.returncode != 0:
            raise RuntimeError(f"klaw-rec 실패 (rc {r.returncode}): {r.stderr[-3000:]}")
    knp_args, new_knp_all = [], {}
    kiwi_args, why = rust_knp() if np_avail else (None, None)
    if np_avail:
        knp_note(kiwi_args, why)
    if kiwi_args:
        # 3. 명사구 층을 klaw-rec 이 libkiwi(klaw-knp)로 그 자리에서 분석한다. 다시 분석할 법령(todo)에서 부른 글의 템플릿만
        #    _knp_cache.pkl 에 더한다(파이썬도 레코드 캐시를 쓰는 법령에서는 analyze 를 부르지 않는다)
        keep_p = os.path.join(tmp, "knp_keep.json")
        with open(keep_p, "w", encoding="utf-8") as fo:
            json.dump(sorted({str(l["id"]) for l, _, _, _ in todo}), fo, ensure_ascii=False)
        tpl_p = os.path.join(tmp, "knp_tpl.jsonl")
        knp_args = kiwi_args + ["--knp-templates", tpl_p, "--knp-keep", keep_p]
    elif np_avail:
        # 3. 명사구 층: 다시 분석할 법령(파이썬도 law_records 를 부르는 것)의 주어 글은 새 템플릿을 남기고,
        #    레코드 캐시를 쓰는 법령의 주어 글은 표에만 넣는다(파이썬은 그 법령에서 analyze 를 부르지 않는다)
        todo_ids = {l["id"] for l, _, _, _ in todo}
        rows_all = []
        for part, keep in (([l for l in live if l["id"] in todo_ids], True), ([l for l in live if l["id"] not in todo_ids], False)):
            if not part:
                continue
            if len(part) == len(live):
                lp = laws_p
            else:
                lp = os.path.join(tmp, "laws.part.jsonl")
                with open(lp, "w", encoding="utf-8") as fo:
                    for l in part:
                        fo.write(json.dumps(l, ensure_ascii=False) + "\n")
            cp = os.path.join(tmp, "knp.collect.jsonl")
            run(base + ["--laws", lp, "--knp-collect", cp, "--out", os.devnull])
            with open(cp, encoding="utf-8") as fh:
                texts = [json.loads(x) for x in fh]
            chunks = [texts[i: i + 64] for i in range(0, len(texts), 64)]
            if len(chunks) > 1 and jobs != 1:
                _knp.kiwi()  # fork 전에 Kiwi 모델을 한 번 적재
                with Pool(min(jobs or (os.cpu_count() or 4), len(chunks))) as pool:
                    outs = list(pool.imap(_knp_rows, chunks))
            else:
                outs = [_knp_rows(c) for c in chunks]
                if not keep:  # 이 프로세스의 캐시에 남은 템플릿은 저장하지 않는다
                    for k in list(_knp._NEW_TEMPLATES):
                        _knp._TEMPLATE_CACHE.pop(k, None)
            for rows, nt in outs:
                rows_all += rows
                if keep and nt:
                    new_knp_all.update(nt)
            if keep and not (len(chunks) > 1 and jobs != 1):
                nt = _knp.pop_new_templates()
                if nt:
                    new_knp_all.update(nt)
            _knp.pop_new_templates()
        kp = os.path.join(tmp, "knp.jsonl")
        with open(kp, "w", encoding="utf-8") as fo:
            for r in rows_all:
                fo.write(json.dumps(r, ensure_ascii=False) + "\n")
        knp_args = ["--knp", kp]
    recs_p = os.path.join(tmp, "recs.jsonl")
    ids_p = os.path.join(tmp, "rec_ids.json")
    with open(ids_p, "w", encoding="utf-8") as fo:
        json.dump(sorted({str(l["id"]) for l, _, _, _ in todo}), fo, ensure_ascii=False)
    rec_args = ["--rec-dir", rec_dir, "--rec-ver", rec_ver_json(), "--rec-ids", ids_p]
    run(base + ["--laws", laws_p, "--shards", sd, "--out", recs_p] + knp_args + rec_args)
    if kiwi_args:
        _knp_templates(tpl_p, new_knp_all)
    print(f"[5 sem] Rust 레코드 추출(klaw-rec)로 법령 {len(live)}개")
    # 4. 통계 합치기와 레코드 캐시 (absorb 와 같은 차례)
    total = new_stats()
    cached_n, typing_all = 0, []
    new_index = dict(rec_index)
    rec_dirty = False
    todo_meta = {l["id"]: (l["sha256"], _ctx_sig(ctx), volatile, sig) for l, ctx, volatile, sig in todo}
    with open(recs_p, encoding="utf-8") as fh:
        for ln in fh:
            row = json.loads(ln)
            lid = row["id"]
            if row["err"] is not None:
                errors[lid] = row["err"]
                continue
            st, recs = _st_from_rec(row["st"]), _recs_from_rec(row["recs"])
            cached_n += cached_flag.get(lid, False)
            for k in _COUNTER_STATS:
                total[k].update(st[k])
            total["ambiguous"] += st["ambiguous"]
            total["trunc"] += st["trunc"]
            total["unused_defs"] += st["unused_defs"]; total["use_before_def"] += st["use_before_def"]
            total["qty_drop"] += st.get("qty_drop", 0)
            total["local_reserve"].update(st.get("local_reserve", {}))
            for k, v in st["examples"].items():
                if len(total["examples"][k]) < 40:
                    total["examples"][k] += v
            for nm, rows in (("norm", recs[0]), ("qty", recs[1]), ("def", recs[2]), ("deadline", recs[4])):
                nx = sum("expired" in x for x in rows)
                if nx:
                    total["expired"][nm] += nx
            typing_all += recs[3]
            if lid in todo_meta:
                if not todo_meta[lid][2]:
                    new_index[lid] = (todo_meta[lid][0], todo_meta[lid][1], todo_meta[lid][3])
                    rec_dirty = True
                elif lid in new_index:
                    new_index.pop(lid, None)
                    rec_dirty = True
    if new_knp_all:
        _knp.save_disk_cache(knp_cache_path, new_knp_all)
    if rec_dirty:
        try:
            tmp_rc = f"{rec_index_path}.{os.getpid()}.tmp"
            with open(tmp_rc, "wb") as rf:
                pickle.dump((rec_ver_key, new_index), rf, protocol=pickle.HIGHEST_PROTOCOL)
            os.replace(tmp_rc, rec_index_path)
        except Exception:
            pass
    # errors 차례: 파이썬은 작업자가 끝난 차례로 넣는다(병렬이면 정해지지 않음). 여기서는 법령 차례.
    errors = {l["id"]: errors[l["id"]] for l in laws if l["id"] in errors}
    return total, errors, cached_n, typing_all

def run_sem(laws, out, jobs=None, chains=None, front=None, front_dir=None, rec=None, ord_deleg=None, ord_deleg_paths=None):
    """모든 법령을 병렬로 분석하고, 통계는 합치고, 레코드는 샤드 파일로 흘려 보낸다.
    front: ksem-front 실행 파일(#180). 주면 sem 캐시가 없는 법령의 문장 분석(sem_law)을 그것이 front_dir 에서 미리 한다.
    rec: klaw-rec 실행 파일(#180). 주면 레코드 추출·통계·샤드 쓰기를 그것이 한다(_run_sem_rec)."""
    if rec:
        return _run_sem_rec(laws, out, jobs, chains, rec, front, front_dir, ord_deleg=ord_deleg, ord_deleg_paths=ord_deleg_paths)
    sem_dir = os.path.join(out, "sem")
    os.makedirs(sem_dir, exist_ok=True)
    sd = os.path.join(out, "shards")
    os.makedirs(sd, exist_ok=True)
    for f in glob.glob(os.path.join(sd, "*.jsonl")):
        os.remove(f)
    knp_cache_path = os.path.join(sem_dir, "_knp_cache.pkl")
    # 레코드 캐시 (#180): 법령마다 sem/_rec/<법령>.pkl 하나, 주 프로세스는 색인(법령 → 원문 해시, 문맥 서명)만 쥔다.
    # 예전에는 모든 법령의 레코드를 담은 _rec_cache.pkl 하나를 통째로 읽고 다시 써서, 주 프로세스가 말뭉치 전체의
    # 레코드를 쥐었다(#178 측정: sem 단계에서 주 프로세스 +7.3GB). 옛 파일은 옮기지 않고 지운다. 무거운 문장 분석은
    # sem/<법령>.jsonl 캐시에 따로 있으므로 첫 실행은 레코드 추출만 다시 한다.
    old_rec_cache = os.path.join(sem_dir, "_rec_cache.pkl")
    if os.path.exists(old_rec_cache):
        os.remove(old_rec_cache)
    rec_dir = os.path.join(sem_dir, "_rec")
    os.makedirs(rec_dir, exist_ok=True)
    rec_index_path = os.path.join(sem_dir, "_rec_index.pkl")
    np_avail = _knp.available()
    if np_avail:
        _knp.load_disk_cache(knp_cache_path)
    rec_ver_key = (VERSION, REC_VERSION, np_avail)
    rec_index = {}
    try:
        with open(rec_index_path, "rb") as rf:
            rv, rdata = pickle.load(rf)
        if rv == rec_ver_key and isinstance(rdata, dict):
            rec_index = rdata
    except Exception:
        rec_index = {}

    files = {}
    def shard(kind, key):
        k = (kind, shard_of(key))
        if k not in files:
            files[k] = open(os.path.join(sd, f"{kind}-{k[1]:02d}.jsonl"), "wb")
        return files[k]

    total = new_stats()
    errors, cached_n, typing_all = {}, 0, []

    def absorb(st, recs, cached):
        nonlocal cached_n, typing_all
        norms, qtys, defs, typing, dls = recs
        cached_n += cached
        for k in ("unit", "level", "mod", "rule", "fail", "tail", "at", "tags"):
            total[k].update(st[k])
        total["ambiguous"] += st["ambiguous"]
        total["trunc"] += st["trunc"]
        total["unused_defs"] += st["unused_defs"]; total["use_before_def"] += st["use_before_def"]
        total["qty_drop"] += st.get("qty_drop", 0)  # 구버전 rec_cache 통계에는 이 키가 없다
        total["local_reserve"].update(st.get("local_reserve", {}))
        for k, v in st["examples"].items():
            if len(total["examples"][k]) < 40:
                total["examples"][k] += v
        # 효력 기한이 지난 조항(#214): 규범은 표지를 단 채 보내 어느 짝이 빠졌는지 남기고(check_norm_shard),
        # 수치·정의·기한은 대표값을 뽑아 견주므로 살아 있는 값을 가리지 않게 여기서 뺀다
        for nm, rows in (("norm", norms), ("qty", qtys), ("def", defs), ("deadline", dls)):
            nx = sum("expired" in x for x in rows)
            if nx:
                total["expired"][nm] += nx
        qtys, defs, dls = ([x for x in rows if "expired" not in x] for rows in (qtys, defs, dls))
        for n in norms:
            shard("norm", f"{n['fam']}|{n['subj']}|{n['act']}").write(_dumps_bytes_line(n))
        for q in qtys:
            shard("qty", f"{q['fam']}|{q['subj']}|{q['act']}|{q['kind']}").write(_dumps_bytes_line(q))
        for d in defs:
            shard("def", f"{d['fam']}|{d['term']}").write(_dumps_bytes_line(d))
        for d in dls:
            shard("dl", d["fam"]).write(_dumps_bytes_line(d))
        typing_all += typing

    todo = []
    done = {}  # 법령 → (레코드 파일, cached). 레코드 자체는 쥐지 않는다
    new_index = dict(rec_index)
    rec_dirty = False
    for l in laws:
        ctx = law_ctx(l, chains, ord_deleg)
        volatile = any(x.get("future") for x in l["articles"])
        lid = l["id"]
        rp = _rec_path(rec_dir, lid)
        sig = law_input_sig(l)
        if not volatile and rec_index.get(lid) == (l["sha256"], _ctx_sig(ctx), sig) and os.path.exists(rp) \
                and os.path.exists(os.path.join(sem_dir, f"{lid}.jsonl")):
            done[lid] = (rp, True)
            continue
        if volatile and lid in new_index:  # volatile 작업자가 레코드 파일을 덮어쓰므로 옛 색인을 남기면 다음 실행이 그 파일을 캐시로 쓴다(#299)
            del new_index[lid]
            rec_dirty = True
        todo.append((l, out, ctx, volatile, sig))

    pre = {}
    if front and todo:
        need = [l for l, _, _, _, sig in todo if not _sem_cached(l, os.path.join(sem_dir, f"{l['id']}.jsonl"), sig)]
        if need:
            _front_run(front, need, front_dir, jobs)
            pre = {l["id"]: os.path.join(front_dir, f"{l['id']}.jsonl") for l in need}
        print(f"[5 sem] Rust 문장 앞단(ksem-front)으로 법령 {len(need)}개 분석")
    new_knp_all = {}
    todo_arts = sum(len(l["articles"]) for l, *_ in todo)
    if todo and (len(todo) == 1 or jobs == 1 or (len(todo) <= 8 and todo_arts < 80)):
        for l, out_d, ctx, volatile, sig in todo:
            lid, cached, err, new_knp = _worker_disk((l, out_d, ctx, _rec_path(rec_dir, l["id"]), rec_ver_key, sig, pre.get(l["id"])))
            if new_knp:
                new_knp_all.update(new_knp)
            if err:
                errors[lid] = err
                continue
            done[lid] = (_rec_path(rec_dir, lid), cached)
            if not volatile:
                new_index[lid] = (l["sha256"], _ctx_sig(ctx), sig)
                rec_dirty = True
    elif todo:
        if np_avail:
            _knp.kiwi()  # fork 전에 Kiwi 모델을 단 한 번 적재해 모든 작업자가 CoW 로 공유
        n_workers = min(jobs or (os.cpu_count() or 4), len(todo))
        meta_by_id = {l["id"]: (l["sha256"], _ctx_sig(ctx), volatile, sig) for l, _, ctx, volatile, sig in todo}  # 작은 값만
        # LPT(Longest Processing Time first) 스케줄링: 조·항·호 텍스트가 큰 법령부터 먼저 배분해 꼬리 지연을 없앤다.
        # 결과 흡수는 아래에서 원래 laws 순서대로 수행하므로 출력은 작업 순서와 무관하게 100% 결정적이다.
        def _law_weight(t):
            arts = t[0]["articles"]
            return -(len(arts) + sum(len(a.get("paras", ())) * 2 + sum(len(p.get("items", ())) for p in a.get("paras", ())) for a in arts))
        todo_sorted = sorted(todo, key=_law_weight)
        jobs_iter = ((l, out_d, ctx, _rec_path(rec_dir, l["id"]), rec_ver_key, sig, pre.get(l["id"])) for l, out_d, ctx, _, sig in todo_sorted)
        chunk = 1 if len(todo_sorted) <= n_workers * 8 else max(1, min(4, len(todo_sorted) // (n_workers * 4) or 1))
        with Pool(n_workers) as pool:
            for lid, cached, err, new_knp in pool.imap_unordered(_worker_disk, jobs_iter, chunksize=chunk):
                if new_knp:
                    new_knp_all.update(new_knp)
                if err:
                    errors[lid] = err
                    continue
                done[lid] = (_rec_path(rec_dir, lid), cached)
                sha_l, csig_l, vol_l, sig_l = meta_by_id[lid]
                if not vol_l:
                    new_index[lid] = (sha_l, csig_l, sig_l)
                    rec_dirty = True

    # 흡수는 원래 laws 순서대로, 한 법령씩 파일에서 읽어 샤드로 흘려 쓴다. 주 프로세스는 법령 하나만 쥔다
    for l in laws:
        item = done.get(l["id"])
        if item is not None:
            st, recs = _load_rec(item[0], rec_ver_key)
            absorb(st, recs, item[1])
            del st, recs

    for f in files.values():
        f.close()
    if new_knp_all:
        _knp.save_disk_cache(knp_cache_path, new_knp_all)
    if rec_dirty:
        try:
            tmp_rc = f"{rec_index_path}.{os.getpid()}.tmp"
            with open(tmp_rc, "wb") as rf:
                pickle.dump((rec_ver_key, new_index), rf, protocol=pickle.HIGHEST_PROTOCOL)
            os.replace(tmp_rc, rec_index_path)
        except Exception:
            pass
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
            "readings_truncated": total["trunc"], "unused_definitions": total["unused_defs"],
            "use_before_definition": total["use_before_def"], "qty_intervals_dropped": total["qty_drop"],
            "local_reserve": dict(sorted(total["local_reserve"].items())),
            "expired_records": dict(sorted(total["expired"].items())),
            "np_layer": _knp.available(),
            "fail_reason": dict(total["fail"].most_common()),
            "next_grammar_work": {"unknown_predicate_tails": total["tail"].most_common(60),
                                  "grammar_stuck_words": total["at"].most_common(60),
                                  "grammar_stuck_tags": total["tags"].most_common(30)},
            "law_errors": errors, "examples": total["examples"]}

# ---------------------------------------------------------------- 7. 검사 (샤드 단위)
REF_ART = re.compile(r"제(\d+)조(?:의(\d+))?")
OTHER_LAW = re.compile(r"^(?:「|같은\s?법|같은\s?영|같은\s?규칙|법\s*제|영\s*제|규칙\s*제)")

def ref_points_to(refs_texts, art_code, dst_law_name="", same_law=True):
    """특칙 문구의 인용이 상대 조문을 가리키는가."""
    dst_norm = re.sub(r"\s+", "", dst_law_name or "")
    for t in refs_texts:
        t = t.strip()
        m_other = OTHER_LAW.match(t)
        if same_law:
            if m_other:
                continue
        else:
            if m_other:
                lm = re.match(r"^「([^」]+)」", t)
                if not lm or re.sub(r"\s+", "", lm.group(1)) != dst_norm:
                    continue
            elif not re.match(r"^(?:법|같은\s*법)\s*제", t):
                continue
        for m in REF_ART.finditer(t):
            if int(m.group(1)) * 1000 + (int(m.group(2)) if m.group(2) else 0) == art_code:
                return True
    return False

FIT_RX = re.compile(r"(?:이|같은)\s?(?:법|영|규칙|조례)(?:[^⟧]{0,30})?에\s?(?:적합|맞|위반되지\s?아니)")
SPECIALIS_WHY = "묵시적 특별규정 (요건이 더 구체적인 쪽이 우선, Lean Specialis.subsumes·resolves)"
FIT_WHY = "'이 법에 적합' 요건 (같은 법의 금지 조건과 양립 불가, Lean fit_resolves)"

def fit_atom(n):
    for c, ng in n["conds"]:
        if not ng and FIT_RX.search(c):
            return c
    return None

# 위임 범위 한정어: "대통령령으로 정하는 범위에서", "총리령으로 정하는 바에 따라" (#44)
# 의무·허용이 '하위 법령이 정한 범위 안'에서만 선다는 조건이다. 그 하위 법령의 금지 조건이 서는 상황과는
# 양립하지 않으므로 '이 법에 적합'과 같은 제약(fitClause)이고, Lean fit_resolves 로 해소한다.
# 위임받는 법령 종류는 '대통령령', '총리령', '…부령'만 받는다. 'OO부령'은 부처 이름까지 원자에 넣지 않고 '부령'으로 모은다.
# 명사는 '범위·바·기준'만: '요건·방법·절차'는 '정한 범위 안'이라는 해소 근거와 바로 맞지 않는다 (#45 리뷰)
DELEG_RX = re.compile(r"(?<![가-힣0-9])(대통령령|총리령|(?:[가-힣]{2,15})?부령)[ \t]*(?:으로|이)[ \t]*정하는[ \t]*(?:범위|바|기준)")
DELEG_WHY = "위임 범위 요건 (위임받은 하위 법령이 정한 범위·기준 안이라는 조건은 그 법령의 금지 조건과 양립 불가, Lean fit_resolves)"
DELEG_LEVEL = {"대통령령": 2, "총리령": 3, "부령": 3}  # 위임받는 법령의 위계 (LEVEL 과 같은 수)

def deleg_atoms(args, refs=()):
    out = []
    for a in args or ():
        for m in DELEG_RX.finditer(unref(a or "", refs)):  # 한 한정어에 위임 표현이 둘이면 둘 다 (#45 리뷰)
            k = "부령" if m.group(1).endswith("부령") else m.group(1)
            out.append("위임:" + k)
    return sorted(set(out))

def cited_parent_arts(refs_texts, law_name):
    """하위 법령 인용 문구가 가리키는 상위 법령 조 코드들: '법 제N조'(시행령·시행규칙에서 '법'은 모법) 또는 '「모법」 제N조'.
    ref_points_to 는 '법 제' 를 다른 법령 표지(OTHER_LAW)로 보고 이름 없이 받지 않으므로 따로 둔다."""
    name = re.sub(r"\s+", "", law_name or "")
    out = set()
    for t in refs_texts:
        t = t.strip()
        lm = re.match(r"^「([^」]+)」", t)
        if lm:
            if re.sub(r"\s+", "", lm.group(1)) != name:
                continue
        elif not re.match(r"^(?:같은\s*)?법\s*제", t):
            continue
        for m in REF_ART.finditer(t):
            out.add(int(m.group(1)) * 1000 + (int(m.group(2)) if m.group(2) else 0))
    return out

def deleg_cites(refs_texts, art_code, law_name):
    """하위 법령 조의 인용 문구가 상위 법령의 그 조를 가리키는가."""
    return art_code in cited_parent_arts(refs_texts, law_name)

def deleg_basis(y, art_code, law_name):
    """금지 쪽 규범 y 가 상위 법령 조 art_code 를 위임 근거로 삼는가 (#45 리뷰 2).
    y 의 항이 모법 조를 인용하면 그 인용만 본다. 항에 인용이 없으면, 그 조 전체가 모법의 한 조만 인용할 때만
    조 단위 인용을 근거로 받는다. 조의 다른 항이 우연히 그 조를 인용했다고 무관한 항의 금지를 해소하지 않기 위해서다."""
    pr = cited_parent_arts(y.get("para_refs", []), law_name)
    if pr:
        return art_code in pr
    return cited_parent_arts(y.get("art_refs", []), law_name) == {art_code}

def deleg_atom(n):
    d = n.get("deleg") or []
    return d[0] if d else None

def with_deleg(n):
    """위임 해소 증명용: 위임 범위 원자를 조건에 붙인 규범."""
    d = deleg_atom(n)
    # 조건 리터럴은 (원자, 부정 여부): False 는 '위임 범위 안이다'를 긍정으로 붙인다는 뜻
    return {**n, "conds": list(n["conds"]) + [(d, False)]} if d else n

def resolved(a, b):
    """기본 논리(default logic)로 해소되는가. 해소 근거를 돌려준다 (없으면 None)."""
    if a["law"] == b["law"] and a["art"] == b["art"] and a["para"] == b["para"] and {a["role"], b["role"]} == {"main", "proviso"}:
        return "같은 항의 단서(다만)"
    for x, y in ((a, b), (b, a)):
        if x["overrides"] and x["law"] == y["law"] and ref_points_to(x["refs"], y["art"]):
            return f"'{x['overrides'][0]}' (특칙이 상대 조문을 가리킴)"
        if x["overrides"] and x["law"] != y["law"] and x["level"] <= y["level"] and ref_points_to(x["refs"], y["art"], y["law_name"], same_law=False):
            return f"'{x['overrides'][0]}' (특칙이 상대 법령 조문을 가리킴)"
        if x["law"] == y["law"] and x["art"] == y["art"] and x["overrides"]:
            return "같은 조 안의 '불구하고'·'제외하고' 특칙"
    # '이 법에 적합하면 …하여야/할 수 있다' 와 같은 법의 금지: '적합'은 그 금지 조건과 양립하지 않는다 (Lean fit_resolves)
    for x, y in ((a, b), (b, a)):
        if x["mod"] in POS and y["mod"] not in POS and x["law"] == y["law"] and fit_atom(x) is not None:
            return FIT_WHY
    # 위임 범위: 상위 법령의 '대통령령으로 정하는 범위에서 할 수 있다'와 같은 가족 하위 법령의 금지
    for x, y in ((a, b), (b, a)):
        d = deleg_atom(x)
        if d is not None and x["mod"] in POS and y["mod"] not in POS and x["fam"] == y["fam"] and x["level"] < y["level"] \
                and DELEG_LEVEL.get(d.split(":", 1)[1]) == y["level"] \
                and deleg_basis(y, x["art"], x["law_name"]):
            # 위임받는 법령 종류와 상대 법령의 위계가 같고, 상대 조가 이 조를 근거로 인용할 때만 (#45 리뷰: 다른 근거 조의 금지는 남긴다)
            return DELEG_WHY
    # 묵시적 특별규정: 같은 위계에서 한쪽 요건이 다른 쪽 요건을 모두 포함하고 더 있으면, 더 구체적인 쪽이 예외로 우선한다
    # (lex specialis). 위계가 다르면 상위법 우선이 먼저이므로 여기서 해소하지 않는다.
    if a["level"] == b["level"]:
        ca, cb = {tuple(c) for c in a["conds"]}, {tuple(c) for c in b["conds"]}
        if ca < cb or cb < ca:
            return SPECIALIS_WHY
    return None

RESTRICT_WHY = "금지 쪽 한정어 가운데 의무·허용 쪽에 없는 것이 있다: 그 한정어를 만족하지 않는 방법으로 이행하면 둘 다 지킨다 (Lean Restrict.coexist, 한정어 원자를 해석하지 않을 때)"

EXPIRED_WHY = "부칙이 정한 효력 기한이 기준일 전에 지난 조항의 규범이다 (faults.jsonl provisionExpired, 날짜 비교는 Lean Periods.lean)"

RESTRICT_WIN_WHY = "의무·허용의 기간·금액 구간 안에 금지의 구간 밖인 값이 있다: 그 값으로 이행하면 둘 다 지킨다 (Lean Restrict.inW, 증인 값을 커널이 계산)"

def qual_template(q):
    """한정어에서 수치(값·단위·관계어)를 지운 틀: '30일이내에' → '#에'. 틀이 같아야 구간을 비교한다."""
    return QTY_RX.sub("#", q)

def qual_window(q):
    """한정어 하나의 구간 {kind: (lo, hi)} (정수만). 수치가 없거나 정수가 아니면 {}."""
    out = {}
    for kind, (lo, hi) in quantities(q).items():
        if lo.denominator != 1 or (hi is not None and hi.denominator != 1):
            return {}
        out[kind] = (int(lo), None if hi is None else int(hi))
    return out

def window_witness(wa, wb):
    """wa ⊆ wb 가 아니면 wa 안, wb 밖인 정수 하나. 포함되면 None."""
    (la, ha), (lb, hb) = wa, wb
    if la < lb:
        return la
    if hb is not None and (ha is None or ha > hb):
        t = max(la, hb + 1)
        return t if ha is None or t <= ha else None
    return None

def covers_detail(pos_qual, neg_qual):
    """금지의 한정어가 모두 의무·허용 쪽에서 따라 나오는가.
    문자열이 같으면 따라 나온다. 수치 한정어는 틀이 같은 의무 쪽 한정어의 구간이 금지 구간에 포함될 때 따라 나온다
    ('30일 이내' ⊆ '60일 이내'). 틀이 같은데 포함되지 않으면 증인 값과 함께 (False, 증인)을 돌려준다."""
    pos_set = set(pos_qual)
    pos_order = list(dict.fromkeys(pos_qual))
    witness = None
    covered = True
    for x in neg_qual:
        if x in pos_set:
            continue
        wx = qual_window(x)
        hit = False
        if wx:
            for y in pos_order:
                wy = qual_window(y)
                if wy and qual_template(y) == qual_template(x) and wy.keys() == wx.keys():
                    bad = [(k, window_witness(wy[k], wx[k])) for k in wx]
                    bad = [(k, t) for k, t in bad if t is not None]
                    if not bad:
                        hit = True
                    elif witness is None:
                        k, t = bad[0]
                        witness = {"kind": k, "t": t, "pos": y, "neg": x, "wa": list(wy[k]), "wb": list(wx[k])}
                    break
        if not hit:
            covered = False
    return covered, (witness if not covered else None)

def covers(pos_qual, neg_qual):
    """금지의 한정어가 모두 의무·허용 쪽에서 따라 나오는가 (Lean Restrict.covers, 수치는 구간 포함)."""
    return covers_detail(pos_qual, neg_qual)[0]

def sig(n):
    return (n["mod"], tuple(tuple(c) for c in n["conds"]), tuple(n["excs"]))

def compatible_sig(sa, sb):
    """두 서명의 조건·예외가 동시에 성립할 수 있는가 (원자 수준)."""
    pos = {c for c, ng in sa[1] + sb[1] if not ng}
    neg = {c for c, ng in sa[1] + sb[1] if ng} | set(sa[2]) | set(sb[2])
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

def doc_scope(a, b):
    """판례류가 낀 쌍의 자리. 위계 관계가 아니므로 '상위법'·'같은 위계' 로 부르지 않는다 (#258). 법령·조약·별표끼리면 None."""
    ca, cb = a.get("doc") in kdocs.CASE, b.get("doc") in kdocs.CASE
    if not (ca or cb):
        return None
    return "같은 문서" if a["law"] == b["law"] else "문서 사이" if ca and cb else "문서와 법령"

def check_norm_shard(path, stats):
    groups = defaultdict(list)
    with open(path, "rb") as f:
        for line in f:
            n = _loads(line)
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
                if all(x.get("ext") for x in A + B):
                    continue  # 법령 빌드가 이미 본 쌍 (#258)
                stats["sig_pairs"] += 1
                if not compatible_sig(sa, sb):
                    a = next((x for x in A if not x.get("ext")), A[0])
                    b = next((x for x in B if not x.get("ext")), B[0])
                    resolved_pairs.append({"a": brief(a), "b": brief(b), "why": "조건이 서로 배타", "pairs": len(A) * len(B)})
                    certs.append((a, b))
                    continue
                emitted, extra = 0, 0
                for a in A:
                    for b in B:
                        if a["law"] == b["law"] and a["idx"] == b["idx"]:
                            continue  # 같은 문장의 다른 해석끼리
                        if a.get("ext") and b.get("ext"):
                            continue
                        why = resolved(a, b)
                        if why:
                            rp = {"a": brief(a), "b": brief(b), "why": why}
                            if why in (FIT_WHY, DELEG_WHY):
                                rp["a_full"], rp["b_full"] = (a, b) if a["mod"] in POS else (b, a)
                                if why == DELEG_WHY:
                                    rp["a_full"] = with_deleg(rp["a_full"])
                                rp["act"] = a["act"]
                            elif why == "같은 항의 단서(다만)" or "특칙" in why:
                                # 원문 표지(다만, 불구하고)가 우선순위를 직접 정한다: 단서·특칙 쪽이 특별
                                spec = a if (a["role"] == "proviso" or (a["overrides"] and why != "같은 항의 단서(다만)")) else b
                                rp["g_full"], rp["s_full"] = (b, a) if spec is a else (a, b)
                                rp["act"] = a["act"]
                                rp["marker"] = True
                            elif why == SPECIALIS_WHY:
                                ca = {tuple(c) for c in a["conds"]}
                                cb = {tuple(c) for c in b["conds"]}
                                rp["g_full"], rp["s_full"] = (a, b) if ca < cb else (b, a)  # 일반, 특별
                                rp["act"] = a["act"]
                            resolved_pairs.append(rp)
                            continue
                        # 한정어(곳·때·방법) 비교: a 는 의무·허용, b 는 금지·권한없음 쪽이다.
                        cov, wit = covers_detail(a.get("qual", []), b.get("qual", []))
                        if not cov:
                            only_numeric = wit is not None and all(
                                x in a.get("qual", []) or x == wit["neg"] for x in b.get("qual", []))
                            resolved_pairs.append({"a": brief(a), "b": brief(b),
                                                   "why": RESTRICT_WIN_WHY if only_numeric else RESTRICT_WHY,
                                                   "qa": a.get("qual", []), "qb": b.get("qual", []),
                                                   **({"win": wit} if only_numeric else {})})
                            continue
                        if a.get("expired") or b.get("expired"):
                            # 여기까지 온 짝은 기한 표지가 없으면 충돌 후보다: 이 사유의 수가 곧 기한 표지로 빠진 짝 수다 (#214)
                            resolved_pairs.append({"a": brief(a), "b": brief(b), "why": EXPIRED_WHY,
                                                   "a_expires": a.get("expired"), "b_expires": b.get("expired")})
                            continue
                        if emitted >= PAIR_CAP:
                            extra += 1
                            continue
                        emitted += 1
                        uncond = not a["conds"] and not b["conds"] and not a["excs"] and not b["excs"] and not a.get("overrides") and not b.get("overrides")
                        # B(모든 상황에서 충돌)는 두 규범이 같은 행위를 말할 때만: 목적어 문구가 같고, 금지의 한정어가
                        # 의무·허용 쪽에 모두 있어야 한다(Restrict.unavoidable: 의무를 지키는 모든 이행이 금지에 걸림).
                        same_act = bool(a.get("obj_raw")) and a.get("obj_raw") == b.get("obj_raw")
                        anaph = any(re.match(r"^(?:이|그)\s?경우", x["text"]) and not x.get("anaph_res") for x in (a, b))
                        trunc = bool(a.get("truncated") or b.get("truncated"))
                        ambig = a["readings"] > 1 or b["readings"] > 1
                        strict_b = uncond and same_act and not ambig and not trunc and not anaph
                        conflicts.append({
                            "grade": "B" if strict_b else "C",
                            "kind": "의무-금지" if {"OBL", "PROH"} == {a["mod"], b["mod"]} else
                                    "허용-금지" if {"PERM", "PROH"} == {a["mod"], b["mod"]} else "권한 충돌",
                            "scope": doc_scope(a, b) or ("상위법 충돌" if a["level"] != b["level"] else "같은 위계"),
                            "subj": a["subj"], "act": a["act"], "a": brief(a), "b": brief(b), "a_full": a, "b_full": b,
                            "reading_dependent": ambig, "same_act": same_act,
                            "readings_truncated": trunc,
                            "anaphoric": anaph})
                stats["capped_pairs"] += extra
    return conflicts, resolved_pairs, certs

GRADE_ORDER = {"A": 0, "B": 1, "C": 2, "M": 3}

GROUP_SCHEMA = 2  # conflict_groups.jsonl 레코드 형식 판 (#55)

def group_conflicts(conflicts):
    """충돌 후보를 조문 쌍 단위로 묶는다 (#7). 같은 두 조(항·호·읽기 무관)와 같은 종류·범위면 한 그룹이다.
    각 후보에 "pair_group" 번호를 달고(conflicts.jsonl 에 실림), 그룹마다 대표 후보와 전개 건수를 돌려준다.
    번호는 돌려주는 순서(등급, 건수 내림차순, 처음 나온 순)와 같다: conflict_groups.jsonl 의 n번째 줄이 그룹 n.
    후보 자체는 줄이지 않는다: 보고를 읽기 쉽게 할 뿐 판정은 그대로다.
    resolved.jsonl 의 해소 쌍은 세지 않는다: 호출측(klawc.py)이 해소되지 않은 충돌 후보(conflicts)만 넘긴다는 전제다.
    para_pairs 의 항 번호 0 은 "항 정보 없음"(조 단위 참조)을 뜻하는 자리표시다.
    전제: 등급은 GRADE_ORDER 의 닫힌 집합(AGENTS.md 9: A/B/C/M)이고, 조 번호 art 는 정수 코드다(law_records 가 만든다. x·y 순서와 항 쌍 방향이 이 전제에 기댄다).
    부수효과: 등급 검사를 모두 통과한 뒤에만 conflicts 의 각 후보에 pair_group 을 써 넣는다(실패하면 conflicts 는 그대로).
    rep 는 대표 후보 하나다. 그룹에 항 쌍이 여럿이면(rep_covers_all=False) rep 만으로 그룹 전체를 대변하지 않는다.
    후보의 필수 키: grade(없거나 모르면 ValueError), kind, scope, a, b, a_full·b_full 의 law·law_name·art.
    선택 키(없으면 기본값): reading_dependent·readings_truncated(False), a_full·b_full 의 para(0).
    x·y 표시 이름은 그 그룹에 처음 들어온 후보의 law_name 이다(같은 (law, art) 면 입력 순서).
    그룹 레코드의 schema 는 GROUP_SCHEMA 다(#55: 2 = pair_group 이 정렬 순 번호, *_count, para_pairs, rep_covers_all)."""
    def side(n):
        # law_name 은 키에 넣지 않고 출력용으로만 실어 둔다: 키는 법령 ID 와 조 번호뿐이다
        return (n["law"], n["art"], n["law_name"])
    def rank(c):
        # 대표: 등급이 높은 것, 같은 등급이면 읽기 의존·절단이 없는 것, 그다음 먼저 나온 것 (#51 리뷰)
        return (GRADE_ORDER[c["grade"]], bool(c.get("reading_dependent")), bool(c.get("readings_truncated")))
    # 등급 검사를 먼저 모두 돌려, 잘못된 후보를 한 번에 알린다(건수와 앞 5건) (#55 리뷰)
    bad = [i for i, c in enumerate(conflicts) if c.get("grade") not in GRADE_ORDER]  # 등급 키가 없어도 같은 실패로
    if bad:
        def where(i):
            c = conflicts[i]; af = c.get("a_full", {})
            return (f"후보 {i} ({c.get('kind')}, 법령 {af.get('law_name')}(ID {af.get('law')}) {c.get('a', {}).get('art')}, "
                    f"등급 {c.get('grade')!r})")
        raise ValueError("; ".join(map(where, bad[:5])) + f": 알 수 없는 등급 {len(bad)}건, GRADE_ORDER 에 없다")
    groups, index = [], {}
    for i, c in enumerate(conflicts):
        a, b = side(c["a_full"]), side(c["b_full"])
        # x·y 순서와 항 쌍 방향을 같은 비교 한 번으로 정한다 (#55 리뷰): -1 이면 a 가 x, 1 이면 b 가 x, 0 이면 같은 조
        o = (a[:2] > b[:2]) - (a[:2] < b[:2])
        x, y = (a, b) if o <= 0 else (b, a)
        key = (x[0], x[1], y[0], y[1], c["kind"], c["scope"])
        G = index.get(key)
        if G is None:
            G = index[key] = {"scope": c["scope"], "kind": c["kind"],
                              "x": {"law": x[2], "law_id": x[0], "art": ksem_label({"art": x[1]})},
                              "y": {"law": y[2], "law_id": y[0], "art": ksem_label({"art": y[1]})},
                              "members": [], "grades": {}, "reading_dependent_count": 0, "readings_truncated_count": 0}
            groups.append(G)
        pa, pb = c["a_full"].get("para", 0), c["b_full"].get("para", 0)
        # x·y 순서에 맞춘 항 쌍. 같은 조 안의 쌍은 방향이 없으므로 작은 항을 앞에 둔다 (#55 리뷰)
        pp = (pa, pb) if o < 0 else (pb, pa) if o > 0 else tuple(sorted((pa, pb)))
        G["members"].append((i, pp))
        G["grades"][c["grade"]] = G["grades"].get(c["grade"], 0) + 1
        G["reading_dependent_count"] += bool(c.get("reading_dependent"))
        G["readings_truncated_count"] += bool(c.get("readings_truncated"))
    out = []
    for G in groups:
        rep, rep_pp = min(G["members"], key=lambda m: (rank(conflicts[m[0]]), m[0]))
        r = conflicts[rep]
        paras = {pp for _, pp in G["members"]}
        # 그룹 안의 (x 항, y 항) 쌍: 한 그룹에 다른 쟁점(다른 항 쌍)이 섞였는지 본다 (#55 리뷰)
        out.append({"schema": GROUP_SCHEMA, **{k: v for k, v in G.items() if k != "members"}, "para_pairs": sorted(map(list, paras)),
                    "grade": r["grade"],
                    "members": len(G["members"]), "rep": {"a": r["a"], "b": r["b"], "para_pair": list(rep_pp)},
                    "rep_covers_all": len(paras) == 1, "_idx": [i for i, _ in G["members"]]})
    out.sort(key=lambda G: (GRADE_ORDER[G["grade"]], -G["members"], G["_idx"][0]))
    for n, G in enumerate(out):
        for i in G.pop("_idx"):
            conflicts[i]["pair_group"] = n
    # pair_group 번호는 한 실행 안에서만 뜻이 있다(정렬 순서). 실행 사이 대조에는 (x, y, kind, scope)를 쓴다
    return [{"pair_group": n, **G} for n, G in enumerate(out)]

def pair_label(G, max_pairs=3):
    """그룹 한 줄 표시: 같은 법령이면 법령명 한 번, 같은 조면 조 한 번, 항 쌍은 앞 max_pairs 개 (#55 리뷰).
    group_conflicts 가 돌려준 레코드만 받는다(members 가 건수인 것). 항 표기는 rep 와 같은 '제N항'이다."""
    x, y = G["x"], G["y"]
    if x["law_id"] != y["law_id"]:
        # 이름이 같은 다른 법령은 법령 ID 를 붙여 가른다 (#55 리뷰)
        nx, ny = (x["law"], y["law"]) if x["law"] != y["law"] else (f"{x['law']}(ID {x['law_id']})", f"{y['law']}(ID {y['law_id']})")
        s = f"{nx} {x['art']}·{ny} {y['art']}"
    else:
        s = f"{x['law']} {x['art']}" + ("" if x["art"] == y["art"] else f"·{y['art']}")
    pp = [p for p in G.get("para_pairs", []) if any(p)]  # 항 0 = 항 정보 없음(조 단위): 둘 다 0 이면 적지 않는다
    def para_side(n):
        return f"제{n}항" if n else "조"
    if not pp or max_pairs <= 0:
        return s + f" {G['members']}건"
    tail = ", ".join(f"{para_side(a)}-{para_side(b)}" for a, b in pp[:max_pairs]) + (" …" if len(pp) > max_pairs else "")
    return s + f" {G['members']}건 [{tail}]"

# 앞 문장을 받는 지시어 주어·목적어("그 임기", "그 기간", "이를"): 같은 조 밖에서는 무엇을 가리키는지 모른다
ANAPH_RX = re.compile(r"^\s*(?:그|이)\s+(?!법|영|규칙|조례)")

# 정의 본문이 '인용 + 에 따른/의 + 같은 용어' 뿐인 재인용 정의 (공백·따옴표를 뺀 본문에 맞춘다)
DEF_RECITE_RX = re.compile(r"(?:「[^」]{1,80}」)?(?:같은법|이법|법|이영|영|이규칙|규칙)?(?:제\d+조(?:의\d+)?(?:제\d+항)?(?:제\d+호(?:의\d+)?)?(?:[가-하]목)?)+"
                           r"(?:에따른|에서정한|에서정하는|의)(?P<t>.+)")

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
    with open(path, "rb") as f:
        for line in f:
            q = _loads(line)
            groups[(q["fam"], q["subj"], q["act"], q["kind"])].append(q)
    out = []
    for key, qs in groups.items():
        seen = {}
        for q in qs:  # 같은 구간은 하나로
            seen.setdefault((tuple(q["lo"]), tuple(q["hi"]) if q["hi"] else None, bool(q.get("lo_open")), bool(q.get("hi_open"))), q)
        reps = list(seen.values())
        for i in range(len(reps)):
            for j in range(i + 1, len(reps)):
                a, b = reps[i], reps[j]
                if a.get("ext") and b.get("ext"):
                    continue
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
                # 별표 하나는 여러 항목을 담는다: 문단마다 '그 경사도' 의 대상이 다르므로 같은 조로 보지 않는다 (#258)
                same_art = a["law"] == b["law"] and a["art"] == b["art"] and a["art"] < kdocs.ANNEX_MIN
                if not same_art and (a.get("anaph") or b.get("anaph") or a["subj"].startswith("?/")):
                    continue  # 지시어("그 임기")나 어느 위원회인지 모르는 주어: 다른 조의 값과는 대상이 같은지 모른다
                if a.get("qqual") != b.get("qqual"):
                    continue  # 한정어(기준 시점 "…받은 날부터", 비율의 모수 "…직위 총수의")가 다르면 다른 양이다
                if a["act"].startswith("|") and not (a.get("defin") and b.get("defin")):
                    continue  # 목적어가 없는 행위("제출", "통지"): 무엇을 내는지 모르면 같은 행위인지 모른다
                alo, ahi, alo_o, ahi_o = frac(a["lo"]), frac(a["hi"]), bool(a.get("lo_open")), bool(a.get("hi_open"))
                blo, bhi, blo_o, bhi_o = frac(b["lo"]), frac(b["hi"]), bool(b.get("lo_open")), bool(b.get("hi_open"))
                if alo > blo:
                    lo, lo_o = alo, alo_o
                elif blo > alo:
                    lo, lo_o = blo, blo_o
                else:
                    lo, lo_o = alo, alo_o or blo_o
                if ahi is None:
                    hi, hi_o = bhi, bhi_o
                elif bhi is None:
                    hi, hi_o = ahi, ahi_o
                elif ahi < bhi:
                    hi, hi_o = ahi, ahi_o
                elif bhi < ahi:
                    hi, hi_o = bhi, bhi_o
                else:
                    hi, hi_o = ahi, ahi_o or bhi_o
                if hi is not None and (hi < lo or (hi == lo and (lo_o or hi_o))):
                    # B(모든 상황에서 모순): 두 문장이 모두 '값을 정하는 문장'이고, 조건·단서가 없고, 한 가지로만 읽히며,
                    # 같은 조 안에 있거나 주어가 특정 기관을 이름으로 가리킬 때. 나머지는 대상이 같은지 불확실 → C
                    strict = a.get("defin") and b.get("defin") and a["readings"] == 1 and b["readings"] == 1 and \
                        a["subj"] == b["subj"] and "의" in a["subj"].split("/")[-1] and (
                            same_art or
                            (not a["subj"].startswith("?/") and BODY_RX.search(a["subj"]) and "⟦" not in a["subj"]))
                    out.append({"grade": "B" if strict else "C", "kind": "수치 불일치",
                                "unit": key[3], "subj": key[1], "act": key[2], "a": a, "b": b})
    return out

_NORM_DEF_RX = re.compile(r"(?:을|를|의|및|또는|·|,|\.)")

def norm_def_body(b):
    return _NORM_DEF_RX.sub("", b)

def check_def_shard(path):
    groups = defaultdict(list)
    with open(path, "rb") as f:
        for line in f:
            d = _loads(line)
            groups[(d["fam"], d["term"], d.get("scope_key", ""))].append(d)
    out = []
    for key, ds in groups.items():
        if len(ds) < 2:
            continue
        bodies = defaultdict(list)
        for d in ds:  # 문구만 조금 다른 정의(유사도 0.9 이상)는 같은 정의로 묶는다
            nb = norm_def_body(d["body"])
            if nb in bodies:
                bodies[nb].append(d)
                continue
            hit = None
            lnb = len(nb)
            for k in bodies:
                if 2 * min(len(k), lnb) < 0.9 * (len(k) + lnb):
                    continue
                sm = difflib.SequenceMatcher(None, k, nb)
                if sm.real_quick_ratio() >= 0.9 and sm.quick_ratio() >= 0.9 and sm.ratio() >= 0.9:
                    hit = k
                    break
            bodies[hit if hit is not None else nb].append(d)
        if len(bodies) > 1 and not all(any(d.get("ext") for d in v) for v in bodies.values()):
            vs = list(bodies.values())
            out.append({"grade": "M", "kind": "정의 불일치", "term": key[1], "family": key[0],
                        "variants": [{"law": v[0]["law_name"], "art": ksem_label(v[0]), "text": v[0]["text"], "count": len(v)}
                                     for v in vs[:6]]})
    return out

def check_dl_shard(path):
    """한 법령 가족의 기한 제약 그래프에서 음의 순환(Bellman–Ford)을 찾고, Farkas 인증서를 파이썬에서 다시 확인한다."""
    groups = defaultdict(list)
    with open(path, "rb") as f:
        for line in f:
            d = _loads(line)
            groups[d["fam"]].append(d)
    out = []
    for fam, ds in groups.items():
        ev = {}
        edges, srcs = [], []
        for d in ds:
            u, v = ev.setdefault(d["e_from"], len(ev)), ev.setdefault(d["e_to"], len(ev))
            if (u != v or d["w"] < 0) and (u, v, d["w"]) not in edges:
                edges.append((u, v, d["w"])); srcs.append(d)
        cyc = analysis.negative_cycle(len(ev), edges) if edges else None
        if not cyc:
            continue
        lin = analysis.diff_to_lin(len(ev), edges)
        lam = [1 if k in cyc else 0 for k in range(len(edges))]
        if not analysis.farkas_ok(lin, lam):
            continue
        used = [k for k in range(len(edges)) if k in cyc]
        out.append({"grade": "C", "kind": "기한 모순", "fam": fam, "lin": [[a, b] for a, b in (lin[k] for k in used)],
                    "lam": [1] * len(used), "constraints": [{"law": srcs[k]["law_name"], "art": ksem_label(srcs[k]), "w": edges[k][2],
                                                             "from": srcs[k]["e_from"], "to": srcs[k]["e_to"], "text": srcs[k]["text"]} for k in used]})
    return out

def delegation_chains(laws, refs):
    """위임 사슬: 법률(루트)에서 시작해 '아래 법령이 위 법령을 인용한다'는 간선을 따라 닿는 법령마다, 지배자 트리(analysis.dominators)의
    직접 지배자 사슬을 낸다. 사슬이 없으면(법률에서 닿지 않음) 그 법령은 위임 근거를 따라갈 수 없다."""
    lv = {l["id"]: level_of(l.get("kind"), l.get("name")) for l in laws}
    names = {l["id"]: l["name"] for l in laws}
    g = defaultdict(set)
    for lid, v in lv.items():
        if v <= 1:
            g["ROOT"].add(lid)
    for r in refs:
        a, b = r.get("src"), r.get("dst")
        if b and a != b and lv.get(b, 9) < lv.get(a, 0):
            g[b].add(a)
    idom = analysis.dominators(g, "ROOT")
    return {lid: [names.get(x, x) for x in reversed(analysis.dominated_by(idom, lid)) if x != "ROOT"] for lid in idom if lid != "ROOT"}

def _check_shard_task(task):
    kind, p = task
    if kind == "norm":
        st = {"group_size": Counter(), "sig_pairs": 0, "capped_pairs": 0}
        c, r, ce = check_norm_shard(p, st)
        return kind, (c, r, ce, st)
    if kind == "qty":
        return kind, check_qty_shard(p)
    if kind == "def":
        return kind, check_def_shard(p)
    return kind, check_dl_shard(p)

def drop_repeats(rows):
    """판례류 규범은 인용한 법령 가족마다 들어가 같은 쌍이 여러 번 나온다: 처음 것만 남긴다 (#258)."""
    seen, res = set(), []
    for r in rows:
        k = json.dumps([r["a"], r["b"], r.get("why"), r.get("act")], ensure_ascii=False, sort_keys=True, default=list)
        if k not in seen:
            seen.add(k); res.append(r)
    return res

def run_checks(out, jobs=None):
    sd = os.path.join(out, "shards")
    stats = {"group_size": Counter(), "sig_pairs": 0, "capped_pairs": 0}
    conflicts, res_pairs, certs, qconf, dconf, fconf = [], [], [], [], [], []
    norm_ps = sorted(glob.glob(os.path.join(sd, "norm-*.jsonl")))
    qty_ps = sorted(glob.glob(os.path.join(sd, "qty-*.jsonl")))
    def_ps = sorted(glob.glob(os.path.join(sd, "def-*.jsonl")))
    dl_ps = sorted(glob.glob(os.path.join(sd, "dl-*.jsonl")))
    tasks = [("norm", p) for p in norm_ps] + [("qty", p) for p in qty_ps] + [("def", p) for p in def_ps] + [("dl", p) for p in dl_ps]
    tot_bytes = sum(os.path.getsize(p) for _, p in tasks)
    if tot_bytes > 512 * 1024 and len(tasks) >= 8:
        n_workers = min(jobs or (os.cpu_count() or 4), len(tasks))
        with Pool(n_workers) as pool:
            results = pool.map(_check_shard_task, tasks, chunksize=4)
        for kind, payload in results:
            if kind == "norm":
                c, r, ce, st = payload
                conflicts += c; res_pairs += r; certs += ce
                stats["group_size"].update(st["group_size"])
                stats["sig_pairs"] += st["sig_pairs"]
                stats["capped_pairs"] += st["capped_pairs"]
            elif kind == "qty":
                qconf += payload
            elif kind == "def":
                dconf += payload
            else:
                fconf += payload
        return conflicts, res_pairs, certs, qconf, dconf, fconf, stats
    for p in norm_ps:
        c, r, ce = check_norm_shard(p, stats)
        conflicts += c; res_pairs += r; certs += ce
    for p in qty_ps:
        qconf += check_qty_shard(p)
    for p in def_ps:
        dconf += check_def_shard(p)
    for p in dl_ps:
        fconf += check_dl_shard(p)
    return conflicts, res_pairs, certs, qconf, dconf, fconf, stats

# ---------------------------------------------------------------- Lean
def lean_doc(t):
    return (t or "").replace("/-", "/ -").replace("-/", "- /")

def kernel_files():
    return {}  # 커널은 klawc.kernel_tree 가 lean/KLawC 에서 복사한다

M = {"OBL": ".obl", "PERM": ".perm", "PROH": ".proh", "NOPOWER": ".nopower"}

def emit_checks(conflicts, certs, qconf, typing, out, write, res_pairs=(), fines=(), farkas=()):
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
        ex = ", ".join(str(atom(e)) for e in n["excs"])
        return f"{{ mod := {M[n['mod']]}, act := {actn(act)}, conds := [{cs}], excs := [{ex}] }}"
    mods, chunk = [], 400
    keep_checks = set()
    checks_dir = os.path.join(lean, "Checks")

    def flush(prefix, items, render):
        for start in range(0, len(items), chunk):
            part = items[start: start + chunk]
            name = f"{prefix}{start // chunk:04d}"
            keep_checks.add(f"{name}.lean")
            L = ["import KLawC.Core\nimport KLawC.Theories\nset_option linter.all false", "\n/-! 생성됨: 손으로 고치지 말 것. -/",
                 f"namespace KLawC.Checks.{name}", "open KLawC.Deontic KLawC.Arith KLawC.Typing\n"]
            for k, it in enumerate(part, start):
                L += render(k, it, name)
            L.append(f"end KLawC.Checks.{name}\n")
            write(os.path.join(checks_dir, f"{name}.lean"), "\n".join(L))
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
        v = cover_verdict(a, b)
        c["cover"] = v
        L.append(f"/-- 덮개 판정({v}): 원자 수와 무관한 선형 검사, 뜻은 Cover.classify_sound. -/")
        L.append(f"theorem c{k}_cover : KLawC.Cover.classifyNorms c{k}a c{k}b = .{v} := by decide\n")
        return L

    def cover_verdict(a, b):
        """Lean Cover.classifyNorms 를 파이썬으로 그대로 옮긴 것 (같은 행위·반대 양상은 호출하는 쪽이 보장).
        조건과 예외는 같은 원자 공간을 쓴다(예외 e 는 원자 e 가 거짓이어야 적용). 'free' 는 contra() 가 쌍을 찾는 경우와 같다."""
        L = [(atom(x), not ng) for x, ng in a["conds"]] + [(atom(e), False) for e in a["excs"]] + \
            [(atom(x), not ng) for x, ng in b["conds"]] + [(atom(e), False) for e in b["excs"]]
        S = set(L)
        if any((x, not v) in S for x, v in L):
            return "free"
        return "clashAll" if not L else "clashSome"

    def contra(a, b):
        """a·b 의 조건·예외에서 모순되는 원자 쌍 (kind, x, s) 를 찾는다. 없으면 None."""
        b_conds = {tuple(c) for c in b["conds"]}
        b_excs = set(b["excs"])
        a_conds = {tuple(c) for c in a["conds"]}
        a_excs = set(a["excs"])
        for x, s in a["conds"]:
            if (x, not s) in b_conds:
                return ("contra", x, s)
            if not s and x in b_excs:
                return ("cond_exc", x, False)
            if (x, not s) in a_conds or (not s and x in a_excs):
                return ("self", x, False)
        for x, s in b["conds"]:
            if not s and x in a_excs:
                return ("exc_cond", x, False)
            if (x, not s) in b_conds or (not s and x in b_excs):
                return ("self", x, False)
        return None

    certs_ok = []
    for a, b in certs:
        A = sorted({atom(x) for n in (a, b) for x, _ in n["conds"]} | {atom(e) for n in (a, b) for e in n["excs"]})
        pair = contra(a, b)
        if pair is not None:  # 서로 반대인 리터럴 또는 조건-예외 모순: 원자 수와 무관하게 일반 정리로 닫는다
            certs_ok.append((a, b, A, (pair[0], atom(pair[1]), pair[2])))
        elif len(A) <= ATOM_CAP:
            certs_ok.append((a, b, A, None))

    def r_cert(k, t, mod):
        a, b, A, pair = t
        act = a["act"]
        head = [f"/-- 무모순: 「{lean_doc(a['law_name'])}」 {ksem_label(a)} 와 「{lean_doc(b['law_name'])}」 {ksem_label(b)} 는\n"
                f"  조건이 서로 배타라 어떤 상황에서도 함께 적용되지 않는다. -/",
                f"def k{k}a : Norm := {norm_lit(a, act)}", f"def k{k}b : Norm := {norm_lit(b, act)}"]
        if pair is not None:
            kind, x, s = pair
            if kind == "contra":
                thm = f"  clash_false_of_contra _ _ {x} {'true' if s else 'false'} (by decide) (by decide)\n"
            elif kind == "cond_exc":
                thm = f"  clash_false_of_cond_exc _ _ {x} (by decide) (by decide)\n"
            elif kind == "exc_cond":
                thm = f"  clash_false_of_exc_cond _ _ {x} (by decide) (by decide)\n"
            else:
                thm = f"  clash_false_of_self_contra _ _ {x} (by decide)\n"
            return head + [f"theorem k{k}_consistent : ∀ v, clash k{k}a k{k}b v = false :=\n" + thm]
        return head + [f"theorem k{k}_consistent : ∀ v, clash k{k}a k{k}b v = false :=\n"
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
        fmt = lambda lo, hi, lo_o, hi_o: f"⟨{lo}, {'none' if hi is None else f'some {hi}'}, {'true' if lo_o else 'false'}, {'true' if hi_o else 'false'}⟩"
        c["lean"] = f"KLawC.Checks.{mod}.q{k}_disjoint"
        return [f"/-- [{c['grade']}·수치 불일치·{c['unit']} (×{L_})] 주체 '{lean_doc(c['subj'])}'\n"
                f"  A: 「{lean_doc(a['law_name'])}」 {ksem_label(a)}: {lean_doc(a['text'][:200])}\n"
                f"  B: 「{lean_doc(b['law_name'])}」 {ksem_label(b)}: {lean_doc(b['text'][:200])} -/",
                f"def q{k}a : Iv := {fmt(alo, ahi, a.get('lo_open'), a.get('hi_open'))}",
                f"def q{k}b : Iv := {fmt(blo, bhi, b.get('lo_open'), b.get('hi_open'))}",
                f"theorem q{k}_disjoint : ∀ p q : Nat, ¬ (q{k}a.memQ p q ∧ q{k}b.memQ p q) := disjointQ_sound _ _ (by decide)\n"]

    def r_typing(k, t, mod):
        lv = t["level"]
        loc = t.get("local")
        if loc:  # 자치법규: 지방자치법 제28조제1항 단서·제29조, 읽기는 KLawC.LocalReserve.readings (#212, #249)
            b = lambda x: "true" if x else "false"
            cl = (f"⟨{M[t['mod']]}, .{loc['addr']}, {b(loc['art_basis'])}, {b(loc['purpose_basis'])}, "
                  f"{b(loc['hortatory'])}, {b(loc.get('law_delegates', False))}⟩")
            head = (f"/-- [M·조례 법률유보 후보·{'모든 읽기' if loc['all_readings'] else '어떤 읽기'}] 「{lean_doc(t['law_name'])}」 "
                    f"{ksem_label(t)} (위계 {lv}): 받는 쪽 {loc['addr']}, 조 안 위임 근거 인용 없음"
                    f"{', 제1조 위임 선언 있음' if loc['purpose_basis'] else ''}{', 훈시 꼴' if loc['hortatory'] else ''}\n"
                    f"  {lean_doc(t['text'][:200])} -/")
            L = [head, f"def t{k} : KLawC.LocalReserve.Clause := {cl}"]
            if loc["all_readings"]:
                t["lean"] = f"KLawC.Checks.{mod}.t{k}_unreserved"
                L.append(f"theorem t{k}_unreserved : ∀ r, KLawC.LocalReserve.reserved r t{k} = false :=\n"
                         f"  KLawC.LocalReserve.all_unreserved _ (by decide)\n")
            else:
                t["lean"] = f"KLawC.Checks.{mod}.t{k}_strict"
                L.append(f"theorem t{k}_strict : KLawC.LocalReserve.reserved KLawC.LocalReserve.strict t{k} = false := by decide")
                L.append(f"theorem t{k}_some : ∃ r ∈ KLawC.LocalReserve.readings, KLawC.LocalReserve.reserved r t{k} = true :=\n"
                         f"  KLawC.exists_reading _ _ (by decide)\n")
            return L
        t["lean"] = f"KLawC.Checks.{mod}.t{k}_illtyped"
        return [f"/-- [M·법률유보 타입 오류 후보] 「{lean_doc(t['law_name'])}」 {ksem_label(t)} (위계 {lv}): 상위법 인용 없이 {t['mod']}\n"
                f"  {lean_doc(t['text'][:200])} -/",
                f"def t{k} : Clause := ⟨{lv}, {M[t['mod']]}, false⟩",
                f"theorem t{k}_illtyped : wellTyped t{k} = false := by decide\n"]

    def r_fit(k, r, mod):
        a, b = r["a_full"], r["b_full"]
        fx = fit_atom(a)
        fa = atom(fx if fx is not None else deleg_atom(a))
        what = "'이 법에 적합'" if fx else "위임 범위 요건"
        r["lean"] = f"KLawC.Checks.{mod}.f{k}_resolved"
        return [f"/-- [해소·적합 요건] 「{lean_doc(a['law_name'])}」 {ksem_label(a)}: {lean_doc(a['text'][:200])}\n"
                f"  「{lean_doc(b['law_name'])}」 {ksem_label(b)}: {lean_doc(b['text'][:200])}\n"
                f"  {what}(원자 {fa})이 B 의 금지 조건과 양립할 수 없다는 제약 아래, 모든 상황에서 충돌이 없다. -/",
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

    def fine_auths(f):
        """금액 한 건의 근거 상한 Lean 목록. 조례 기록은 auths(근거 상한들), 그 밖은 cap 하나 (#170).
        지방자치법이 정한 상한은 숫자 대신 Core/Fine.lean 의 KLawC.Local 상수로 적는다."""
        import kfine
        srcs = set(f.get("auth_srcs", ()))
        consts = {getattr(kfine, n): kfine.LEAN_CONST[s] for s, n in
                  (("local-ordinance", "LOCAL_ORDINANCE"), ("local-facility", "LOCAL_FACILITY"), ("local-evasion", "EVASION_TIMES")) if s in srcs}
        return "[" + ", ".join(consts.get(c, str(c)) for c in (f.get("auths") or [f["cap"]])) + "]"
    def r_over(k, f, mod):
        f["lean"] = f"KLawC.Checks.{mod}.p{k}_over"
        unit = f.get("unit", "원")
        return [f"/-- [C·과태료 상한 초과] 「{lean_doc(f['law_name'])}」 {ksem_label(f)}: {f['amount']}{unit}, "
                f"근거 상한 {f.get('auths') or [f['cap']]}{unit} ({f['src']})\n"
                f"  {lean_doc(f['text'][:200])} -/",
                f"def p{k} : FineA := ⟨{f['amount']}, {fine_auths(f)}, {k}⟩",
                f"theorem p{k}_over : p{k}.auths ≠ [] ∧ ∀ c ∈ p{k}.auths, c < p{k}.amount :=\n"
                f"  ⟨by decide +kernel, FineA.over _ (by decide +kernel)⟩\n"]
    over = [f for f in fines if f["amount"] > f["cap"]]
    within = [f for f in fines if f["amount"] <= f["cap"]]
    for start in range(0, len(within), chunk):  # 상한 이내인 금액: 모두 어떤 근거 상한 이내라는 한 진술
        part = within[start: start + chunk]
        name = f"W{start // chunk:04d}"
        keep_checks.add(f"{name}.lean")
        items = ",\n  ".join(f"⟨{f['amount']}, {fine_auths(f)}, {start + i}⟩" for i, f in enumerate(part))
        write(os.path.join(checks_dir, f"{name}.lean"), "\n".join([
            "import KLawC.Core\nimport KLawC.Theories\nset_option linter.all false", "\n/-! 생성됨: 손으로 고치지 말 것. -/", f"namespace KLawC.Checks.{name}\n",
            f"def fs : List FineA := [{items}]", "theorem all_ok : fs.all FineA.ok = true := by decide +kernel",
            "theorem within : ∀ f ∈ fs, ∃ c ∈ f.auths, f.amount ≤ c := FineA.all_within fs all_ok\n", f"end KLawC.Checks.{name}\n"]))
        mods.append(f"KLawC.Checks.{name}")
    def r_farkas(k, f, mod):
        f["lean"] = f"KLawC.Checks.{mod}.z{k}"
        cons = [(a, b) for a, b in f["lin"]]
        doc = "[C·기한 모순] 같은 법령 가족의 기한 제약이 함께 성립할 수 없다 (Farkas 인증서)\n" + "\n".join(
            f"  「{lean_doc(c['law'])}」 {c['art']}: {lean_doc(c['text'][:120])}" for c in f["constraints"])
        return [analysis.lean_farkas(f"z{k}", cons, f["lam"], doc)]
    flush("Z", list(farkas), r_farkas)
    flush("P", over, r_over)
    def r_window(k, r, mod):
        w, a, b = r["win"], r["a"], r["b"]
        lean_opt = lambda h: "none" if h is None else f"(some {h})"
        r["lean"] = f"KLawC.Checks.{mod}.w{k}_window"
        return [f"/-- [공존·구간] 「{lean_doc(a['law'])}」 {a['art']}: {lean_doc(a['text'][:200])}\n"
                f"  「{lean_doc(b['law'])}」 {b['art']}: {lean_doc(b['text'][:200])}\n"
                f"  {lean_doc(w['pos'])} 의 구간 안이면서 {lean_doc(w['neg'])} 의 구간 밖인 값 {w['t']} ({w['kind']})으로 이행하면 둘 다 지킨다. -/",
                f"theorem w{k}_window : KLawC.Restrict.inW {w['wa'][0]} {lean_opt(w['wa'][1])} {w['t']} = true ∧ "
                f"KLawC.Restrict.inW {w['wb'][0]} {lean_opt(w['wb'][1])} {w['t']} = false := by decide\n"]
    windows = [r for r in res_pairs if r.get("why") == RESTRICT_WIN_WHY]

    def r_specialis(k, r, mod):
        g, sp = r["g_full"], r["s_full"]
        r["lean"] = f"KLawC.Checks.{mod}.s{k}_special"
        return [f"/-- [특별법 우선] 일반: 「{lean_doc(g['law_name'])}」 {ksem_label(g)}: {lean_doc(g['text'][:200])}\n"
                f"  특별: 「{lean_doc(sp['law_name'])}」 {ksem_label(sp)}: {lean_doc(sp['text'][:200])}\n"
                f"  특별 쪽 요건이 일반 쪽 요건을 모두 포함한다(커널 확인). 일반이 특별에 양보하면 어떤 상황에서도 충돌이 없다. -/",
                f"def s{k}g : Norm := {norm_lit(g, r['act'])}", f"def s{k}s : Norm := {norm_lit(sp, r['act'])}",
                f"theorem s{k}_special : KLawC.Specialis.subsumes s{k}g s{k}s = true := by decide",
                f"theorem s{k}_resolved : ∀ v, KLawC.Specialis.effClash s{k}g s{k}s v = false := KLawC.Specialis.resolves _ _\n"]
    specs = [r for r in res_pairs if r.get("why") == SPECIALIS_WHY]

    def r_marker(k, r, mod):
        g, sp = r["g_full"], r["s_full"]
        r["lean"] = f"KLawC.Checks.{mod}.v{k}_resolved"
        return [f"/-- [원문 표지 우선: {lean_doc(r['why'])}] 일반: 「{lean_doc(g['law_name'])}」 {ksem_label(g)}: {lean_doc(g['text'][:200])}\n"
                f"  특별: 「{lean_doc(sp['law_name'])}」 {ksem_label(sp)}: {lean_doc(sp['text'][:200])}\n"
                f"  우선순위는 원문 표지가 정한다(전제). 일반이 특별에 양보하면 어떤 상황에서도 충돌이 없다. -/",
                f"def v{k}g : Norm := {norm_lit(g, r['act'])}", f"def v{k}s : Norm := {norm_lit(sp, r['act'])}",
                f"theorem v{k}_resolved : ∀ v, KLawC.Specialis.effClash v{k}g v{k}s v = false := KLawC.Specialis.resolves _ _\n"]
    markers = [r for r in res_pairs if r.get("marker")]

    flush("C", conflicts, r_conflict)
    flush("F", fits, r_fit)
    flush("R", restricts, r_restrict)
    flush("I", windows, r_window)
    flush("S", specs, r_specialis)
    flush("V", markers, r_marker)
    flush("K", certs_ok, r_cert)
    flush("Q", qconf, r_qty)
    flush("T", typing, r_typing)
    if os.path.isdir(checks_dir):
        for fn in os.listdir(checks_dir):
            if fn.endswith(".lean") and fn not in keep_checks:
                try:
                    os.unlink(os.path.join(checks_dir, fn))
                except OSError:
                    pass
    with open(os.path.join(out, "check_symbols.json"), "w", encoding="utf-8", newline="\n") as fh:
        json.dump({"atoms": {v: k for k, v in atoms.items()}, "acts": {v: k for k, v in acts.items()}}, fh, ensure_ascii=False)
    return mods, len(certs_ok), len(certs) - len(certs_ok)

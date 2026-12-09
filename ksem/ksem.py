#!/usr/bin/env python3
"""ksem: 법률 한국어 문장층 프런트엔드 (렉서 → Earley 파서 → 속성 문법 → 공통 IR).

모든 법령(법률·시행령·시행규칙·행정규칙·자치법규)의 모든 문장이 같은 IR 로 간다.
런타임에 LLM 없음. 같은 입력이면 항상 같은 출력.

  1. clean    : 조 제목, 항·호 번호, 개정 표시 <개정 …>, [본조신설 …] 제거
  2. split    : 문장 → 본문 / 단서(다만,) ; 연결 어미(하며, 하고, 하되)로 절 분리
  3. lex-ref  : 「법령명」 제N조제M항… → 참조 토큰 ⟦Rk⟧ (괄호: (이하 "X"이라 한다) → 별칭, (…은 제외한다) → 예외)
  4. lex-pred : 문장 끝 술어 → 문형(MOD) 토큰. 유한한 규칙표 PRED_RULES 가 의미 규칙의 전부.
  5. lex-word : 어절 → 가능한 품사 집합 (격조사 꼬리로 판단, 모호하면 여러 개 = 격자)
  6. parse    : 문맥 자유 문법 GRAMMAR 를 Earley 로 파싱. 모든 파스를 공유 포리스트로 보관.
  7. sem      : 규칙마다 붙은 의미 함수(속성 문법)를 포리스트 위에서 집합값으로 평가.
                IR 이 서로 다른 파스만 '해석(reading)'으로 센다. 의미가 같은 파스는 하나로 합친다.
  실패는 버리지 않고 이유와 함께 '형식화 실패' 버킷으로 간다.
"""
import re
from collections import defaultdict, Counter

# ================================================================ 1. clean
AMEND = re.compile(r"[<〈＜]\s*(?:개정|신설|삭제|전문개정|본조신설|제목개정|종전)[^>〉＞]*[>〉＞]")
BRACKET = re.compile(r"\[(?:본조신설|전문개정|제목개정|종전|시행일|법률|대통령령|헌법불합치|단순위헌|한정위헌)[^\]]*\]")
HEAD = re.compile(r"^\s*제\s*\d+\s*조(?:\s*의\s*\d+)?\s*(?:\([^)]*\)\s*|(?=[①-㊿])|$)")
HEAD_BARE = re.compile(r"^\s*제\s*\d+\s*조(?:\s*의\s*\d+)?\s+")  # 조문내용 첫머리의 제목 없는 "제3조 "
PARA_NO = re.compile(r"^\s*[①-⑳㉑-㉟㊱-㊿]\s*")
ITEM_NO = re.compile(r"^\s*\d+(?:의\d+)?\.\s*")
MOK_NO = re.compile(r"^\s*[가-하]\.\s*")

def clean(s, article=False):
    """article=True: 조문내용(맨 앞이 항상 조 머리말). 그 밖의 단위는 맨 앞 '제N조'가 인용일 수 있어 제목 있는 머리말만 뗀다."""
    s = AMEND.sub("", s or "")
    s = BRACKET.sub("", s)
    s = HEAD.sub("", s, count=1)
    if article:
        s = HEAD_BARE.sub("", s, count=1)
    s = PARA_NO.sub("", s, count=1)
    s = ITEM_NO.sub("", s, count=1)
    s = MOK_NO.sub("", s, count=1)
    s = s.replace("ㆍ", "·").replace("“", "\"").replace("”", "\"").replace("‘", "'").replace("’", "'")
    return re.sub(r"\s+", " ", s).strip()

# ================================================================ 2. split
SENT_END = re.compile(r"(?<=[다음함임됨])\.\s+(?=\S)")
def sentences(text):
    """문단 → 문장. 마침표가 문장 끝 어미(…다.) 뒤일 때만 자른다."""
    out = []
    for s in SENT_END.split(text):
        s = s.strip()
        if s:
            out.append(s)
    return out

PROVISO = re.compile(r"^다만\s*,?\s*")

# 절 연결 어미: "하여야 하며, …" → 두 절
CLAUSE_SPLIT = re.compile(r"(하며|되며|있으며|없으며|이며|하고|되고|하되|되되|으나|하나|되나|지만|며)\s*,\s+")
CLAUSE_END_FIX = [  # 연결 어미를 종결형으로 되돌려 술어 규칙이 하나로 처리되게
    (re.compile(r"하며$"), "한다"), (re.compile(r"되며$"), "된다"), (re.compile(r"있으며$"), "있다"),
    (re.compile(r"없으며$"), "없다"), (re.compile(r"이며$"), "이다"), (re.compile(r"하고$"), "한다"),
    (re.compile(r"되고$"), "된다"), (re.compile(r"하되$"), "한다"), (re.compile(r"되되$"), "된다"),
    (re.compile(r"있으나$"), "있다"), (re.compile(r"없으나$"), "없다"), (re.compile(r"하나$"), "한다"),
    (re.compile(r"되나$"), "된다"), (re.compile(r"하지만$"), "한다"), (re.compile(r"(\S)며$"), r"\1다"),
]

def clauses(sent):
    parts, last = [], 0
    for m in CLAUSE_SPLIT.finditer(sent):
        parts.append(sent[last:m.end(1)]); last = m.end()
    parts.append(sent[last:])
    out = []
    for i, p in enumerate(parts):
        p = p.strip().rstrip(".")
        if i < len(parts) - 1:
            for rx, rep in CLAUSE_END_FIX:
                q = rx.sub(rep, p)
                if q != p:
                    p = q
                    break
        out.append(p)
    return out

# ================================================================ 3. lex-ref
CITE_RX = re.compile(
    r"(?:「(?P<law>[^」]{1,80})」\s*|(?P<rel>같은\s?법|이\s?법|같은\s?영|같은\s?규칙|이\s?영|이\s?규칙|이\s?조례|법|영|규칙)\s*)?"
    r"(?P<arts>(?:제\d+조(?:의\d+)?(?:\s*제\d+항)?(?:\s*제\d+호(?:의\d+)?)?(?:\s*[가나다라마바사아자차카타파하]목)?(?:\s*(?:본문|단서|각\s?호\s?외의\s?부분|전단|후단))?"
    r"(?:\s*(?:및|또는|·|,|부터|까지|ㆍ)\s*)?)+)"
    r"|(?:제\d+항(?:\s*제\d+호(?:의\d+)?)?(?:\s*[가나다라마바사아자차카타파하]목)?|제\d+호(?:의\d+)?(?:\s*[가나다라마바사아자차카타파하]목)?|(?<![가-힣])[가나다라마바사아자차카타파하]목(?=[에의을를은는부까및또\s·,]|$))"
    r"(?:\s*(?:본문|단서|전단|후단))?(?:\s*(?:및|또는|·|,|부터|까지)\s*(?:제\d+항|제\d+호(?:의\d+)?|[가나다라마바사아자차카타파하]목))*"
    r"|「[^」]{1,80}」")
ALIAS_RX = re.compile(r"\(\s*이하\s*(?:이\s*(?:조|항|장|절)에서\s*)?\"?([^\"()]{1,30})\"?\s*(?:이)?라\s*한다\s*\)")
PAREN_RX = re.compile(r"\(([^()]*)\)")
EXCL_RX = re.compile(r"(?:은|는|을|를)?\s*제외(?:한다|하며|한)\s*$")
INCL_RX = re.compile(r"(?:을|를)?\s*포함(?:한다|하며|한)\s*$")

def lex_refs(s):
    """인용·괄호를 토큰으로. 반환: (치환된 문장, refs, aliases, paren_excl, paren_incl, paren_other)"""
    aliases = [m.group(1).strip() for m in ALIAS_RX.finditer(s)]
    s = ALIAS_RX.sub("", s)
    excl, incl, other = [], [], []
    def par(m):
        body = m.group(1).strip()
        if EXCL_RX.search(body):
            excl.append(EXCL_RX.sub("", body).strip()); return ""
        if INCL_RX.search(body):
            incl.append(INCL_RX.sub("", body).strip()); return ""
        other.append(body); return ""
    for _ in range(3):  # 중첩 괄호를 안쪽부터
        s2 = PAREN_RX.sub(par, s)
        if s2 == s:
            break
        s = s2
    refs = []
    def rep(m):
        refs.append(m.group(0).strip())
        return f" ⟦R{len(refs)-1}⟧"
    # 인용 뒤에 붙은 조사는 살린다: "제3조에" → "⟦R0⟧에"
    s = CITE_RX.sub(lambda m: rep(m), s)
    s = re.sub(r"⟧\s+(?=[에의을를은는이가와과로으도만부까])", "⟧", s)
    s = re.sub(r"\s+", " ", s).strip()
    return s, refs, aliases, excl, incl, other

# ================================================================ 4. lex-pred : 문형 규칙표
# (이름, 정규식, 양상, 설명). 위에서부터 먼저 맞는 것. 정규식은 문장 끝에 붙는다.
# 그룹 v = 술어 동사 어간이 든 어절 앞부분, 그룹 deleg = 위임받는 법형식
V = r"(?P<v>\S*?)"
PRED_RULES = [
    ("def",        r"(?P<v>)(?:이란|란|이라 함은|라 함은)\s.*(?:을|를)?\s*말한다$", "DEF", "정의: X란 Y를 말한다"),
    ("def2",       r"(?P<v>)(?:을|를)?\s*말한다$", "DEF", "정의(본문이 앞 문장의 정의)"),
    ("purpose",    r"(?P<v>)(?:을|를)?\s*목적으로\s*한다$", "PURPOSE", "목적 조항"),
    ("enum",       r"(?P<v>)(?:다음\s*각\s*호|다음)(?:와|과)\s*같다$", "ENUM", "열거 머리말"),
    ("deleg_obl",  r"(?P<deleg>대통령령|총리령|[가-힣]*부령|부령|[가-힣]*규칙|조례|정관|[가-힣]*고시|[가-힣]*훈령)(?:으로|로)\s*정하여야\s*한다$", "DELEG_OBL", "위임(의무)"),
    ("deleg_perm", r"(?P<deleg>대통령령|총리령|[가-힣]*부령|부령|[가-힣]*규칙|조례|정관|[가-힣]*고시|[가-힣]*훈령)(?:으로|로)\s*(?:따로\s*)?정할\s*수\s*있다$", "DELEG_PERM", "위임(허용)"),
    ("deleg",      r"(?P<deleg>대통령령|총리령|[가-힣]*부령|부령|[가-힣]*규칙|조례|정관|[가-힣]*고시|[가-힣]*훈령)(?:으로|로)\s*(?:따로\s*)?정한다$", "DELEG", "위임: 대통령령으로 정한다"),
    ("deleg_follow", r"(?P<deleg>대통령령|총리령|[가-힣]*부령|부령|[가-힣]*규칙|조례|정관)(?:으로|로)\s*정하는\s*바에\s*따른다$", "DELEG", "위임: …으로 정하는 바에 따른다"),
    ("exempt",     r"(?P<v>)그러하지\s*아니하다$", "EXEMPT", "단서: 본문을 배제"),
    ("noapply",    r"(?P<v>)(?:을|를|은|는)?\s*적용하지\s*아니한다$", "NOAPPLY", "적용 배제"),
    ("apply",      r"(?P<v>)(?:을|를)?\s*(?:준용|적용)한다$", "APPLY", "준용·적용"),
    ("follow",     r"(?P<v>)에\s*따른다$", "FOLLOW", "…에 따른다"),
    ("deem",       r"(?P<v>)(?:으로|로)\s*본다$", "DEEM", "간주"),
    ("presume",    r"(?P<v>)(?:으로|로)?\s*추정한다$", "PRESUME", "추정"),
    ("penalty",    r"(?P<v>)에\s*처한다$", "PENALTY", "형벌"),
    ("penalty2",   r"(?P<v>)(?:을|를)\s*(?:병과|감경|면제)(?:한다|할\s*수\s*있다)$", "PENALTY", "형 병과·감면"),
    ("fine",       r"(?P<v>)과태료를\s*부과(?:한다|·징수한다)$", "SANCTION", "과태료"),
    ("proh",       V + r"(?:여서는|어서는|아서는|해서는|서는)\s*아니\s*된다$", "PROH", "금지: 하여서는 아니 된다"),
    ("proh2",      V + r"(?:하지|되지|받지|두지|지)\s*못한다$", "PROH", "금지: 하지 못한다"),
    ("obl",        V + r"(?:여야|어야|아야|해야|야)\s*한다$", "OBL", "의무: 하여야 한다"),
    ("obl2",       V + r"(?:여야|어야|아야|해야|야)\s*(?:하는\s*것으로\s*)?본다$", "OBL", "의무(간주형)"),
    ("noperm",     V + r"(?:ㄹ|을|할|될|볼|줄|를|를)?\s*수\s*없다$", "NOPOWER", "불허: 할 수 없다"),
    ("perm",       V + r"(?:ㄹ|을|할|될|볼|줄)?\s*수\s*있다$", "PERM", "허용: 할 수 있다"),
    ("establish",  r"(?P<v>)(?:을|를)?\s*둔다$", "ESTABLISH", "기관 설치: …를 둔다"),
    ("establish2", r"(?P<v>)(?:을|를)?\s*둘\s*수\s*있다$", "ESTABLISH", "기관 설치(허용)"),
    ("effective",  r"(?P<v>)\s*시행한다$", "EFFECTIVE", "시행일"),
    ("expire",     r"(?P<v>)효력을\s*(?:잃는다|가진다|상실한다)$", "EFFECT", "효력"),
    ("neg",        V + r"(?:하지|되지|지)\s*아니한다$", "NEG", "부정 서술"),
    ("same",       r"(?P<v>)(?:와|과)\s*같다$", "DECL", "같다"),
    ("decl",       V + r"(?:한다|된다|진다|있다|없다|이다|본다|둔다|따른다|갖는다|가진다|받는다|잃는다|든다|된다|른다|친다|낸다|다)$", "DECL", "서술(구성·효과)"),
]
PRED_RX = [(n, re.compile(r"\s*" + rx), mod, desc) for n, rx, mod, desc in PRED_RULES]

def lex_pred(clause):
    """문장 끝 술어를 잘라낸다. 반환 (규칙명, 양상, 앞부분, 동사 어간, 위임 형식) 또는 None"""
    c = clause.rstrip(" .")
    for name, rx, mod, _ in PRED_RX:
        m = rx.search(c)
        if not m:
            continue
        pre = c[: m.start()]
        mm = re.match(r"\s*(을|를|으로|로|에)(?=\s)", c[m.start():])
        if mm and pre and not pre.endswith(" "):
            pre += mm.group(1)  # 술어 규칙이 먹은 조사를 앞 어절에 되돌린다: "1명을 둔다" → 목적어 "1명"
        v = (m.groupdict().get("v") or "").strip()
        deleg = m.groupdict().get("deleg")
        if v:  # 동사 어간이 든 어절은 앞부분에서 술어 쪽으로 옮김: "신고하" ← "신고하여야"
            verb = v
        else:
            verb = ""
        if name.startswith("def") and name == "def":
            pre = c[: m.end()]  # 정의 문장은 통째로 IR 에 (정의어, 정의) 로 분해
        return name, mod, pre.strip(), verb, deleg
    return None

# ================================================================ 5. lex-word : 어절 → 품사 집합 (격자)
def batchim(ch):
    o = ord(ch) - 0xAC00
    return o % 28 if 0 <= o < 11172 else -1

CONJW = {"및", "또는", "그리고", "혹은", "내지", "및/또는", "또한"}
EXCW_RX = re.compile(r"(?:불구하고|제외하고(?:는)?|제외하며|제외한다|외에(?:는|도)?|아니하고는|않고는)$")
CONDW_RX = re.compile(r"^(?:\S*?)(?:경우|때)(?:에는|에도|에만|에|는|에서도)?$")
CONDV_RX = re.compile(r"(?:하면|되면|으면|이면|있으면|없으면|거든|하려면|려면|하려는\s*때)$")
CONVW = {"따라", "의하여", "관하여", "대하여", "위하여", "통하여", "거쳐", "갈음하여", "포함하여", "따라서", "없이",
         "이내에", "협의하여", "받아", "얻어", "의거하여", "기초하여", "근거하여", "이외에", "외에", "내에", "후에", "전에",
         "전까지", "이후에", "동안", "동안에", "사이에", "범위에서", "범위에서는", "한하여", "한정하여", "비추어", "불과하고"}
ADVW = {"즉시", "미리", "지체", "함께", "별도로", "따로", "직접", "다시", "각각", "모두", "같이", "매년", "매월", "매일",
        "지체없이", "지체 없이", "반드시", "우선", "우선적으로", "최대한", "성실히", "공정하게", "신속히", "신속하게", "또한",
        "다만", "다시", "이미", "계속", "계속하여", "특히", "항상", "수시로", "정기적으로", "적극", "적극적으로", "서로", "상호"}
DETW = {"그", "이", "각", "해당", "모든", "어느", "다음", "당해", "동", "본", "매", "전", "위", "아래", "같은", "다른", "기타"}
ADNW = {"따른", "의한", "관한", "대한", "위한", "해당하는", "규정된", "정하는", "정한", "새로운", "필요한", "일정한", "적합한", "정당한", "상당한", "현저한", "중대한"}
CONV_TAIL = re.compile(r"(?:하여|되어|하여서|하고서|되고|하고|여|어|아|여서|어서|아서|으며|하며|하면서|면서|게|도록|하게|이고|이며)$")
ADN_TAIL = re.compile(r"(?:하는|되는|있는|없는|받는|않는|하지\s*않은|아니한|아니하는|한|된|할|될|인|던|었던|였던|았던)$")

VERB_END = set("하되있없받않같많높낮좋넓좁얻잃맞갖")
PARTICLES = (("에서는", "DAT"), ("에게는", "DAT"), ("으로는", "INS"), ("에서도", "DAT"), ("으로부터", "DAT"),
             ("로부터", "DAT"), ("에게서", "DAT"), ("으로서", "INS"), ("으로써", "INS"), ("든지", "TOP"), ("이든지", "TOP"),
             ("에게", "DAT"), ("에서", "DAT"), ("까지", "DAT"), ("부터", "DAT"), ("에는", "DAT"), ("에도", "DAT"),
             ("에만", "DAT"), ("으로", "INS"), ("로서", "INS"), ("로써", "INS"), ("로는", "INS"), ("이나", "CONJNO"),
             ("이든", "CONJNO"), ("의", "GEN"), ("을", "OBJ"), ("를", "OBJ"), ("은", "TOP"), ("는", "TOP"), ("도", "TOP"),
             ("만", "TOP"), ("이", "NOM"), ("가", "NOM"), ("에", "DAT"), ("로", "INS"), ("와", "CONJN"), ("과", "CONJN"),
             ("나", "CONJNO"))
AMBIG_SUF = {"이", "가", "과", "와", "도", "만", "로", "의"}
NOUN_NA = {"하나", "어느하나"}  # '나'로 끝나는 명사는 드물다: 목록에 있는 것만 명사로도 본다
# CONJN = 와/과/하고 (그리고), CONJNO = 나/이나/이든 (또는): 연결 조사가 '및'인지 '또는'인지가 의미를 가른다  # 명사 끝 글자이기도 한 조사

def tags(w):
    """어절 하나의 가능한 (품사, 어간) 집합. 하나로 못 정하면 여러 개 = 격자. 문법이 고른다."""
    if w in CONJW:
        return {("CONJW", w)}
    if w in NOUN_NA:
        return {("N", w)}
    if w in CONVW:
        return {("CONVW", w)}
    if w in ADVW:
        return {("ADVW", w)}
    if w in ("한", "할", "된", "될", "인", "하는", "되는", "받은", "있는", "없는"):
        return {("ADNW", w)}
    if w in DETW:
        return {("DET", w)}
    if w in ADNW:
        return {("ADNW", w)}
    if EXCW_RX.search(w):
        return {("EXCW", w)}
    if CONDW_RX.match(w):
        return {("CONDW", re.sub(r"(?:에는|에도|에만|에|는|에서도)$", "", w))}
    if re.search(r"(?:하면|되면|있으면|없으면|으면|이면|거든|려면|아니하면|않으면)$", w):
        return {("CONDV", w)}
    if re.search(r"(?:하여|되어|하여서|하고서|하며|하면서|되며|도록|하게|되게|함으로써|하거나|되거나|이거나|하지\s*아니하고)$", w):
        return {("CONVW", w)}
    if re.search(r"(?:하는|되는|있는|없는|받는|않는|아니하는|하던|되던|된|될|할|하였던|아니한|않은)$", w):
        return {("ADNW", w)}
    out = set()
    for suf, tag in PARTICLES:
        if len(w) > len(suf) and w.endswith(suf):
            stem = w[: -len(suf)]
            if suf in ("은", "는") and stem[-1] in VERB_END and not stem.endswith("⟧"):
                return {("ADNW", w)}  # 받은, 인정하는 …
            out.add((tag, stem))
            if suf in AMBIG_SUF:
                out.add(("N", w))
            break
    else:
        last = w[-1]
        if re.search(r"(?:한|인|던)$", w) and len(w) >= 2:
            out |= {("ADNW", w), ("N", w)}     # 제한·권한(명사) / 정한(관형형)
        elif batchim(last) == 8 and len(w) >= 2:
            out |= {("ADNW", w), ("N", w)}     # 받을(관형형) / 법률(명사)
        elif re.search(r"(?:여|어|아|게|고|며)$", w) and len(w) >= 2:
            out |= {("CONVW", w), ("N", w)}
        else:
            out.add(("N", w))
    return out

# ================================================================ 6. 문법 (CFG) + Earley
# 비단말 X[c] 는 격 c 를 가진 명사구. 단말은 어절 품사.
CASES = ["TOP", "NOM", "OBJ", "DAT", "INS", "GEN", "CONJN", "CONJNO", "CONDW", "B"]
GRAMMAR = []  # (lhs, rhs tuple, 의미 함수 이름)
def R(lhs, *rhs, sem=None):
    GRAMMAR.append((lhs, tuple(rhs), sem or "seq"))

# 명사구: NP[c] → Pre W[c] | NP[B] CONJW NP[c] | NP[CONJN] NP[c]
for c in CASES:
    W = "N" if c == "B" else c
    R(f"NP_{c}", "Pre", W, sem="np_head")
    R(f"NP_{c}", "NP_B", "CONJW", f"NP_{c}", sem="np_conj")
    R(f"NP_{c}", "NP_CONJN", f"NP_{c}", sem="np_conj2")
    R(f"NP_{c}", "NP_CONJNO", f"NP_{c}", sem="np_conj2o")
R("Pre", sem="empty")
R("Pre", "Pre", "NP_GEN", sem="pre_gen")
R("Pre", "Pre", "RelCl", sem="pre_rel")
R("Pre", "Pre", "ADNW", sem="pre_adn")
R("Pre", "Pre", "DET", sem="pre_adn")
R("Pre", "Pre", "N", sem="pre_n")          # 복합명사: "건축 허가"
# 관형절: 논항들 + 관형형 어절
R("RelCl", "Args", "ADNW", sem="relcl")
R("Args", sem="empty")
R("Args", "Args", "Arg", sem="cons")
for c in ("OBJ", "DAT", "INS", "NOM", "B"):
    R("Arg", f"NP_{c}", sem=f"arg_{c}")
R("Arg", "Adv", sem="id")
R("Arg", "ADVW", sem="advw")
R("Arg", "NP_CONJN", sem="arg_COM")
R("Adv", "Args", "CONVW", sem="adv")
# 문장 요소
R("Elems", sem="empty")
R("Elems", "Elems", "Elem", sem="cons")
R("Elem", "NP_TOP", sem="subj")
R("Elem", "NP_NOM", sem="nom")
R("Elem", "NP_OBJ", sem="obj")
R("Elem", "NP_DAT", sem="dat")
R("Elem", "NP_INS", sem="ins")
R("Elem", "NP_B", sem="bare")
R("Elem", "NP_CONJN", sem="com")
R("Elem", "Cond", sem="id_elem")
R("Elem", "Exc", sem="id_elem")
R("Elem", "Adv", sem="adv_elem")
R("Elem", "ADVW", sem="advw_elem")
R("Cond", "NP_CONDW", sem="cond")
R("Cond", "Args", "CONDV", sem="condv")
R("Exc", "Args", "EXCW", sem="exc")
R("S", "Elems", sem="sentence")
# 호(열거 항목): 명사구 하나 또는 조건 하나
R("ITEM", "NP_B", sem="item_np")
R("ITEM", "Cond", sem="item_cond")
R("ITEM", "Elems", sem="item_elems")

NONTERM = {l for l, _, _ in GRAMMAR}
BY_LHS = defaultdict(list)
for i, (l, r, s) in enumerate(GRAMMAR):
    BY_LHS[l].append(i)
NULLABLE = set()
_changed = True
while _changed:
    _changed = False
    for l, r, _ in GRAMMAR:
        if l not in NULLABLE and all(x in NULLABLE for x in r):
            NULLABLE.add(l); _changed = True

def earley(lattice, start):
    """Earley 인식 + 이진화된 역포인터(공유 포리스트, SPPF 와 같은 크기 O(n^3)).
    lattice[i] = {(품사, 어간)}. 반환 (chart, n). 모든 컨테이너는 삽입 순서가 고정된 dict: 결과가 결정적이다."""
    n = len(lattice)
    lat = [sorted(x) for x in lattice]
    chart = [dict() for _ in range(n + 1)]   # item (ri, dot, org) → {(m, child): None}
    waiting = [defaultdict(list) for _ in range(n + 1)]  # sym → [item] (chart[k] 에서 sym 을 기다리는 항목)
    def add(k, item, bp, agenda):
        d = chart[k].get(item)
        if d is None:
            d = chart[k][item] = {}
            agenda.append(item)
            ri, dot, org = item
            rhs = GRAMMAR[ri][1]
            if dot < len(rhs):
                waiting[k][rhs[dot]].append(item)
        if bp is not None:
            d[bp] = None
    for k in range(n + 1):
        agenda = []
        if k == 0:
            for ri in BY_LHS[start]:
                add(0, (ri, 0, 0), None, agenda)
        else:
            agenda = list(chart[k].keys())
        completed_here = defaultdict(list)  # lhs → [org] 완성된 것 (org==k 인 널 완성 처리용)
        i = 0
        while i < len(agenda):
            item = agenda[i]; i += 1
            ri, dot, org = item
            lhs, rhs, _ = GRAMMAR[ri]
            if dot < len(rhs):
                sym = rhs[dot]
                if sym in NONTERM:
                    for rj in BY_LHS[sym]:
                        add(k, (rj, 0, k), None, agenda)
                    if sym in NULLABLE or k in completed_here.get(sym, ()):
                        add(k, (ri, dot + 1, org), (k, (sym, k, k)), agenda)
                elif k < n:
                    for tag, stem in lat[k]:
                        if tag == sym:
                            add(k + 1, (ri, dot + 1, org), (k, (sym, k, k + 1, stem)), [])
            else:
                completed_here[lhs].append(org)
                for w in list(waiting[org].get(lhs, ())):
                    wr, wd, wo = w
                    add(k, (wr, wd + 1, wo), (org, (lhs, org, k)), agenda)
    return chart, n

# ================================================================ 7. 의미 (속성 문법, 집합값)
CAP = 8  # 한 노드에서 유지하는 서로 다른 의미값 상한

def np_str(v):
    if isinstance(v, tuple):
        if v[0] == "leaf":
            return v[1]
        if v[0] == "of":
            return f"[{np_str(v[1])}]의 {np_str(v[2])}" if isinstance(v[1], tuple) and v[1][0] in ("and", "or") else f"{np_str(v[1])}의 {np_str(v[2])}"
        if v[0] in ("and", "or"):
            return "(" + (" 및 " if v[0] == "and" else " 또는 ").join(np_str(x) for x in v[1:]) + ")"
        if v[0] == "mod":
            return f"{v[1]} {np_str(v[2])}"
    return str(v)

def conj_kind(w):
    return "or" if w in ("또는", "혹은", "이나", "나", "이든") else "and"

def apply_sem(name, kids, stems):
    """kids: 자식 의미값 리스트 (단말은 어간 문자열)."""
    if name == "empty":
        return ()
    if name in ("seq", "id", "id_elem"):
        return kids[0] if len(kids) == 1 else tuple(kids)
    if name == "np_head":
        pre, head = kids
        v = ("leaf", head)
        for p in reversed(pre):
            if p[0] == "gen":
                v = ("of", p[1], v)
            else:
                v = ("mod", p[1], v)
        return v
    if name == "np_conj":
        return (conj_kind(kids[1]), kids[0], kids[2])
    if name == "np_conj2":
        return ("and", kids[0], kids[1])
    if name == "np_conj2o":
        return ("or", kids[0], kids[1])
    if name == "pre_gen":
        return kids[0] + (("gen", kids[1]),)
    if name == "pre_rel":
        return kids[0] + (("rel", kids[1]),)
    if name == "pre_adn":
        return kids[0] + (("adn", kids[1]),)
    if name == "pre_n":
        return kids[0] + (("adn", kids[1]),)
    if name == "relcl":
        return " ".join(arg_text(a) for a in kids[0]) + (" " if kids[0] else "") + kids[1]
    if name == "cons":
        return kids[0] + (kids[1],)
    if name.startswith("arg_"):
        return (name[4:], kids[0])
    if name == "adv":
        return ("ADV", " ".join(arg_text(a) for a in kids[0]) + (" " if kids[0] else "") + kids[1])
    if name == "adv_elem":
        return kids[0]
    if name in ("advw", "advw_elem"):
        return ("ADV", kids[0])
    if name in ("subj", "nom", "obj", "dat", "ins", "bare", "com"):
        return (name.upper(), kids[0])
    if name == "cond":
        return ("COND", kids[0])
    if name == "condv":
        return ("COND", ("leaf", " ".join(arg_text(a) for a in kids[0]) + " " + kids[1]))
    if name == "exc":
        return ("EXC", " ".join(arg_text(a) for a in kids[0]) + " " + kids[1])
    if name == "sentence":
        return kids[0]
    if name.startswith("item_"):
        return (name, kids[0])
    raise KeyError(name)

def josa(t, k):
    b = batchim(t[-1]) if t else 0
    has = b > 0
    return {"OBJ": "을" if has else "를", "DAT": "에", "INS": "으로" if has and b != 8 else "로", "NOM": "이" if has else "가",
            "TOP": "은" if has else "는", "COM": "과" if has else "와"}.get(k, "")

def arg_text(a):
    if isinstance(a, tuple) and len(a) == 2 and isinstance(a[0], str):
        k, v = a
        if k == "ADV":
            return v
        t = np_str(v)
        return t + josa(t, k)
    return np_str(a)

RULE_COST = defaultdict(int, {"bare": 2, "advw_elem": 1, "subj": 1, "nom": 1, "obj": 1, "dat": 1, "ins": 1, "com": 1, "adv_elem": 1,
                               "id_elem": 1, "arg_B": 1})
K = 12  # 노드마다 유지하는 (비용, 의미값) 개수

def evaluate(chart, start, n):
    """포리스트 위에서 속성(의미값)을 계산. 각 노드에서 비용이 낮은 K 개를 결정적 순서로 유지.
    비용 = 문장 최상위에 따로 떨어진 요소 수 (최소 부착 원리). 같은 최소 비용의 서로 다른 IR = 진짜 모호성."""
    memo_sym, memo_item = {}, {}
    def sym_vals(sym, i, j):
        key = (sym, i, j)
        if key in memo_sym:
            return memo_sym[key]
        memo_sym[key] = []
        # 지연 K-최선: 비용(정수)만으로 후보를 정렬하고, 의미값 계산·repr 은 K번째 비용을 넘기 전까지만 한다.
        cands = []
        for ri in BY_LHS[sym]:
            item = (ri, len(GRAMMAR[ri][1]), i)
            if item not in chart[j]:
                continue
            sem = GRAMMAR[ri][2]
            rc = RULE_COST[sem]
            for idx, (cost, kids) in enumerate(item_vals(item, j)):
                cands.append((cost + rc, ri, idx, sem, kids))
        cands.sort(key=lambda x: (x[0], x[1], x[2]))
        out = {}
        kth = None
        for c, ri, idx, sem, kids in cands:
            if kth is not None and c > kth:
                break
            try:
                v = apply_sem(sem, list(kids), {})
            except (KeyError, IndexError, TypeError):
                continue
            r = repr(v)
            if r not in out:
                out[r] = (c, v)
                if len(out) == K and kth is None:
                    kth = c
        res = sorted(out.values(), key=lambda cv: (cv[0], repr(cv[1])))[:K]
        memo_sym[key] = res
        return res
    def item_vals(item, k):
        key = (item, k)
        if key in memo_item:
            return memo_item[key]
        memo_item[key] = []
        ri, dot, org = item
        if dot == 0:
            res = [(0, ())] if k == org else []
            memo_item[key] = res
            return res
        cands = []
        for (m, child) in chart[k][item]:
            prev = item_vals((ri, dot - 1, org), m)
            if not prev:
                continue
            cvs = [(0, child[3])] if len(child) == 4 else sym_vals(*child)
            for pc, pk in prev:
                for cc, cv in cvs:
                    cands.append((pc + cc, pk, cv))
        cands.sort(key=lambda x: x[0])
        out = {}
        kth = None
        for c, pk, cv in cands:
            if kth is not None and c > kth:
                break
            t = pk + (cv,)
            r = repr(t)
            if r not in out:
                out[r] = (c, t)
                if len(out) == K and kth is None:
                    kth = c
        res = sorted(out.values(), key=lambda cv: (cv[0], repr(cv[1])))[:K]
        memo_item[key] = res
        return res
    return sym_vals(start, 0, n)

def parsed(chart, start, n):
    return any(GRAMMAR[ri][0] == start and dot == len(GRAMMAR[ri][1]) and org == 0 for (ri, dot, org) in chart[n])

def furthest(chart, n):
    for k in range(n, -1, -1):
        if any(GRAMMAR[ri][0] in ("Elems", "Args") and org == 0 for (ri, dot, org) in chart[k] if dot == len(GRAMMAR[ri][1])):
            return k
    return 0

# ================================================================ IR
def ir_from_elems(elems, mod, verb, deleg):
    ir = {"mod": mod, "subj": None, "obj": None, "verb": verb, "conds": [], "excs": [], "args": [], "deleg": deleg,
          "n": len(elems)}
    for e in elems:
        k, v = e
        if k == "SUBJ" and ir["subj"] is None:
            ir["subj"] = np_str(v)
        elif k == "OBJ":
            if ir["obj"] is not None:
                ir["args"].append("OBJ:" + ir["obj"])
            ir["obj"] = np_str(v)  # 마지막 목적어 = 술어의 목적어
        elif k == "COND":
            ir["conds"].append(np_str(v))
        elif k == "EXC":
            ir["excs"].append(v)
        elif k == "ADV":
            ir["args"].append(v)
        else:
            ir["args"].append(f"{k}:{np_str(v)}")
    return ir

DEF_RX = re.compile(r"^\"?(?P<term>[^\"]{1,40}?)\"?(?:이란|란|이라 함은|라 함은)\s*(?P<body>.*?)(?:을|를)?\s*말한다$")

def analyze_clause(clause, ctx):
    """절 하나 → (ok, 결과). 결과는 IR 또는 실패 사유."""
    s, refs, aliases, excl, incl, other = lex_refs(clause)
    base = {"refs": refs, "aliases": aliases, "paren_excl": excl, "paren_incl": incl}
    p = lex_pred(s)
    if p is None:
        tail = s.split()[-1] if s.split() else ""
        return False, {**base, "reason": "unknownPredicate", "tail": tail}
    rule, mod, pre, verb, deleg = p
    if mod == "DEF":
        m = DEF_RX.match(s)
        if m:
            return True, {**base, "rule": rule, "readings": 1, "ir": [{"mod": "DEF", "term": m.group("term").strip("\" "), "body": m.group("body")}]}
    if mod in ("ENUM", "EFFECTIVE", "EXEMPT", "PURPOSE") and not pre.strip():
        return True, {**base, "rule": rule, "readings": 1, "ir": [{"mod": mod, "subj": None, "obj": None, "verb": verb,
                                                                   "conds": [], "excs": [], "args": [], "deleg": deleg}]}
    # 술어 어간 어절이 앞부분 끝에 남아 있으면 떼어 낸다 (정규식이 v 로 이미 가져감)
    words = pre.split()
    if len(words) > 60:
        return False, {**base, "rule": rule, "reason": "tooLong", "words": len(words)}
    lattice = [tags(w) for w in words]
    chart, n = earley(lattice, "S")
    if not parsed(chart, "S", n):
        best = furthest(chart, n)  # 실패 위치: 가장 길게 파싱된 접두사 끝
        return False, {**base, "rule": rule, "mod": mod, "reason": "grammar",
                       "at": words[best] if best < len(words) else "", "tags": sorted(t for t, _ in lattice[best]) if best < len(words) else []}
    vals = evaluate(chart, "S", n)
    irs, seen = [], set()
    for cost, elems in vals:
        ir = ir_from_elems(elems, mod, verb, deleg)
        ir["cost"] = cost
        key = repr(sorted((k, v) for k, v in ir.items() if k not in ("n", "cost")))
        if key not in seen:
            seen.add(key); irs.append(ir)
    if not irs:
        return False, {**base, "rule": rule, "reason": "semantics"}
    best = irs[0]["cost"]
    readings = [r for r in irs if r["cost"] == best]
    alts = [r for r in irs if r["cost"] != best]
    return True, {**base, "rule": rule, "mod": mod, "readings": len(readings), "ir": readings, "alt": alts}

def rank(irs):
    """해석들을 결정적으로 정렬 (재현성을 위한 순서일 뿐, 하나를 고르지 않는다).
    최소 부착 원리: 문장 최상위 요소가 적은 파스 먼저, 그다음 주어가 있는 것."""
    return sorted(irs, key=lambda r: (r.get("n", 0), r.get("subj") is None, repr(r)))

def analyze_item(text):
    """호·목: 보통 명사구나 조건. 문장이면 문장으로."""
    s = clean(text)
    if not s:
        return True, {"rule": "empty", "readings": 1, "ir": []}
    if lex_pred(lex_refs(s)[0]) is not None and re.search(r"(?:다|것)\.?$", s):
        return analyze_clause(s.rstrip("."), {})
    s2, refs, aliases, excl, incl, other = lex_refs(s.rstrip(".;, "))
    words = s2.split()
    if not words:
        return True, {"rule": "refOnly", "readings": 1, "ir": [{"mod": "ITEM", "np": "", "refs": refs}], "refs": refs}
    if len(words) > 60:
        return False, {"reason": "tooLong", "refs": refs}
    lattice = [tags(w) for w in words]
    chart, n = earley(lattice, "ITEM")
    if not parsed(chart, "ITEM", n):
        return False, {"reason": "itemGrammar", "refs": refs, "at": words[furthest(chart, n)] if furthest(chart, n) < n else ""}
    vals = evaluate(chart, "ITEM", n)
    best = vals[0][0] if vals else 0
    irs = []
    for c, v in vals:
        if c != best:
            continue
        kind, x = v
        if kind == "item_np":
            irs.append({"mod": "ITEM", "np": np_str(x)})
        elif kind == "item_cond":
            irs.append({"mod": "ITEM", "cond": np_str(x[1])})
        else:
            irs.append({"mod": "ITEM", "elems": [arg_text(e[1]) if isinstance(e, tuple) and len(e) == 2 else str(e) for e in x]})
    uniq = {repr(sorted(i.items())): i for i in irs}
    if not uniq:
        return False, {"reason": "semantics", "refs": refs}
    return True, {"rule": "item", "readings": len(uniq), "ir": rank(list(uniq.values())), "refs": refs}

def analyze_text(text, article=False):
    """조·항 본문 → 문장별 결과 리스트. 각 문장은 본문/단서로 나뉘고 절로 나뉜다."""
    out = []
    t = clean(text, article)
    if not t or re.fullmatch(r"삭제\s*", t):
        return out
    for si, sent in enumerate(sentences(t)):
        role = "main"
        m = PROVISO.match(sent)
        if m:
            role = "proviso"; sent = sent[m.end():]
        for ci, cl in enumerate(clauses(sent)):
            ok, res = analyze_clause(cl, {})
            res.update({"sent": si, "clause": ci, "role": role, "text": cl, "ok": ok})
            out.append(res)
    return out

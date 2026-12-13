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
import importlib.machinery, importlib.util, os, re, subprocess, sys, sysconfig
from collections import defaultdict, Counter
from functools import lru_cache
import karith, knorm

# ================================================================ 1. clean
# 개정 표지. 행정규칙 원문은 글자 사이를 띄우기도 한다: "<삭 제 2019. 1. 1.>", "<개 정>" (#6)
AMEND = re.compile(r"[<〈＜][ \t]*(?:개[ \t]*정|신[ \t]*설|삭[ \t]*제|전[ \t]*문[ \t]*개[ \t]*정|전[ \t]*부[ \t]*개[ \t]*정|일[ \t]*부[ \t]*개[ \t]*정|타[ \t]*법[ \t]*개[ \t]*정"
                   r"|본[ \t]*조[ \t]*신[ \t]*설|제[ \t]*목[ \t]*개[ \t]*정|종[ \t]*전)[^>〉＞<〈＜]*[>〉＞]")
# 원문에 남은 HTML 태그: 수식·표 그림 <img …></img>, 짝 잃은 </img>, 그 밖의 영문 태그 (#6)
IMG_TAG = re.compile(r"<img\b[^>]*>(?:\s*</img>)?|</img\s*>", re.I)
# 그 밖의 태그는 알려진 HTML 태그 이름만 지운다. "<x>" 같은 기호·변수 표기를 조용히 지우지 않기 위해서다 (#30 리뷰)
HTML_TAG = re.compile(r"</?(?:br|p|div|span|table|thead|tbody|tr|td|th|sup|sub|font|b|i|u|a|strong|em|center|hr|col|colgroup|caption"
                      r"|li|ul|ol|h[1-6]|blockquote|pre|nobr|small|s|strike|ins|del"
                      r"|(?:[ovw]|st1):[A-Za-z]+)\b(?:\s[^<>]*)?/?>", re.I)  # Office 네임스페이스 o:·v:·w: 의 모든 태그 이름과 스마트태그 접두어 st1:. 말뭉치에서 본 것은 o:p, v:stroke, w:wrap 등과 스마트태그 st1:time·st1:address (#57, #58 서버 집계).
# 일반형 [A-Za-z]+:[A-Za-z]+ 로 넓히지 않는 것은 본문의 기호 표기 <x:y> 를 지우지 않기 위해서다. 새 네임스페이스는 말뭉치에서 확인한 뒤 더한다
# 다음 항목 번호 "(1) …", "(가) …" 는 붙이지 않는다: 말뭉치에서 붙인 1,007곳 중 778곳이 항목 번호였다 (#58 서버 집계). 한 글자 음절은 가~힣 전체, 숫자는 세 자리까지 제외한다
FORMULA_PAREN = re.compile(r"\[수식\]\s+\((?![0-9]{1,3}\)|[가-힣ⅰ-ⅻⅠ-Ⅻ]\))")
# style·script 는 태그만 지우면 안의 CSS·JS 가 본문에 남으므로 내용째 지운다 (#30 리뷰)
STYLE_TAG = re.compile(r"<(style|script)\b[^>]*>.*?</\1\s*>", re.I | re.S)
FORMULA_ONLY = re.compile(r"\s*(?:\[수식\]\s*)+[.。,、]?\s*")
BRACKET = re.compile(r"\[(?:본조신설|전문개정|전부개정|일부개정|타법개정|제목개정|종전|시행일|법률|대통령령|헌법불합치|단순위헌|한정위헌)[^\]]*\]")
HEAD = re.compile(r"^\s*제\s*\d+\s*조(?:\s*의\s*\d+)?\s*(?:\([^)]*\)\s*|(?=[①-㊿])|$)")
HEAD_BARE = re.compile(r"^\s*제\s*\d+\s*조(?:\s*의\s*\d+)?\s+")  # 조문내용 첫머리의 제목 없는 "제3조 "
PARA_NO = re.compile(r"^\s*[①-⑳㉑-㉟㊱-㊿]\s*")
ITEM_NO = re.compile(r"^\s*\d+(?:의\d+)?\.\s*")
MOK_NO = re.compile(r"^\s*[가-하]\.\s*")
_CLEAN_TRANS = str.maketrans({"ㆍ": "·", "“": '"', "”": '"', "‘": "'", "’": "'"})

def clean(s, article=False):
    """article=True: 조문내용(맨 앞이 항상 조 머리말). 그 밖의 단위는 맨 앞 '제N조'가 인용일 수 있어 제목 있는 머리말만 뗀다."""
    if not s:
        return ""
    if "<" in s:
        s = STYLE_TAG.sub(" ", s)
        s = IMG_TAG.sub(" [수식] ", s)
        s = HTML_TAG.sub(" ", s)
        # 그림 바로 뒤 괄호 설명은 붙여 둔다: '[수식](이 상품은 …)이' (원인 이슈 #57). 태그를 지운 뒤에 붙여야
        # '<img…></img><o:p></o:p>(설명)' 처럼 사이에 낀 태그가 남긴 공백도 넘는다. '[수식]' 은 IMG_TAG 가 만들므로
        # '<' 가 있는 본문에만 적용한다(compiler/lexer.py 도 같음). 그래서 '<' 가 없는 본문의 글자 '[수식] (' 은 그대로이고,
        # 태그가 하나라도 있는 본문에서는 원문 글자 '[수식] (' 도 붙는다(시험으로 고정)
        s = FORMULA_PAREN.sub("[수식](", s)
    s = AMEND.sub("", s)
    s = BRACKET.sub("", s)
    s = HEAD.sub("", s, count=1)
    if article:
        s = HEAD_BARE.sub("", s, count=1)
    s = PARA_NO.sub("", s, count=1)
    s = ITEM_NO.sub("", s, count=1)
    s = MOK_NO.sub("", s, count=1)
    s = s.translate(_CLEAN_TRANS)
    return " ".join(s.split())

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
_REF_JOSA_RX = re.compile(r"⟧\s+(?=[에의을를은는이가와과로으도만부까])")

def lex_refs(s, arith=None):
    """인용·괄호를 토큰으로. 반환: (치환된 문장, refs, aliases, paren_excl, paren_incl, paren_other)
    arith 에 리스트를 주면 산술 괄호 '(A － B + C)' 는 지우지 않고 앞 어절에 붙은 토큰 ⟦Ek⟧ 로 남기고
    본문을 arith[k] 에 넣는다 (안쪽 괄호부터라 바깥 식의 본문에는 안쪽 토큰이 들어 있다)."""
    if "이하" in s and "(" in s:
        aliases = [m.group(1).strip() for m in ALIAS_RX.finditer(s)]
        if aliases:
            s = ALIAS_RX.sub("", s)
    else:
        aliases = []
    excl, incl, other = [], [], []
    if "(" in s:
        def par(m):
            body = m.group(1).strip()
            if EXCL_RX.search(body):
                excl.append(EXCL_RX.sub("", body).strip()); return ""
            if INCL_RX.search(body):
                incl.append(INCL_RX.sub("", body).strip()); return ""
            if arith is not None and karith.is_arith(body):
                arith.append(body); return f"⟦E{len(arith)-1}⟧"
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
    s = CITE_RX.sub(rep, s)
    if refs:
        s = _REF_JOSA_RX.sub("⟧", s)
    s = " ".join(s.split())
    return s, refs, aliases, excl, incl, other


def arith_of(raw, lexed, arith):
    """절의 산술: 괄호 식(arith), 말로 된 식, 상자 계산식. 없으면 {} (IR 키를 늘리지 않는다)."""
    out = {}
    exprs, wrap = [], not karith.has_table(raw)
    for b in arith:
        exprs.append(karith.parse_expr(b, exprs, wrap))
    if exprs:
        out["paren_arith"] = [{"text": b, "expr": e, "reason": why} for b, (e, why) in zip(arith, exprs)]
    calc = karith.phrases(lexed, exprs)
    if calc:
        out["calc"] = calc
    fs = karith.formulas(raw) if "┌" in raw else []
    if fs:
        out["formulas"] = fs
    return out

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
    # 의존명사 '것' + 지정사 '이어야 한다' (#199): '것'을 술어 동사 어간으로 먹지 않고 앞 명사구 핵으로 남긴다
    ("obl_thing",  r"(?<=것)(?P<v>이)어야\s*한다$", "OBL", "의무(지정사 것): …것이어야 한다"),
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
    # '…경우에도 또한 같다'의 '또한'은 술어를 꾸미는 부사다. 접속어(CONJW)로 남기면 앞부분이 접속어로 끝나 늘 문법 실패였다(#192).
    # '또한'을 술어 규칙이 먹어 '…경우에도 같다'와 같은 IR 이 되게 한다. 앞부분이 '또한'으로 끝나는 문장만 바뀌고, 그런 문장은 이전에 파싱되지 않았다
    ("same_also",  r"또한\s+(?P<v>같)다$", "DECL", "…에도 또한 같다"),
    ("decl",       V + r"(?:한다|된다|진다|있다|없다|이다|본다|둔다|따른다|갖는다|가진다|받는다|잃는다|든다|된다|른다|친다|낸다|다)$", "DECL", "서술(구성·효과)"),
]
PRED_RX = [(n, re.compile(r"\s*" + rx), mod, desc) for n, rx, mod, desc in PRED_RULES]
_PRED_JOSA_RESTORE_RX = re.compile(r"\s*(을|를|으로|로|에)(?=\s)")

def lex_pred(clause):
    """문장 끝 술어를 잘라낸다. 반환 (규칙명, 양상, 앞부분, 동사 어간, 위임 형식) 또는 None"""
    c = clause.rstrip(" .")
    if not c or c[-1] != "다":
        return None
    for name, rx, mod, _ in PRED_RX:
        m = rx.search(c)
        if not m:
            continue
        pre = c[: m.start()]
        mm = _PRED_JOSA_RESTORE_RX.match(c, m.start())
        if mm and pre and not pre.endswith(" "):
            pre += mm.group(1)  # 술어 규칙이 먹은 조사를 앞 어절에 되돌린다: "1명을 둔다" → 목적어 "1명"
        v = (m.groupdict().get("v") or "").strip()
        deleg = m.groupdict().get("deleg")
        verb = v if v else ""
        if name == "def":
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
         "전까지", "이후에", "동안", "동안에", "사이에", "범위에서", "범위에서는", "한하여", "한정하여", "비추어", "불과하고",
         "대해서는", "대하여는", "관하여는", "관해서는", "의하여는", "따라서는", "있어서는", "있어서"}
ADVW = {"즉시", "미리", "지체", "함께", "별도로", "따로", "직접", "다시", "각각", "모두", "같이", "매년", "매월", "매일",
        "지체없이", "지체 없이", "반드시", "우선", "우선적으로", "최대한", "성실히", "공정하게", "신속히", "신속하게", "또한",
        "다만", "다시", "이미", "계속", "계속하여", "특히", "항상", "수시로", "정기적으로", "적극", "적극적으로", "서로", "상호"}
DETW = {"그", "이", "각", "해당", "모든", "어느", "다음", "당해", "동", "본", "매", "전", "위", "아래", "같은", "다른", "기타"}
ADNW = {"따른", "의한", "관한", "대한", "위한", "해당하는", "규정된", "정하는", "정한", "새로운", "필요한", "일정한", "적합한", "정당한", "상당한", "현저한", "중대한"}
CONV_TAIL = re.compile(r"(?:하여|되어|하여서|하고서|되고|하고|여|어|아|여서|어서|아서|으며|하며|하면서|면서|게|도록|하게|이고|이며)$")
ADN_TAIL = re.compile(r"(?:하는|되는|있는|없는|받는|않는|하지\s*않은|아니한|아니하는|한|된|할|될|인|던|었던|였던|았던)$")

VERB_END = set("하되있없받않같많높낮좋넓좁얻잃맞갖")
# 받침 있는 동사·형용사 어간 + '은' = 관형형 (#191). 법령 명사의 끝 글자로 거의 오지 않는 어간 끝 글자
VERB_END |= set("찾넣놓읽붙맡끊쌓앉늦짧얕낡젊늙깊굵붉맑밝옳싫씻닦맺찍밟잦얇묶넘")
# 명사 끝 글자와 겹치는 어간은 어절 전체가 이 꼴일 때만 관형형으로 본다 (#191)
ADN_EUN_EXACT = frozenset(("적은", "입은", "남은", "작은", "심은", "잡은", "묻은", "검은", "닫은", "믿은", "얹은", "갚은", "업은", "담은", "젖은", "죽은"))
PARTICLES = (("에서는", "DAT"), ("에게는", "DAT"), ("으로는", "INS"), ("에서도", "DAT"), ("으로부터", "DAT"),
             ("로부터", "DAT"), ("에게서", "DAT"), ("으로서", "INS"), ("으로써", "INS"), ("든지", "TOP"), ("이든지", "TOP"),
             ("에게", "DAT"), ("에서", "DAT"), ("까지", "DAT"), ("부터", "DAT"), ("에는", "DAT"), ("에도", "DAT"),
             ("에만", "DAT"), ("으로", "INS"), ("로서", "INS"), ("로써", "INS"), ("로는", "INS"), ("이나", "CONJNO"),
             ("이든", "CONJNO"), ("의", "GEN"), ("을", "OBJ"), ("를", "OBJ"), ("은", "TOP"), ("는", "TOP"), ("도", "TOP"),
             ("만", "TOP"), ("이", "NOM"), ("가", "NOM"), ("에", "DAT"), ("로", "INS"), ("와", "CONJN"), ("과", "CONJN"),
             ("나", "CONJNO"))
AMBIG_SUF = {"이", "가", "과", "와", "도", "만", "로", "의"}
NOUN_NA = {"하나", "어느하나"}  # '나'로 끝나는 명사는 드물다: 목록에 있는 것만 명사로도 본다
# '이와'는 앞 항목을 가리키는 지시어('이와 같은·유사한·관련된')로만 본다. '이'(명사) + '와'(접속)로 자르면
# 'A 또는 이와 유사한 B'가 '((A 또는 이) 및 유사한 B)'로도 읽힌다 (#71). 이 표의 낱말은 N 하나로만 태깅된다
NOUN_NA = NOUN_NA | {"이와"}
# CONJN = 와/과/하고 (그리고), CONJNO = 나/이나/이든 (또는): 연결 조사가 '및'인지 '또는'인지가 의미를 가른다  # 명사 끝 글자이기도 한 조사
_ADNW_EXACT = frozenset(("한", "할", "된", "될", "인", "하는", "되는", "받은", "있는", "없는"))
_CONDW_STRIP_RX = re.compile(r"(?:에는|에도|에만|에|는|에서도)$")
_TAG_CONDV_RX = re.compile(r"(?:하면|되면|있으면|없으면|으면|이면|거든|려면|아니하면|않으면)$")
_TAG_CONVW_RX = re.compile(r"(?:하여|되어|하여서|하고서|하며|하면서|되며|도록|하게|되게|함으로써|하지\s*아니하고"
                           # 어미 '-거나'. '근거나·제거나·자전거나' 는 명사 + '나'. '주거나·수거나' 는 실데이터에서 '주다·부수다' 의 활용이라 어미로 본다 (#303). 명사 '주거' 는 앞말을 보고 _tagged_words 가 가른다 (#343)
                           r"|(?<![선증근퇴제철전검논관구탈과동])거나)$")
_TAG_ADNW_RX = re.compile(r"(?:하려는|되려는|으려는|하는|되는|있는|없는|받는|않는|아니하는|하던|되던|된|될|할|하였던|아니한|않은)$")
# 닫는 따옴표·인용 자리표시 뒤의 '이라는·라는'은 관형형 (#304): '"어린이용"이라는 표시', '「위험」이라는 문구'
_TAG_QUOTE_ADNW_RX = re.compile(r"[\"\u201d\u2019'」』⟩〉》»⟧](?:이라는|라는)$")
_TAG_HAN_RX = re.compile(r"(?:한|인|던)$")
_TAG_CONV_SHORT_RX = re.compile(r"(?:여|어|아|게|고|며)$")

def _compute_tags(w):
    if w in CONJW:
        return (("CONJW", w),)
    if w in NOUN_NA:
        return (("N", w),)
    if w in CONVW:
        return (("CONVW", w),)
    if w in ADVW:
        return (("ADVW", w),)
    if w in _ADNW_EXACT or w in ADN_EUN_EXACT:
        return (("ADNW", w),)
    if w in DETW:
        return (("DET", w),)
    if w in ADNW:
        return (("ADNW", w),)
    if EXCW_RX.search(w):
        return (("EXCW", w),)
    if CONDW_RX.match(w):
        return (("CONDW", _CONDW_STRIP_RX.sub("", w)),)
    if _TAG_CONDV_RX.search(w):
        return (("CONDV", w),)
    if _TAG_CONVW_RX.search(w):
        return (("CONVW", w),)
    if _TAG_ADNW_RX.search(w) or _TAG_QUOTE_ADNW_RX.search(w):
        return (("ADNW", w),)
    out = set()
    for suf, tag in PARTICLES:
        if len(w) > len(suf) and w.endswith(suf):
            stem = w[: -len(suf)]
            if suf in ("은", "는") and stem[-1] in VERB_END and not stem.endswith("⟧"):
                return (("ADNW", w),)  # 받은, 인정하는 …
            if suf == "은" and batchim(stem[-1]) == 0:
                return (("ADNW", w),)  # 받침 없는 음절 뒤 '은'은 관형형뿐: 모은·지은·나은 (#191)
            out.add((tag, stem))
            if suf in AMBIG_SUF:
                out.add(("N", w))
            break
    else:
        last = w[-1]
        if len(w) >= 2 and _TAG_HAN_RX.search(w):
            out |= {("ADNW", w), ("N", w)}     # 제한·권한(명사) / 정한(관형형)
        elif len(w) >= 2 and batchim(last) == 8:
            out |= {("ADNW", w), ("N", w)}     # 받을(관형형) / 법률(명사)
        elif len(w) >= 2 and _TAG_CONV_SHORT_RX.search(w):
            out |= {("CONVW", w), ("N", w)}
        else:
            out.add(("N", w))
    return tuple(sorted(out))

def tags(w):
    """어절 하나의 가능한 (품사, 어간) 집합. 하나로 못 정하면 여러 개 = 격자. 문법이 고른다."""
    return set(_tags_cached(w)[0])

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

# 정수 기호표 + 필수 단말 비트마스크 (최대 고정점: 완성 가능한 규칙은 절대 잘리지 않음이 귀납으로 보장됨)
_TERMS = sorted({x for _, r, _ in GRAMMAR for x in r if x not in NONTERM} | {t for _, t in PARTICLES}
                | {"CONJW", "N", "CONVW", "ADVW", "ADNW", "DET", "EXCW", "CONDW", "CONDV"})
_NONTERMS_SORTED = sorted(NONTERM)
_ALL_SYMS = _TERMS + _NONTERMS_SORTED
_SYM_ID = {s: idx for idx, s in enumerate(_ALL_SYMS)}
_NONTERM_MASK = 0
_NULLABLE_MASK = 0
for _nt in NONTERM:
    _NONTERM_MASK |= 1 << _SYM_ID[_nt]
    if _nt in NULLABLE:
        _NULLABLE_MASK |= 1 << _SYM_ID[_nt]

_ALL_TERM_MASK = (1 << len(_TERMS)) - 1
_SYM_REQ = {s: (0 if s in NULLABLE else (_ALL_TERM_MASK if s in NONTERM else (1 << _SYM_ID[s]))) for s in _ALL_SYMS}
_changed = True
while _changed:
    _changed = False
    for _nt in _NONTERMS_SORTED:
        if _nt in NULLABLE:
            _nm = 0
        else:
            _nm = _ALL_TERM_MASK
            for _ri in BY_LHS[_nt]:
                _rm = 0
                for _x in GRAMMAR[_ri][1]:
                    _rm |= _SYM_REQ[_x]
                _nm &= _rm
        if _nm != _SYM_REQ[_nt]:
            _SYM_REQ[_nt] = _nm
            _changed = True
_RULE_REQ_MASK = []
for _l, _r, _ in GRAMMAR:
    _rm = 0
    for _x in _r:
        _rm |= _SYM_REQ[_x]
    _RULE_REQ_MASK.append(_rm)

@lru_cache(maxsize=65536)
def _tags_cached(w):
    tp = _compute_tags(w)
    ip = tuple((_SYM_ID[tag], stem) for tag, stem in tp)
    return tp, ip

def _load_c_fast():
    here = os.path.dirname(os.path.abspath(__file__))
    c_src = os.path.join(here, "_ksem_fast.c")
    if not os.path.exists(c_src):
        return None
    ext_suf = sysconfig.get_config_var("EXT_SUFFIX") or ".so"
    so_path = os.path.join(here, f"_ksem_fast{ext_suf}")
    src_mtime = os.path.getmtime(c_src)
    chosen = so_path if (os.path.exists(so_path) and os.path.getmtime(so_path) >= src_mtime) else None
    if chosen is None:
        inc = sysconfig.get_path("include") or ""
        if inc and os.path.exists(os.path.join(inc, "Python.h")):
            tmp_so = f"{so_path}.{os.getpid()}.tmp"
            try:
                subprocess.run(
                    ["gcc", "-O3", "-fPIC", "-shared", f"-I{inc}", c_src, "-o", tmp_so],
                    check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=20,
                )
                os.replace(tmp_so, so_path)
                chosen = so_path
            except Exception:
                try:
                    os.unlink(tmp_so)
                except OSError:
                    pass
    if chosen is None:
        return None
    try:
        spec = importlib.util.spec_from_file_location("_ksem_fast", chosen)
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)
        rules_int = [(_SYM_ID[l], tuple(_SYM_ID[x] for x in r)) for l, r, _ in GRAMMAR]
        mod.init_grammar(
            len(_ALL_SYMS), _NONTERM_MASK, _NULLABLE_MASK, rules_int, _RULE_REQ_MASK,
            _SYM_ID["Elems"], _SYM_ID["Args"],
        )
        return mod
    except Exception:
        return None

_C_FAST = _load_c_fast()

def earley(lattice, start):
    """Earley 인식 + 이진화된 역포인터(공유 포리스트, SPPF 와 같은 크기 O(n^3)).
    lattice[i] = {(품사, 어간)}. 반환 (chart, n). 모든 컨테이너는 삽입 순서가 고정된 dict: 결과가 결정적이다."""
    n = len(lattice)
    lat = [sorted(x) for x in lattice]
    pos_masks = [0] * (n + 1)
    for idx in range(n):
        m = 0
        for tag, _ in lat[idx]:
            sid = _SYM_ID.get(tag)
            if sid is not None:
                m |= 1 << sid
        pos_masks[idx] = m
    suf_masks = [0] * (n + 1)
    for idx in range(n - 1, -1, -1):
        suf_masks[idx] = suf_masks[idx + 1] | pos_masks[idx]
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
        avail = suf_masks[k]
        if k == 0:
            for ri in BY_LHS[start]:
                if (_RULE_REQ_MASK[ri] & ~avail) == 0:
                    add(0, (ri, 0, 0), None, agenda)
        else:
            agenda = list(chart[k].keys())
        predicted_here = set()
        completed_here = defaultdict(set)  # lhs → {org} 완성된 것
        i = 0
        while i < len(agenda):
            item = agenda[i]; i += 1
            ri, dot, org = item
            lhs, rhs, _ = GRAMMAR[ri]
            if dot < len(rhs):
                sym = rhs[dot]
                if sym in NONTERM:
                    if sym not in predicted_here:
                        predicted_here.add(sym)
                        for rj in BY_LHS[sym]:
                            if (_RULE_REQ_MASK[rj] & ~avail) == 0:
                                add(k, (rj, 0, k), None, agenda)
                    if sym in NULLABLE or k in completed_here.get(sym, ()):
                        add(k, (ri, dot + 1, org), (k, (sym, k, k)), agenda)
                elif k < n:
                    for tag, stem in lat[k]:
                        if tag == sym:
                            add(k + 1, (ri, dot + 1, org), (k, (sym, k, k + 1, stem)), [])
            else:
                if org not in completed_here[lhs]:
                    completed_here[lhs].add(org)
                    for w in list(waiting[org].get(lhs, ())):
                        wr, wd, wo = w
                        add(k, (wr, wd + 1, wo), (org, (lhs, org, k)), agenda)
    return chart, n

# ================================================================ 7. 의미 (속성 문법, 집합값)
CAP = 8  # 한 노드에서 유지하는 서로 다른 의미값 상한

def np_str(v):
    if isinstance(v, tuple):
        t0 = v[0]
        if t0 == "leaf":
            return v[1]
        if t0 == "of":
            v1 = v[1]
            return f"[{np_str(v1)}]의 {np_str(v[2])}" if isinstance(v1, tuple) and v1[0] in ("and", "or") else f"{np_str(v1)}의 {np_str(v[2])}"
        if t0 in ("and", "or"):
            return "(" + (" 및 " if t0 == "and" else " 또는 ").join(np_str(x) for x in v[1:]) + ")"
        if t0 == "mod":
            return f"{v[1]} {np_str(v[2])}"
    return str(v)

def conj_kind(w):
    return "or" if w in ("또는", "혹은", "이나", "나", "이든") else "and"

def josa(t, k):
    b = batchim(t[-1]) if t else 0
    has = b > 0
    if k == "OBJ":
        return "을" if has else "를"
    if k == "DAT":
        return "에"
    if k == "INS":
        return "으로" if has and b != 8 else "로"
    if k == "NOM":
        return "이" if has else "가"
    if k == "TOP":
        return "은" if has else "는"
    if k == "COM":
        return "과" if has else "와"
    return ""

def arg_text(a):
    if isinstance(a, tuple) and len(a) == 2 and isinstance(a[0], str):
        k, v = a
        if k == "ADV":
            return v
        t = np_str(v)
        return t + josa(t, k)
    return np_str(a)

def _sem_np_head(kids):
    pre, head = kids
    v = ("leaf", head)
    for p in reversed(pre):
        v = ("of", p[1], v) if p[0] == "gen" else ("mod", p[1], v)
    return v

def _make_sem_fn(name):
    if name == "empty":
        return lambda kids: ()
    if name in ("seq", "id", "id_elem"):
        return lambda kids: kids[0] if len(kids) == 1 else tuple(kids)
    if name == "np_head":
        return _sem_np_head
    if name == "np_conj":
        return lambda kids: (conj_kind(kids[1]), kids[0], kids[2])
    if name == "np_conj2":
        return lambda kids: ("and", kids[0], kids[1])
    if name == "np_conj2o":
        return lambda kids: ("or", kids[0], kids[1])
    if name == "pre_gen":
        return lambda kids: kids[0] + (("gen", kids[1]),)
    if name == "pre_rel":
        return lambda kids: kids[0] + (("rel", kids[1]),)
    if name in ("pre_adn", "pre_n"):
        return lambda kids: kids[0] + (("adn", kids[1]),)
    if name == "relcl":
        return lambda kids: (" ".join(arg_text(a) for a in kids[0]) + " " + kids[1]) if kids[0] else kids[1]
    if name == "cons":
        return lambda kids: kids[0] + (kids[1],)
    if name.startswith("arg_"):
        tag = name[4:]
        return lambda kids, _t=tag: (_t, kids[0])
    if name == "adv":
        return lambda kids: ("ADV", (" ".join(arg_text(a) for a in kids[0]) + " " + kids[1]) if kids[0] else kids[1])
    if name in ("adv_elem", "sentence"):
        return lambda kids: kids[0]
    if name in ("advw", "advw_elem"):
        return lambda kids: ("ADV", kids[0])
    if name in ("subj", "nom", "obj", "dat", "ins", "bare", "com"):
        up = name.upper()
        return lambda kids, _u=up: (_u, kids[0])
    if name == "cond":
        return lambda kids: ("COND", kids[0])
    if name == "condv":
        return lambda kids: ("COND", ("leaf", " ".join(arg_text(a) for a in kids[0]) + " " + kids[1]))
    if name == "exc":
        return lambda kids: ("EXC", " ".join(arg_text(a) for a in kids[0]) + " " + kids[1])
    if name.startswith("item_"):
        return lambda kids, _n=name: (_n, kids[0])
    raise KeyError(name)

_SEM_DISPATCH = {s: _make_sem_fn(s) for _, _, s in GRAMMAR}

def apply_sem(name, kids, stems):
    """kids: 자식 의미값 리스트 (단말은 어간 문자열)."""
    fn = _SEM_DISPATCH.get(name)
    if fn is not None:
        return fn(kids)
    return _make_sem_fn(name)(kids)

RULE_COST = defaultdict(int, {"bare": 2, "advw_elem": 1, "subj": 1, "nom": 1, "obj": 1, "dat": 1, "ins": 1, "com": 1, "adv_elem": 1,
                               "id_elem": 1, "arg_B": 1})
_RULE_SEM_FN = [_SEM_DISPATCH[s] for _, _, s in GRAMMAR]
_RULE_COST_RI = [RULE_COST[s] for _, _, s in GRAMMAR]
K = 12  # 노드마다 유지하는 (비용, 의미값) 개수
_EPS_VALS = [(0, ())]

def _sem_op_and_tag(name):
    if name == "empty":
        return 0, None
    if name in ("seq", "id", "id_elem", "adv_elem", "sentence"):
        return 1, None
    if name.startswith("arg_"):
        return 2, sys.intern(name[4:])
    if name in ("advw", "advw_elem"):
        return 2, sys.intern("ADV")
    if name in ("subj", "nom", "obj", "dat", "ins", "bare", "com", "cond"):
        return 2, sys.intern(name.upper())
    if name.startswith("item_"):
        return 2, sys.intern(name)
    if name == "np_conj2":
        return 3, sys.intern("and")
    if name == "np_conj2o":
        return 3, sys.intern("or")
    if name == "cons":
        return 4, None
    if name == "pre_gen":
        return 5, sys.intern("gen")
    if name == "pre_rel":
        return 5, sys.intern("rel")
    if name in ("pre_adn", "pre_n"):
        return 5, sys.intern("adn")
    if name == "np_head":
        return 6, None
    if name == "np_conj":
        return 7, None
    if name == "relcl":
        return 8, None
    if name == "adv":
        return 9, None
    if name == "condv":
        return 10, None
    if name == "exc":
        return 11, None
    return 12, None

if _C_FAST is not None and hasattr(_C_FAST, "init_sem"):
    _ops_tags = [_sem_op_and_tag(s) for _, _, s in GRAMMAR]
    _C_FAST.init_sem(
        K,
        _RULE_COST_RI,
        [op for op, _ in _ops_tags],
        [tg for _, tg in _ops_tags],
        _RULE_SEM_FN,
    )

def _note_drop(dn, c):
    """노드에서 버린 후보의 비용 c 를 기록한다. dn[0] = 그 노드에서 버린 후보 비용의 최솟값(없으면 None)."""
    if dn[0] is None or c < dn[0]:
        dn[0] = c

def _best_truncated(root, root_vals, drops, sym_edges, item_edges, inside):
    """루트의 최소 비용 읽기 집합이 K-최선 절단 때문에 빠졌을 수 있는가 (#245).

    규칙 비용이 모두 0 이상이므로, 노드 X 에서 비용 d 로 버린 값은 루트에서 비용 d + out(X) 이상인 읽기만 만든다.
    out(X) 는 X 를 품는 바깥 문맥의 최소 비용(바깥 비용)이다. 버린 값마다 d + out(X) 가 루트 최소 비용 m 보다 크면
    최소 비용 읽기(ir)는 모두 남아 있고 잘린 것은 더 비싼 대안(alt)뿐이므로 잘림으로 치지 않는다.
    sym_edges: (기호 노드, 항목 노드 또는 None, 규칙 비용), item_edges: (항목 노드, 앞 항목 또는 None, 자식 기호 또는 None).
    inside: 노드 → 남은 값의 최소 비용(값이 없으면 키가 없음). C 확장(parse_eval)도 같은 규칙으로 계산한다."""
    if not root_vals or not drops:
        return False
    m = root_vals[0][0]
    out = {root: 0}
    changed = True
    while changed:  # 음이 아닌 비용의 DAG: 완화가 더 바뀌지 않을 때까지
        changed = False
        for sk, ik, rc in sym_edges:
            if sk in out and ik is not None:
                v = out[sk] + rc
                if v < out.get(ik, v + 1):
                    out[ik] = v; changed = True
        for ik, pk, ck in item_edges:
            if ik not in out:
                continue
            base = out[ik]
            ci = 0 if ck is None else inside.get(ck)
            pi = 0 if pk is None else inside.get(pk)
            if ci is None or pi is None:
                continue  # 값이 없는 쪽이 있으면 이 갈래로는 루트 읽기가 생기지 않는다
            if pk is not None and base + ci < out.get(pk, base + ci + 1):
                out[pk] = base + ci; changed = True
            if ck is not None and base + pi < out.get(ck, base + pi + 1):
                out[ck] = base + pi; changed = True
    return any(k in out and d + out[k] <= m for k, d in drops.items())

def _select_top_k(out, trunc, sort_ties=True):
    """out: {의미값(불변 튜플/문자열): 최소 비용} (비용 오름차순으로 삽입됨).
    sort_ties=False 인 내부 노드에서 len(out) <= K 이면 모든 원소가 살아남고 부모 노드는 비용만 보므로
    repr 정렬을 생략해도 상위 노드의 집합과 절단 결과가 수학적으로 100% 동일하다."""
    n_out = len(out)
    if n_out == 0:
        return []
    if n_out == 1:
        v, c = next(iter(out.items()))
        return [(c, v)]
    if n_out <= K and not sort_ties:
        return [(c, v) for v, c in out.items()]
    if n_out > K:
        _note_drop(trunc, sorted(out.values())[K])  # 남는 K 개 다음 값이 버린 값 가운데 가장 싸다
    res = []
    cur_c = None
    bucket = []
    for v, c in out.items():
        if cur_c is None:
            cur_c = c
            bucket = [v]
        elif c == cur_c:
            bucket.append(v)
        else:
            if len(bucket) == 1 or (not sort_ties and len(res) + len(bucket) <= K):
                for bv in bucket:
                    res.append((cur_c, bv))
            else:
                bucket.sort(key=repr)
                rem = K - len(res)
                for bv in bucket[:rem]:
                    res.append((cur_c, bv))
            if len(res) >= K:
                return res[:K]
            cur_c = c
            bucket = [v]
    if bucket and len(res) < K:
        if len(bucket) == 1 or (not sort_ties and len(res) + len(bucket) <= K):
            for bv in bucket:
                res.append((cur_c, bv))
        else:
            bucket.sort(key=repr)
            rem = K - len(res)
            for bv in bucket[:rem]:
                res.append((cur_c, bv))
    return res

def _evaluate_dag(sym_nodes, item_nodes):
    """C 확장이 추출한 도달 가능 SPPF DAG 위에서 지연 K-최선 의미값을 계산."""
    memo_sym = [None] * len(sym_nodes)
    memo_item = [None] * len(item_nodes)
    drops, sym_edges, item_edges, inside = {}, [], [], {}

    def sym_vals(sid):
        res = memo_sym[sid]
        if res is not None:
            return res
        memo_sym[sid] = []
        cands = []
        for ri, iid in sym_nodes[sid]:
            rc = _RULE_COST_RI[ri]
            sym_edges.append((("s", sid), None if iid == -1 else ("i", iid), rc))
            iv = _EPS_VALS if iid == -1 else item_vals(iid)
            for idx, (cost, kids) in enumerate(iv):
                cands.append((cost + rc, ri, idx, kids))
        if len(cands) > 1:
            cands.sort()  # (cost+rc, ri, idx) 가 유일하므로 kids 까지 비교하지 않는 순수 C 정렬
        out = {}
        kth = None
        dn = [None]
        for c, ri, _idx, kids in cands:
            if kth is not None and c > kth:
                _note_drop(dn, c)
                break
            try:
                v = _RULE_SEM_FN[ri](kids)
            except (KeyError, IndexError, TypeError):
                continue
            if v not in out:
                out[v] = c
                if len(out) == K and kth is None:
                    kth = c
        res = _select_top_k(out, dn, sort_ties=(sid == 0))
        if dn[0] is not None:
            drops[("s", sid)] = dn[0]
        if res:
            inside[("s", sid)] = min(c for c, _ in res)
        memo_sym[sid] = res
        return res

    def item_vals(iid):
        res = memo_item[iid]
        if res is not None:
            return res
        memo_item[iid] = []
        bps = item_nodes[iid]
        for prev_iid, is_term, cval in bps:
            item_edges.append((("i", iid), None if prev_iid == -1 else ("i", prev_iid), None if is_term else ("s", cval)))
        if len(bps) == 1 and bps[0][0] == -1:
            _, is_term, cval = bps[0]
            if is_term:
                res = [(0, (cval,))]
            else:
                res = [(cc, (cv,)) for cc, cv in sym_vals(cval)]
            if res:
                inside[("i", iid)] = min(c for c, _ in res)
            memo_item[iid] = res
            return res
        cands = []
        seq = 0
        for prev_iid, is_term, cval in bps:
            prev = _EPS_VALS if prev_iid == -1 else item_vals(prev_iid)
            if not prev:
                continue
            cvs = [(0, cval)] if is_term else sym_vals(cval)
            for pc, pk in prev:
                for cc, cv in cvs:
                    cands.append((pc + cc, seq, pk, cv))
                    seq += 1
        if len(cands) > 1:
            cands.sort()  # (pc+cc, seq) 가 유일하므로 순수 C 안정 정렬
        out = {}
        kth = None
        dn = [None]
        for c, _seq, pk, cv in cands:
            if kth is not None and c > kth:
                _note_drop(dn, c)
                break
            t = pk + (cv,)
            if t not in out:
                out[t] = c
                if len(out) == K and kth is None:
                    kth = c
        res = _select_top_k(out, dn, sort_ties=False)
        if dn[0] is not None:
            drops[("i", iid)] = dn[0]
        if res:
            inside[("i", iid)] = min(c for c, _ in res)
        memo_item[iid] = res
        return res

    vals = sym_vals(0)
    return vals, _best_truncated(("s", 0), vals, drops, sym_edges, item_edges, inside)

def evaluate(chart, start, n):
    return evaluate_ex(chart, start, n)[0]

def evaluate_ex(chart, start, n):
    """포리스트 위에서 속성(의미값)을 계산. 각 노드에서 비용이 낮은 K 개를 결정적 순서로 유지.
    비용 = 문장 최상위에 따로 떨어진 요소 수 (최소 부착 원리). 같은 최소 비용의 서로 다른 IR = 진짜 모호성.
    반환 (값 목록, 잘렸는가): 어느 노드에서 버린 값이 최소 비용 읽기를 바꿀 수 있으면 True (readings_truncated).
    더 비싼 대안만 버렸으면 False (_best_truncated, #245)."""
    memo_sym, memo_item = {}, {}
    drops, sym_edges, item_edges, inside = {}, [], [], {}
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
            rc = _RULE_COST_RI[ri]
            sym_edges.append((("s",) + key, ("i", item, j), rc))
            for idx, (cost, kids) in enumerate(item_vals(item, j)):
                cands.append((cost + rc, ri, idx, kids))
        if len(cands) > 1:
            cands.sort()
        out = {}
        kth = None
        dn = [None]
        for c, ri, _idx, kids in cands:
            if kth is not None and c > kth:
                _note_drop(dn, c)
                break
            try:
                v = _RULE_SEM_FN[ri](kids)
            except (KeyError, IndexError, TypeError):
                continue
            if v not in out:
                out[v] = c
                if len(out) == K and kth is None:
                    kth = c
        res = _select_top_k(out, dn, sort_ties=(sym == start and i == 0 and j == n))
        if dn[0] is not None:
            drops[("s",) + key] = dn[0]
        if res:
            inside[("s",) + key] = min(c for c, _ in res)
        memo_sym[key] = res
        return res
    def item_vals(item, k):
        key = (item, k)
        if key in memo_item:
            return memo_item[key]
        memo_item[key] = []
        ri, dot, org = item
        if dot == 0:
            res = _EPS_VALS if k == org else []
            if res:
                inside[("i",) + key] = 0
            memo_item[key] = res
            return res
        bps = chart[k][item]
        for (m, child) in bps:
            item_edges.append((("i",) + key, ("i", (ri, dot - 1, org), m), None if len(child) == 4 else ("s",) + tuple(child)))
        if dot == 1 and len(bps) == 1:
            m, child = next(iter(bps))
            if m == org:
                inside[("i", (ri, 0, org), org)] = 0  # 앞 항목은 빈 항목: item_vals 를 부르지 않으므로 여기서 적는다
                if len(child) == 4:
                    res = [(0, (child[3],))]
                else:
                    res = [(cc, (cv,)) for cc, cv in sym_vals(*child)]
                if res:
                    inside[("i",) + key] = min(c for c, _ in res)
                memo_item[key] = res
                return res
        cands = []
        seq = 0
        for (m, child) in bps:
            prev = item_vals((ri, dot - 1, org), m)
            if not prev:
                continue
            cvs = [(0, child[3])] if len(child) == 4 else sym_vals(*child)
            for pc, pk in prev:
                for cc, cv in cvs:
                    cands.append((pc + cc, seq, pk, cv))
                    seq += 1
        if len(cands) > 1:
            cands.sort()
        out = {}
        kth = None
        dn = [None]
        for c, _seq, pk, cv in cands:
            if kth is not None and c > kth:
                _note_drop(dn, c)
                break
            t = pk + (cv,)
            if t not in out:
                out[t] = c
                if len(out) == K and kth is None:
                    kth = c
        res = _select_top_k(out, dn, sort_ties=False)
        if dn[0] is not None:
            drops[("i",) + key] = dn[0]
        if res:
            inside[("i",) + key] = min(c for c, _ in res)
        memo_item[key] = res
        return res
    vals = sym_vals(start, 0, n)
    return vals, _best_truncated(("s", start, 0, n), vals, drops, sym_edges, item_edges, inside)

def parsed(chart, start, n):
    return any(GRAMMAR[ri][0] == start and dot == len(GRAMMAR[ri][1]) and org == 0 for (ri, dot, org) in chart[n])

def furthest(chart, n):
    for k in range(n, -1, -1):
        if any(GRAMMAR[ri][0] in ("Elems", "Args") and org == 0 for (ri, dot, org) in chart[k] if dot == len(GRAMMAR[ri][1])):
            return k
    return 0

@lru_cache(maxsize=4096)
def _noun_too(w):
    """표(knorm)의 명사 목록에 있는 어절: 원래 품사에 명사를 더한다 (#273)."""
    tp = tuple(sorted(set(_compute_tags(w)) | {("N", w)}))
    return tp, tuple((_SYM_ID[tag], stem) for tag, stem in tp)


_JUGEO = ((("CONJNO", "주거"),), ((_SYM_ID["CONJNO"], "주거"),))


def _is_jugeo_noun(words: list[str], i: int) -> bool:
    """i 번째 어절 '주거나' 가 명사 '주거' + '나' 인가 (#343). 어절만 보면 '주다' 의 활용과 같아 앞말로 가른다.
    관형격 '의'나 관형사 바로 뒤('타인의 주거나', '그 주거나')이거나, 용언이 아닌 말에 이어진 '또는' 뒤('물건 또는 주거나 그 밖의 장소')이면 명사다.
    '받거나 또는 주거나' 처럼 용언끼리 이어지면 '주다' 로 둔다."""
    if i == 0 or words[i] != "주거나":
        return False
    if words[i - 1] == "또는":
        return i >= 2 and all(t != "CONVW" for t, _ in _tags_cached(words[i - 2].rstrip(","))[0])
    return any(t in ("GEN", "DET") for t, _ in _tags_cached(words[i - 1])[0])


def _tagged_words(words, nouns=frozenset()):
    """어절 목록 → 어절마다 (품사 후보, 기호 번호로 바꾼 후보)."""
    return [_JUGEO if _is_jugeo_noun(words, i) else _noun_too(w) if w in nouns else _tags_cached(w) for i, w in enumerate(words)]


def _parse_words(words, start, nouns=frozenset()):
    """어절 목록 → (ok, vals_or_best_k, trunc). C 확장이 있고 길이 한도(63) 이내면 C 확장으로, 아니면 파이썬 Earley 로."""
    tagged = _tagged_words(words, nouns)
    if _C_FAST is not None and len(words) < 64:
        lat_ids = [ids for _, ids in tagged]
        if hasattr(_C_FAST, "parse_eval"):
            return _C_FAST.parse_eval(lat_ids, _SYM_ID[start])
        ok, k_or_n, sym_nodes, item_nodes = _C_FAST.parse_dag(lat_ids, _SYM_ID[start])
        if not ok:
            return False, k_or_n, False
        vals, trunc = _evaluate_dag(sym_nodes, item_nodes)
        return True, vals, trunc
    lattice = [tp for tp, _ in tagged]
    chart, n = earley(lattice, start)
    if not parsed(chart, start, n):
        return False, furthest(chart, n), False
    vals, trunc = evaluate_ex(chart, start, n)
    return True, vals, trunc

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
_ITEM_END_RX = re.compile(r"(?:다|것)\.?$")
_DELETED_ONLY_RX = re.compile(r"삭제\s*")

_PRED_NOUN_RX = re.compile(r"[가-힣ㆍ·]{2,}$")
_PRED_STEM_RX = re.compile(r"[가-힣ㆍ·]{2,}(?:하|되)?$")
# '자'로 끝나는 명사는 대체로 인칭('제출자·기증자')이지만, '투자·출자·융자·증자·감자'는 서술 명사다 (#308)
_NOT_PRED_NOUN_RX = re.compile(r"^(?!(?:[가-힣ㆍ·]+[ㆍ·])?(?:투자|출자|융자|증자|감자)$).*(?:경우|때|것|등|자)$")


def _pred_coord(words, verb):
    """술어를 떼고 남은 앞부분이 '취소 또는' 으로 끝나면 서술 명사를 술어에 붙인다: '허가를' + '취소 또는 정지'.
    앞부분이 접속어로 끝나는 절은 문법에 받을 규칙이 없어 모두 실패한다. 그래서 이미 읽히는 문장은 여기서 바뀌지 않는다.
    둘로 나누지 않는다: '취소 또는 정지하여야 한다' 는 둘 다 하라는 뜻이 아니다."""
    if len(words) < 2 or words[-1] not in ("또는", "및", "혹은") or not _PRED_STEM_RX.match(verb or ""):
        return words, verb
    def noun(w):
        return _PRED_NOUN_RX.match(w) and not _NOT_PRED_NOUN_RX.search(w) and ("N", w) in _tags_cached(w)[0]
    i = len(words) - 2
    if not noun(words[i]):
        return words, verb
    while i and words[i - 1][-1] == "," and noun(words[i - 1][:-1]):   # '구축, 운영 및 관리하여야'
        i -= 1
    if i and any(t == "GEN" for t, _ in _tags_cached(words[i - 1])[0]):   # '허가의 취소 또는 정지할 수 있다': 명사가 관형어에 걸려 술어가 아니다
        return words, verb
    return words[:i], " ".join(words[i:]) + " " + verb


def analyze_clause(clause, ctx):
    """절 하나 → (ok, 결과). 결과는 IR 또는 실패 사유."""
    arith = []
    s, refs, aliases, excl, incl, other = lex_refs(clause, arith)
    base = {"refs": refs, "aliases": aliases, "paren_excl": excl, "paren_incl": incl, **arith_of(clause, s, arith)}
    p = lex_pred(s)
    if p is None:
        sp = s.split()
        tail = sp[-1] if sp else ""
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
    words, verb = _pred_coord(pre.split(), verb)
    if len(words) > 60:
        return False, {**base, "rule": rule, "reason": "tooLong", "words": len(words)}
    ok_p, vals_or_best, trunc = _parse_words(words, "S", ctx.get("nouns", frozenset()))
    if not ok_p:
        best = vals_or_best  # 실패 위치: 가장 길게 파싱된 접두사 끝
        at = () if best >= len(words) else _JUGEO[0] if _is_jugeo_noun(words, best) else _tags_cached(words[best])[0]
        return False, {**base, "rule": rule, "mod": mod, "reason": "grammar",
                       "at": words[best] if best < len(words) else "",
                       "tags": sorted(t for t, _ in at)}
    irs, seen = [], set()
    for cost, elems in vals_or_best:
        ir = ir_from_elems(elems, mod, verb, deleg)
        ir["cost"] = cost
        key = (ir["mod"], ir["subj"], ir["obj"], ir["verb"], tuple(ir["conds"]), tuple(ir["excs"]), tuple(ir["args"]), ir["deleg"])
        if key not in seen:
            seen.add(key); irs.append(ir)
    if not irs:
        return False, {**base, "rule": rule, "reason": "semantics"}
    best = irs[0]["cost"]
    readings = [r for r in irs if r["cost"] == best]
    alts = [r for r in irs if r["cost"] != best]
    return True, {**base, "rule": rule, "mod": mod, "readings": len(readings), "ir": readings, "alt": alts,
                  "readings_truncated": trunc}

def rank(irs):
    """해석들을 결정적으로 정렬 (재현성을 위한 순서일 뿐, 하나를 고르지 않는다).
    최소 부착 원리: 문장 최상위 요소가 적은 파스 먼저, 그다음 주어가 있는 것."""
    if len(irs) <= 1:
        return list(irs)
    return sorted(irs, key=lambda r: (r.get("n", 0), r.get("subj") is None, repr(r)))

def analyze_item(text):
    """호·목. 읽지 못하면 표기 규칙 표(knorm)로 바로잡아 한 번 더 읽는다 (#273)."""
    s = clean(text)
    ok, res = _analyze_item(s)
    if ok:
        return ok, res
    t, used, ctx = _fixed(s)
    if not used:
        return ok, res
    ok2, res2 = _analyze_item(t, ctx)
    return (True, {**res2, "norm": used}) if ok2 else (ok, res)


def _fixed(s):
    """표를 적용한 글, 쓴 규칙, 다시 읽을 때의 문맥(명사로도 읽을 어절)."""
    t, used = knorm.TABLE.apply(s)
    hit = frozenset(w for w in t.replace(",", " ").split() if w in knorm.TABLE.nouns)
    return t, used + sorted("N:" + w for w in hit), {"nouns": hit}


def _retry(cl, si, role):
    """읽지 못한 절을 표기 규칙 표로 바로잡아 다시 읽는다. 전부 읽혔을 때만 결과를 준다 (#273).
    바로잡으면 문장이 나뉠 수 있다('…없다．다만, …'). 문장 번호는 그대로 두고 절 번호만 잇는다: 이미 읽힌 문장의 번호를 바꾸지 않는다."""
    t, used, ctx = _fixed(cl)
    if not used:
        return None
    out = []
    for sent in sentences(t):
        r, m = role, PROVISO.match(sent)
        if m:
            r, sent = "proviso", sent[m.end():]
        for c in clauses(sent):
            ok, res = analyze_clause(c, ctx)
            if not ok:
                return None
            res.update({"sent": si, "role": r, "text": c, "ok": True, "norm": used})
            out.append(res)
    return out


def _analyze_item(s, ctx={}):
    """호·목: 보통 명사구나 조건. 문장이면 문장으로. s 는 clean 을 거친 글."""
    if not s:
        return True, {"rule": "empty", "readings": 1, "ir": []}
    if _ITEM_END_RX.search(s) and lex_pred(lex_refs(s)[0]) is not None:
        return analyze_clause(s.rstrip("."), ctx)
    arith = []
    s2, refs, aliases, excl, incl, other = lex_refs(s.rstrip(".;, "), arith)
    ax = arith_of(s, s2, arith)
    words = s2.split()
    if not words:
        return True, {"rule": "refOnly", "readings": 1, "ir": [{"mod": "ITEM", "np": "", "refs": refs}], "refs": refs}
    if len(words) > 60:
        return False, {"reason": "tooLong", "refs": refs, **ax}
    ok_p, vals_or_best, trunc = _parse_words(words, "ITEM", ctx.get("nouns", frozenset()))
    if not ok_p:
        best = vals_or_best
        return False, {"reason": "itemGrammar", "refs": refs, **ax, "at": words[best] if best < len(words) else ""}
    vals = vals_or_best
    best = vals[0][0] if vals else 0
    uniq = {}
    for c, v in vals:
        if c != best:
            continue
        kind, x = v
        if kind == "item_np":
            np_v = np_str(x)
            uk = ("np", np_v)
            if uk not in uniq:
                uniq[uk] = {"mod": "ITEM", "np": np_v}
        elif kind == "item_cond":
            cd_v = np_str(x[1])
            uk = ("cond", cd_v)
            if uk not in uniq:
                uniq[uk] = {"mod": "ITEM", "cond": cd_v}
        else:
            el_v = [arg_text(e[1]) if isinstance(e, tuple) and len(e) == 2 else str(e) for e in x]
            uk = ("elems", tuple(el_v))
            if uk not in uniq:
                uniq[uk] = {"mod": "ITEM", "elems": el_v}
    if not uniq:
        return False, {"reason": "semantics", "refs": refs, **ax}
    return True, {"rule": "item", "readings": len(uniq), "ir": rank(list(uniq.values())), "refs": refs, **ax,
                  "readings_truncated": trunc}

def analyze_text(text, article=False):
    """조·항 본문 → 문장별 결과 리스트. 각 문장은 본문/단서로 나뉘고 절로 나뉜다."""
    out = []
    t = clean(text, article)
    if not t or _DELETED_ONLY_RX.fullmatch(t):
        return out
    for si, sent in enumerate(sentences(t)):
        if FORMULA_ONLY.fullmatch(sent):
            continue  # 그림(수식·표)만 있는 문장: 읽을 문장이 없다
        role = "main"
        m = PROVISO.match(sent)
        if m:
            role = "proviso"; sent = sent[m.end():]
        for ci, cl in enumerate(clauses(sent)):
            ok, res = analyze_clause(cl, {})
            again = None if ok else _retry(cl, si, role)
            if again:
                for k, x in enumerate(again):
                    x["clause"] = ci if k == 0 else 1000 * (ci + 1) + k  # 원래 절 번호와 겹치지 않게
                out += again
                continue
            res.update({"sent": si, "clause": ci, "role": role, "text": cl, "ok": ok})
            out.append(res)
    return out

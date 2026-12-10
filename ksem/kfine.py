"""과태료·벌칙 상한 검사 (결정적, LLM 없음).

조례의 과태료 금액이 상한 이내인지 모든 조례에 대해 확인한다.
상한의 출처 (우선순위):
  1. 조례가 같은 단위에서 인용한 법률 조문에 'N원 이하의 과태료'가 있으면 그 상한
  2. 지방자치법 제156조제2항: 공공시설 부정사용 50만원, 사용료 등 징수를 면한 자 면탈액의 5배
  3. 지방자치법 제34조제1항: 조례 위반 과태료 1천만원
본문 상한과 별표(부과기준) 금액도 대조한다. 벌금·징역을 정한 조례는 법률 위임 인용이 있는지 본다(제28조 단서).
"""
from fractions import Fraction
import re
from collections import defaultdict

UNIT = {"억": 10**8, "천만": 10**7, "백만": 10**6, "십만": 10**5, "만": 10**4, "천": 10**3, "백": 100, "십": 10, "": 1}
_SEG = r"(?:\d[\d,]*(?:\.\d+)?\s*(?:억|천만|백만|십만|만|천|백|십)?)"
AMT = _SEG + r"(?:\s*" + _SEG + r")*"
MONEY = re.compile(r"(?<![\d,.])(" + AMT + r")\s?원")
PART = re.compile(r"(\d[\d,]*(?:\.\d+)?)\s*(억|천만|백만|십만|만|천|백|십)?")

def _subwon(s):
    total = Fraction(0)
    for num, unit in PART.findall(s):
        v = Fraction(num.replace(",", ""))
        total += v * UNIT[unit or ""]
    return total

def won(s):
    """'1천만' → 10000000, '1억 2천 5백만' → 125000000, '1천500만' → 15000000, '2만5천' → 25000"""
    s = (s or "").strip()
    if not s:
        return 0
    total = Fraction(0)
    if "억" in s:
        hi, s = s.split("억", 1)
        total += (_subwon(hi) if hi.strip() else Fraction(1)) * 10**8
    if "만" in s:
        hi, s = s.split("만", 1)
        total += (_subwon(hi) if hi.strip() else Fraction(1)) * 10**4
    if s.strip():
        total += _subwon(s)
    return int(round(total))

def amounts(text):
    return [(won(m.group(1)), m.start(), m.end()) for m in MONEY.finditer(text) if won(m.group(1)) > 0]

CAP_RX = re.compile(r"(" + AMT + r")\s?원\s*이하의\s*과태료")
TIMES_RX = re.compile(r"(\d+)\s*배\s*(?:이내|이하|에\s*상당하는)")
FINE_WORD = re.compile(r"과태료")
CRIM = re.compile(r"(?:징역|금고|벌금)(?:에\s*처한다|형)")

def law_caps(text):
    """법률 조문 본문에서 'N원 이하의 과태료' 상한들."""
    return [won(m.group(1)) for m in CAP_RX.finditer(text)]

UPTO_RX = re.compile(r"(" + AMT + r")\s?원\s*이하")
THRESH_AFTER = re.compile(r"^\s*(?:이상|미만|초과|이하인|인\s*경우|을\s*초과|를\s*초과|까지)")
THRESH_BEFORE = re.compile(r"(?:매출|자산|총액|금액|수입|이익|소득|자본|거래|규모|가액|보증금)[^│\n]{0,12}$")

# 정액 과태료: '1천만원의 과태료를 부과한다' (빈집법 제64조①). 그 금액이 곧 상한이다 (#4)
FIXED_RX = re.compile(r"(" + AMT + r")\s?원의\s*과태료")

def fine_caps(article_text):
    """법률 조문에서 과태료 상한들: 과태료를 정한 문장의 모든 'N원 이하'와 정액 'N원의 과태료'."""
    caps = []
    for sent in re.split(r"(?<=다)\.\s*", article_text):
        if "과태료" in sent:
            caps += [won(m.group(1)) for m in UPTO_RX.finditer(sent)]
            caps += [won(m.group(1)) for m in FIXED_RX.finditer(sent)]
    return caps

_BORDER_RX = re.compile(r"[│┃|]")
# 표 안의 기준 금액 (#4): 비고의 '…경우: 100억원 이하'(구간 상한), '50명(10억원) 이상'(괄호 속 기준).
# 'N만원 이상 M만원 이하' 처럼 과태료 범위의 끝값은 기준이 아니다.
TABLE_UPTO = re.compile(r"^\s*이하(?!의\s*과태료)")
PAREN_THRESH = re.compile(r"^\s*\)\s*(?:이상|미만|초과|이하)")
RANGE_START = re.compile(r"원\s*(?:이상|초과)\s*$")
FINE_LABEL = re.compile(r"과태료(?:\s*금액)?\s*[:：]?\s*$")  # '과태료: 100만원 이하' 는 금액이다 (#37 리뷰)
# 칸 안에서 줄이 바뀌어 아랫줄 같은 칸으로 이어지는 기준 표현 ('1,000억원 │…│초과인 경우')
CONT_RX = re.compile(r"^(?:초과|미만|이상|이하인|인\s*경우)")  # 이상: '100억원 │\n│이상 200억원 미만' (#37 리뷰)

def _cell_text(line, k):
    """표 한 줄의 k번째 칸(테두리 문자로 나눈 조각) 본문."""
    parts = _BORDER_RX.split(line)
    return parts[k].strip() if k < len(parts) else ""

def _next_cell(lines, i, k):
    """i번째 줄 아래로 빈 줄을 건너뛴 다음 줄의 k번째 칸 본문."""
    for j in range(i + 1, len(lines)):
        if not re.fullmatch(r"[\s│┃|]*", lines[j]):
            return _cell_text(lines[j], k) if _BORDER_RX.search(lines[j]) else ""
    return ""

def _prev_cell(lines, i, k):
    """i번째 줄 위로 빈 줄을 건너뛴 앞 줄의 k번째 칸 본문."""
    for j in range(i - 1, -1, -1):
        if not re.fullmatch(r"[\s│┃|]*", lines[j]):
            return _cell_text(lines[j], k) if _BORDER_RX.search(lines[j]) else ""
    return ""

def table_context(table, start, end):
    """금액 앞뒤 문맥. 표 줄이면 같은 칸 안에서 보고, 칸 안에서 금액 뒤가 비었거나 한 글자(줄바꿈으로 잘린 '초')면
    아랫줄 같은 칸이 기준 표현으로 시작할 때만 잇는다."""
    ls = table.rfind("\n", 0, start) + 1
    le = table.find("\n", end)
    le = len(table) if le < 0 else le
    k = len(_BORDER_RX.findall(table[ls:start]))
    if not k and not _BORDER_RX.search(table[end:le]):
        return table[max(0, start - 20):start], table[end:end + 12]
    before = _BORDER_RX.split(table[ls:start])[-1]
    after = _BORDER_RX.split(table[end:le], 1)[0].strip()
    lines, i = table.split("\n"), table.count("\n", 0, start)
    if len(after) <= 1:
        nxt = _next_cell(lines, i, k)
        if CONT_RX.match(after + nxt):
            after = after + nxt
    if not before.strip() and k:
        # 칸 첫머리의 금액: 윗줄 같은 칸이 'N원 이상' 으로 끝나면 과태료 범위의 끝값이다 ('50만원 이상 │ … │100만원 이하')
        prev = _prev_cell(lines, i, k)
        if RANGE_START.search(prev):
            before = prev + " "
        elif re.fullmatch(r"이하", after):
            before = "\0"  # 금액 칸에 'N원 이하' 만 있는 행: 그 행의 과태료 (화물자동차 운수사업법 시행령 별표 5)
    return before, after

# 칸 안에서 줄이 바뀌어 금액과 '원'이 갈린 꼴: '│1000만  │' / (빈 줄) / '│원      │' (건설산업기본법 시행령 별표 7 타목, #39 1번).
# 단위에서 갈린 꼴('│1,000   │' / '│만원    │', 산업안전보건법 시행령 별표 35)도 같다.
# 칸 본문 끝의 금액(뒤에 '원' 없음)과, 아랫줄 같은 칸 첫머리의 낱말 '[단위]원'('원장'·'원칙' 같은 낱말은 아님)을 함께 볼 때만 잇는다.
_CELL_AMT_END = re.compile(r"(?<![\d,.])(" + AMT + r")\s*$")
_CELL_WON_HEAD = re.compile(r"^(억|천만|백만|십만|만|천|백|십)?원(?![가-힣])")

def _split_won_hits(table):
    """칸 안에서 줄이 나뉜 금액의 (금액, 원문 위치). 기준 금액 거르기는 table_fine_hits 와 같다."""
    out = []
    lines = table.split("\n")
    pos = 0
    for i, ln in enumerate(lines):
        starts = [0] + [m.end() for m in _BORDER_RX.finditer(ln)]  # 칸 k 의 줄 안 시작 위치
        for k, cell in enumerate(_BORDER_RX.split(ln)):
            if not k or "원" in cell:
                continue
            m = _CELL_AMT_END.search(cell.rstrip())
            if not m:
                continue
            nxt = _next_cell(lines, i, k)
            h = _CELL_WON_HEAD.match(nxt)
            if not h:
                continue
            before, after = cell[:m.start()], nxt[h.end():].strip()
            if (THRESH_AFTER.match(after) or PAREN_THRESH.match(after) or THRESH_BEFORE.search(before[-20:])
                    or (TABLE_UPTO.match(after) and not FINE_LABEL.search(before))):
                continue
            v = won(m.group(1) + (h.group(1) or ""))
            if v > 0:
                out.append((v, pos + starts[k] + m.start(1)))
        pos += len(ln) + 1
    return out

def table_fine_hits(table):
    """table_fines 와 같되 (금액, 원문 위치) 를 낸다."""
    out = []
    for m in MONEY.finditer(table):
        before, after = table_context(table, m.start(), m.end())
        if (THRESH_AFTER.match(after) or PAREN_THRESH.match(after) or THRESH_BEFORE.search(before[-20:])
                or (TABLE_UPTO.match(after) and not RANGE_START.search(before) and before != "\0"
                    and not FINE_LABEL.search(before))):
            continue
        out.append((won(m.group(1)), m.start()))
    out += _split_won_hits(table)
    if re.search(r"단위\s*[:：]\s*만\s*원", table):
        # 맨 끝 칸은 굵은 테두리 '┃'로 끝날 수 있다 (비료관리법 시행령 별표 4 '300 │ 400 │ 500 ┃', #39 2번).
        # 앞 경계는 그대로 '│'·'|'만 본다: '┃'로 시작하는 맨 앞 칸은 항목 번호 칸일 수 있다.
        for m in re.finditer(r"[│|]\s*(\d[\d,]*)\s*(?=[│┃|])", table):
            out.append((int(m.group(1).replace(",", "")) * 10**4, m.start(1)))
    return out

def table_fines(table):
    """별표(부과기준)에서 과태료 금액으로 보이는 값. 기준 금액(매출액 50억원 이상 등)은 뺀다.
    '(단위: 만원)' 표의 맨 숫자 칸은 만원 단위로 읽는다."""
    return [v for v, _ in table_fine_hits(table)]

_RULE_RX = re.compile(r"[─━┼┠┨├┤┌┐└┘]{3,}")

# 항목 표지: 가~하 14자와 그 뒤를 잇는 거~허 14자 (법령 목 번호는 하. 다음에 거. 너. … 로 이어진다).
# 아무 한 글자나 받지 않는다: '및. ' 같은 낱말 조각을 행 시작으로 보지 않기 위해서다 (#43 리뷰)
_ROW_MARK_RX = re.compile(r"\s*(?:[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허]|\d{1,3})(?:\.|\))\s")

def row_span(table, pos, lines=None):
    """pos 가 든 표 행의 줄 범위 (lo, hi). row_text 와 같은 규칙."""
    lines = lines if lines is not None else table.split("\n")
    i = table.count("\n", 0, pos)
    if not _BORDER_RX.search(lines[i]):
        return i, i
    blank = lambda ln: not ln.strip()
    sep = lambda ln: bool(_RULE_RX.search(ln)) or (bool(_BORDER_RX.search(ln)) and not _BORDER_RX.sub("", ln).strip())
    joinable = lambda ln: not sep(ln) and (bool(_BORDER_RX.search(ln)) or blank(ln))
    # 첫 칸이 "가." "1." "가)" 같은 항목 표지로 시작하는 줄은 새 행의 시작이다: 가로줄 없이 빈 줄로만 행을 나눈 표에서
    # 여러 행이 이어지지 않게 한다. 한 행 안에 세로로 쌓인 1차·2차·3차 금액 줄은 표지가 없어 그대로 잇는다 (#43 리뷰)
    def starts(ln):
        cells = [c for c in _BORDER_RX.split(ln) if c.strip()]
        return bool(cells) and bool(_ROW_MARK_RX.match(" " + cells[0].strip() + " "))
    lo = i
    while lo > 0 and not starts(lines[lo]) and joinable(lines[lo - 1]):
        lo -= 1
    hi = i
    while hi + 1 < len(lines) and joinable(lines[hi + 1]) and not starts(lines[hi + 1]):
        hi += 1
    return lo, hi

def row_text(table, pos, lines=None):
    """pos 가 든 표 행(가로줄 사이의 줄들)의 본문. 칸마다 줄을 이어 붙인다:
    '│법 제98조의 │' 다음 줄 '│2제1호 │' → '법 제98조의2제1호'. 가로줄이 없으면 그 줄 하나.
    원문 표는 줄 사이에 빈 줄이 끼어 있어 빈 줄은 건너뛰고 잇는다. 글자 없이 칸 경계만 있는 줄('│   │   │')은
    가로줄이 없는 표의 행 경계라 거기서 멈춘다 (row_span)."""
    lines = lines if lines is not None else table.split("\n")  # 호출부가 표마다 한 번 나눠 넘길 수 있다
    lo, hi = row_span(table, pos, lines)
    if lo == hi and not _BORDER_RX.search(lines[lo]):
        return lines[lo]
    cells = defaultdict(str)
    for ln in lines[lo:hi + 1]:
        if not ln.strip():
            continue
        for k, c in enumerate(_BORDER_RX.split(ln)):
            cells[k] += c.strip()
    return " │ ".join(cells[k] for k in sorted(cells))

def label(won_):
    if won_ % 10**8 == 0: return f"{won_//10**8}억원"
    if won_ % 10**4 == 0: return f"{won_//10**4:,}만원"
    return f"{won_:,}원"

CITED_LAW = re.compile(r"「([^」]{1,80})」\s*제(\d+)조(?:의(\d+))?")
CITED_PARENT = re.compile(r"(?<![가-힣])법\s*제(\d+)조(?:의(\d+))?")
# '법 제99조 및 제100조', '법 제10조, 제12조제1항 또는 제13조', '법 제20조부터 제23조까지' 의 이어지는 조 (#4)
_SUBPART = r"(?:\s*제\d+항|\s*제\d+호(?:의\d+)?|\s*[가-하]목|\s*(?:본문|단서|전단|후단|각\s?호\s?외의\s?부분))*"
CHAIN_NEXT = re.compile(_SUBPART + r"\s*(,|및|또는|와|과|부터)\s*제(\d+)조(?:의(\d+))?")
CHAIN_UNTIL = re.compile(_SUBPART + r"\s*까지")

# 조 바로 뒤의 항: '제69조제1항', '제64조제1항 및 제2항' (#39: 근거 칸이 항까지 적으면 그 항의 상한만 쓴다)
PARAS_AFTER = re.compile(r"\s*제(\d+)항((?:\s*(?:,|[·ㆍ・]|및|또는|와|과)\s*제\d+항)*)")
# 항의 구간('제1항 내지 제3항', '제1항부터 제3항까지', '제1항~제3항')은 펴지 않고 조 단위로 둔다 (#43 리뷰:
# 첫 항만 잡으면 뒤 항의 더 큰 상한을 놓쳐 초과로 잘못 잡힌다)
PARAS_RANGE = re.compile(r"\s*(?:내지|부터|[~～∼-])\s*제\d+항")
# 호를 사이에 두고 '같은 조 제N항'으로 항을 더 드는 인용('제1항제2호ㆍ제3호 및 같은 조 제2항부터 제7항까지')도 조 단위로 둔다
PARAS_SAME = re.compile(r"[^.。\n]{0,40}?같은\s?조\s*제\d+항")

def _paras_at(text, pos):
    m = PARAS_AFTER.match(text, pos)
    if not m or PARAS_RANGE.match(text, m.end()) or PARAS_SAME.match(text, m.end()):
        return None
    return frozenset([int(m.group(1))] + [int(x) for x in re.findall(r"제(\d+)항", m.group(2))])

def parent_cites(text, codes=(), with_paras=False) -> list:
    """'법 제A조' 로 시작하는 인용 목록이 가리키는 상위법 조 번호들. '부터 … 까지' 는 codes(상위법의 조 번호) 안에서 구간을 편다.
    with_paras 면 list[tuple[int, frozenset | None]] (조, 항 집합), 아니면 list[int] 를 낸다.
    항 집합은 조 바로 뒤에 '제N항'이 붙은 인용에만 있다('법 제64조 (과태료) 제1항'처럼 사이에 글이 끼면 조 단위)."""
    out = []
    for m in CITED_PARENT.finditer(text):
        cur = int(m.group(1)) * 1000 + int(m.group(2) or 0)
        out.append((cur, _paras_at(text, m.end())))
        pos = m.end()
        while True:
            n = CHAIN_NEXT.match(text, pos)
            if not n:
                break
            nxt = int(n.group(2)) * 1000 + int(n.group(3) or 0)
            end = n.end()
            if n.group(1) == "부터":
                u = CHAIN_UNTIL.match(text, n.end())
                if u:
                    out += [(c, None) for c in codes if cur < c < nxt]
                    end = u.end()  # '까지' 뒤의 '및 제15조' 도 잇는다 (#37 리뷰)
            out.append((nxt, _paras_at(text, n.end()) if n.group(1) != "부터" else None))
            cur, pos = nxt, end
    return out if with_paras else [c for c, _ in out]

ANNEX_REF = re.compile(r"(?<![가-힣])별표\s*(\d+)(?:\s*의\s*(\d+))?")
LOCAL_FACILITY = 500_000       # 지방자치법 제156조제2항: 공공시설 부정사용
LOCAL_ORDINANCE = 10_000_000   # 지방자치법 제34조제1항: 조례 위반 과태료

def sentence_fines(text):
    """과태료를 정한 문장의 금액. 기준 금액(매출액 50억원 이상 등)과 벌금·징역이 섞인 문장은 뺀다."""
    out = []
    for sent in re.split(r"(?<=다)\.\s*", text):
        if "과태료" not in sent or re.search(r"벌금|징역|금고", sent):
            continue
        for m in MONEY.finditer(sent):
            v = won(m.group(1))
            if v <= 0:
                continue
            after, before = sent[m.end(): m.end() + 12], sent[max(0, m.start() - 20): m.start()]
            if THRESH_AFTER.match(after) or THRESH_BEFORE.search(before):
                continue
            out.append(v)
    return out

def _article_text(art):
    parts = [art.get("text", "")]
    for p in art.get("paras", []):
        parts.append(p.get("text", ""))
        for it in p.get("items", []):
            parts.append(it.get("text", ""))
            parts += [sb.get("text", "") for sb in it.get("subs", [])]
    return " ".join(parts)

def _paras_text(art, paras):
    """조의 일부 항(과 그 호·목) 본문."""
    parts = []
    for p in art.get("paras", []):
        if p.get("no") in paras:
            parts.append(p.get("text", ""))
            for it in p.get("items", []):
                parts.append(it.get("text", ""))
                parts += [sb.get("text", "") for sb in it.get("subs", [])]
    return " ".join(parts)

def check_fines(laws, level_of, units):
    """하위 규범의 과태료 금액을 위임한 상위 규범의 상한과 견준다. 반환 [(레코드)].
    상한은 ① 같은 단위가 인용한 법률 조문의 '…원 이하의 과태료'(가장 큰 값), ② 조례는 지방자치법 제34조제1항·제156조제2항.
    상한을 알 수 없는 시행령·시행규칙은 비교하지 않는다. units(law) 는 (조, 항, 호, 본문) 를 낸다."""
    byname = {re.sub(r"\s+", "", l["name"]): l for l in laws}
    arts = {}
    fell = set()  # 항에서 상한을 못 찾아 조 전체로 돌아간 (법령, 조, 항) 키 (#43 리뷰: para_fallback)
    def art_caps(law, code, paras=None):
        key = (law["id"], code, paras)
        if key not in arts:
            got = [c for a in law["articles"] if a["code"] == code and not a.get("deleted")
                   for c in fine_caps(_article_text(a) if paras is None else _paras_text(a, paras))]
            # 항에서 상한을 못 찾으면(상한이 다른 항에 있거나 항 번호가 어긋남) 조 전체로 돌아간다
            whole = got if got or paras is None else art_caps(law, code)
            # 조 전체에는 상한이 있는데 그 항에는 없을 때만 '돌아감'이다(의무 조처럼 조 전체에 상한이 없으면 아님)
            if not got and paras is not None and whole:
                fell.add(key)
            arts[key] = whole
        return arts[key]
    def unit_caps(text, parent, why=None):
        """why(set) 를 주면 항에서 조 전체로 돌아간 인용이 있을 때 "para-fallback" 을 넣는다."""
        caps = []
        def add(law, code, paras):
            caps.extend(art_caps(law, code, paras))
            if why is not None and (law["id"], code, paras) in fell:
                why.add("para-fallback")
        for m in CITED_LAW.finditer(text):
            tl = byname.get(re.sub(r"\s+", "", m.group(1)))
            if tl is not None and not tl.get("context"):
                add(tl, int(m.group(2)) * 1000 + int(m.group(3) or 0), _paras_at(text, m.end()))
        if parent is not None and not parent.get("context"):
            for code, paras in parent_cites(text, sorted({a["code"] for a in parent["articles"]}), with_paras=True):
                add(parent, code, paras)
        return caps

    def fine_codes(text, parent):
        """줄이 인용한 조 가운데 과태료 상한이 있는 조. 위반 칸의 '법 제14조제4항을 위반하여'처럼 의무를 정한 조는
        상한이 없으므로 빠진다: 근거 칸의 조만 센다 (#43 서버 대조: 위반 칸 때문에 거의 모든 행이 '근거 둘 이상'이 되었음)"""
        out = set()
        for m in CITED_LAW.finditer(text):
            tl = byname.get(re.sub(r"\s+", "", m.group(1)))
            c = int(m.group(2)) * 1000 + int(m.group(3) or 0)
            if tl is not None and not tl.get("context") and art_caps(tl, c):
                out.add((tl["id"], c))
        if parent is not None and not parent.get("context"):
            out |= {(parent["id"], c) for c in parent_cites(text) if art_caps(parent, c)}
        return out

    def pick(caps, lv, text):
        if caps:
            return max(caps), "cited"
        if lv >= 5:
            cap = LOCAL_FACILITY if ("공공시설" in text and re.search(r"부정(?!(?:기|형|합))", text)) else LOCAL_ORDINANCE
            return cap, "local-facility" if cap == LOCAL_FACILITY else "local-ordinance"
        return None, None

    out = []
    for l in laws:
        if l.get("context"):
            continue
        lv = level_of(l.get("kind"), l.get("name"))
        if lv < 2:
            continue
        nm = re.sub(r"\s+", "", l["name"])
        parent = byname.get(re.sub(r"(?:시행규칙|시행령)$", "", nm)) if nm != re.sub(r"(?:시행규칙|시행령)$", "", nm) else None
        annex_ctx = defaultdict(lambda: ([], 0, ""))  # 별표 번호 → (그 별표를 가리킨 단위가 인용한 상한들, 그 단위의 조, 본문)
        for code, pno, ino, text in units(l):
            for m in ANNEX_REF.finditer(text):
                caps0, art0, txt0 = annex_ctx[int(m.group(1)) * 1000 + int(m.group(2) or 0)]
                annex_ctx[int(m.group(1)) * 1000 + int(m.group(2) or 0)] = (caps0 + unit_caps(text, parent), art0 or code, txt0 or text)
            fines = sentence_fines(text)
            if not fines:
                continue
            caps = unit_caps(text, parent)
            cap, src = pick(caps, lv, text)
            if cap is None:
                continue
            for v in fines:
                out.append({"law": l["id"], "law_name": l["name"], "art": code, "para": pno, "item": ino, "amount": v,
                            "cap": cap, "src": src, "ambiguous": len(set(caps)) > 1, "text": text[:200]})
        for ax in l.get("annexes", []):  # 별표(부과기준) 표의 금액
            if ax["kind"] != 1 or not ax.get("text") or ax["code"] not in annex_ctx:
                continue
            caps, art0, txt0 = annex_ctx[ax["code"]]
            cap, src = pick(caps, lv, txt0)
            tlines = ax["text"].split("\n")
            for v, pos in table_fine_hits(ax["text"]):
                # 행의 근거 칸('법 제98조의2제1호')이 가리키는 조의 상한이 있으면 그것을 쓴다 (#28)
                row = row_text(ax["text"], pos, tlines)
                why = set()
                rcaps = unit_caps(row, parent, why) if CITED_PARENT.search(row) or CITED_LAW.search(row) else []
                # 행에 서로 다른 근거 조가 둘 이상이면 빈 줄로만 나뉜 두 행이 이어졌을 수 있다(표지 없는 표).
                # 그때는 금액이 있는 물리 줄에 적힌 근거 조를 먼저 쓰고, 그 줄에 근거가 없을 때만 행 전체를 쓴다 (#43 리뷰)
                lo, hi = row_span(ax["text"], pos, tlines)  # 이어 붙인 행 글은 칸이 붙어 '…항법 제' 를 놓치므로 물리 줄마다 센다
                near = False
                if len({c for ln in tlines[lo:hi + 1] for c in fine_codes(ln, parent)}) > 1:
                    li = ax["text"].count("\n", 0, pos)
                    # 금액 줄에 근거가 없으면(1·2·3차 금액을 세로로 쌓은 표) 위로 올라가며 가장 가까운 근거 줄을 쓰고,
                    # 추정이므로 ambiguous 로 둔다 (#43 리뷰)
                    lj = next((k for k in range(li, lo - 1, -1) if fine_codes(tlines[k], parent)), None)
                    if lj is not None:
                        why2 = set()
                        new = unit_caps(tlines[lj], parent, why2)
                        if new:  # 그 줄에서 상한을 얻었을 때만 row·near·사유를 바꾼다: 기록된 row 가 cap 의 출처와 같게 (#43 리뷰)
                            rcaps, why, row, near = new, why2, tlines[lj], lj != li
                # 상한이 둘 이상이면 대개 근거 조 하나의 항마다 상한이 다른 경우다('법 제69조제1항제6호' → 300만·500만,
                # 조 단위로 모으기 때문). 가장 큰 값을 쓰고 ambiguous 로 표시한다: 위반 판정은 모든 상한을 넘을 때만 확정이다
                # row_caps: annex-row 면 비지 않고 cap == max(row_caps). annex-cited 등 본문 상한으로 돌아가면 빈 목록
                if rcaps:
                    # amb_reason: ambiguous 의 사유. caps-differ(상한이 둘 이상), near-line(위 줄 근거로 추정) (#43 리뷰)
                    reasons = (["caps-differ"] if len(set(rcaps)) > 1 else []) + (["near-line"] if near else [])
                    rcap, rsrc, ramb, fb = max(rcaps), "annex-row", bool(reasons), "para-fallback" in why
                else:
                    if cap is None:
                        continue
                    reasons = ["caps-differ"] if len(set(caps)) > 1 else []
                    rcap, rsrc, ramb, fb = cap, "annex-" + src, bool(reasons), False
                out.append({"law": l["id"], "law_name": l["name"], "art": art0, "para": 0, "item": 0, "amount": v, "cap": rcap,
                            "src": rsrc, "ambiguous": ramb, "amb_reason": reasons, "para_fallback": fb, "row": row[:150], "row_caps": sorted(set(rcaps)),
                            "text": f"[별표 {ax['code'] // 1000}] {ax['title']}: {txt0[:150]}"})
    return out

if __name__ == "__main__":
    for s, v in [("1천만", 10**7), ("500만", 5*10**6), ("1억 5천만", 15*10**7), ("1억 2천 5백만", 125_000_000),
                 ("1천500만", 15_000_000), ("9007199254740993", 9007199254740993), ("500,000", 500000), ("2만5천", 25000), ("10", 10)]:
        assert won(s) == v, (s, won(s))
    assert [a for a, *_ in amounts("50만원 이하의 과태료, 1차 위반 10만원")] == [500000, 100000]
    assert sentence_fines("50만원 이하의 과태료를 부과한다. 벌금 100만원 과태료 3만원") == [500000]
    assert sentence_fines("매출액 50억원 이상인 자에게 과태료 1천만원을 부과한다") == [10_000_000]
    assert parent_cites("법 제99조 및 제100조에 따른 과태료") == [99000, 100000]
    assert parent_cites("법 제64조제1항 및 제2항에 따른") == [64000]
    assert parent_cites("법 제64조제1항 및 제2항에 따른", with_paras=True) == [(64000, frozenset({1, 2}))]
    assert parent_cites("법 제10조, 제12조제1항 또는 제13조의2", with_paras=True) == [(10000, None), (12000, frozenset({1})), (13002, None)]
    assert parent_cites("법 제10조, 제12조제1항 또는 제13조의2") == [10000, 12000, 13002]
    assert parent_cites("법 제20조부터 제23조까지", [20000, 21000, 21002, 22000, 23000]) == [20000, 21000, 21002, 22000, 23000]
    assert parent_cites("「민법」 제3조 및 제4조") == []
    assert parent_cites("법 제10조부터 제12조까지 및 제15조", [10000, 11000, 12000, 15000]) == [10000, 11000, 12000, 15000]
    assert fine_caps("① 다음 각 호의 자에게는 1천만원의 과태료를 부과한다.") == [10_000_000]
    assert fine_caps("① 500만원 이하의 과태료를 부과한다.") == [5_000_000]
    print("ok")

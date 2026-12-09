"""산술 IR (결정적, LLM 없음).

법령 문장과 상자 계산식의 산술을 식 트리로 만든다.
  - 기호 식: '(A － B + C) × D - E', '총급여액 - 3천300만원', '사업연도 월수 ÷ 12', 'x × 100분의 24'
  - 상자 계산식: '한도금액 = (A － B + C) × D - E' 와 그 아래 'A: …' 설명 줄
  - 말로 된 식 (오른쪽 피연산자가 수일 때만): 'X에 110분의 100을 곱한 금액', 'X의 100분의 20',
    'X에서 2천만원을 뺀 금액', 'X를 12로 나눈 금액', 'X와 5억원 중 큰 금액'
식 트리 (JSON 으로 그대로 저장 가능한 리스트):
  ["num", 분자, 분모, 단위]  단위는 "won" | "rate" | ""
  ["var", 이름]               이름은 글자 변수(A, B) 또는 말(총급여액)
  ["add", a, b] ["sub", a, b] ["mul", a, b] ["div", a, b] ["min", a, b] ["max", a, b]
읽지 못한 식은 버리지 않고 (None, 이유) 로 돌려준다.
"""
import re
from fractions import Fraction


# 금액 읽기 (ktax 와 같은 규칙, 여기서는 의존 없이 둔다)

BIG = (("조", 10**12), ("억", 10**8), ("만", 10**4))
SMALL = {"천": 1000, "백": 100, "십": 10}


def _small(t):
    v, num = Fraction(0), ""
    for ch in t:
        if ch.isdigit() or ch == ".":
            num += ch
        elif ch in SMALL:
            v += (Fraction(num) if num else 1) * SMALL[ch]
            num = ""
        else:
            raise ValueError(t)
    return v + (Fraction(num) if num else 0)


def krw(s):
    """한국어 금액 → 원(정수). '3억2천5백만' → 325000000, '1천 500만' → 15000000, '60,000' → 60000,
    '71만5천' → 715000, '1억7,406만' → 174060000."""
    s = re.sub(r"[\s,]", "", s)
    total = Fraction(0)
    for unit, mul in BIG:
        if unit in s:
            head, s = s.split(unit, 1)
            total += (_small(head) if head else 1) * mul
    if s:
        total += _small(s)
    if total.denominator != 1:
        raise ValueError(s)
    return int(total)


NUMK = r"\d[\d,.]*\s?(?:[조억천백십만]\s?(?:\d[\d,.]*\s?)?)*"

OPS = {"＋": "+", "+": "+", "－": "-", "-": "-", "−": "-", "×": "*", "x": "*", "X": "*", "Ｘ": "*", "*": "*",
       "÷": "/", "/": "/"}
RATE_TOK = r"\d[\d,]*\s*[천만]?\s*분\s*의\s*\d+(?:\.\d+)?|\d+(?:\.\d+)?\s*(?:퍼센트|%|％)"
NUM_TOK = rf"(?:{RATE_TOK}|{NUMK}\s*원|\d+(?:\.\d+)?(?![\d,.]))"
SPLIT = re.compile(r"([＋+×Ｘ*÷/()（）\[\]{}]|(?<=\S)\s*[－−]\s*(?=\S)|(?<=\S)\s*-\s+(?=\S)|(?<=[A-Za-z)\]}])\s*-\s*(?=[A-Za-z(\[{])|(?<=\S)\s+-\s*(?=\S)|^\s*[-－−]|\s[xX]\s)")
EREF = re.compile(r"⟦E(\d+)⟧")


def name_of(t):
    """변수 이름. '한도금액⟦E0⟧' 처럼 앞 어절에 붙은 괄호는 그 이름을 풀어 쓴 설명이라
    이름에서 떼고(식은 paren_arith 에 그대로 남는다) 이름 자리에 식을 넣지 않는다."""
    return EREF.sub("", t).strip()


def number(s):
    """'100분의 24' → ["num", 6, 25, "rate"], '3천만원' → ["num", 30000000, 1, "won"], '12' → ["num", 12, 1, ""]."""
    s = re.sub(r"\s+", "", s)
    m = re.fullmatch(r"(\d[\d,]*[천만]?)분의(\d+(?:\.\d+)?)", s)
    if m:
        d = krw(m.group(1))
        if d == 0:  # '0분의 1' 은 수가 아니다
            return None
        q = Fraction(m.group(2)) / d
        return ["num", q.numerator, q.denominator, "rate"]
    m = re.fullmatch(r"(\d+(?:\.\d+)?)(?:퍼센트|%|％)", s)
    if m:
        q = Fraction(m.group(1)) / 100
        return ["num", q.numerator, q.denominator, "rate"]
    m = re.fullmatch(r"(.+)원", s)
    if m:
        try:
            return ["num", krw(m.group(1)), 1, "won"]
        except (ValueError, KeyError):
            return None
    try:
        q = Fraction(s)
    except ValueError:
        return None
    return ["num", q.numerator, q.denominator, ""]


def tokens(s):
    """식 문자열 → [(종류, 값)] 또는 None. 연산 기호 사이 조각이 통째로 수이면 수, 아니면 이름(변수)."""
    out = []
    for i, part in enumerate(SPLIT.split(s)):
        if i % 2:  # 구분자
            t = part.strip()
            if t in "(（[{":
                out.append(("lp", t))
            elif t in ")）]}":
                out.append(("rp", t))
            else:
                out.append(("op", OPS[t]))
            continue
        t = part.strip()
        if not t:
            continue
        r = EREF.fullmatch(t)
        if r:
            out.append(("ref", int(r.group(1))))
        elif re.fullmatch(NUM_TOK, t):
            n = number(t)
            if n is None:
                return None
            out.append(("val", n))
        elif re.search(r"[=＝]", t):
            return None
        else:
            v = name_of(t)
            if not v:
                return None
            out.append(("val", ["var", v]))
    return out


PAIR = {"(": 0, "（": 0, ")": 0, "）": 0, "[": 1, "]": 1, "{": 2, "}": 2}


def parse_expr(s, exprs=(), wrap=True):
    """기호 식 → (트리, None) 또는 (None, 이유). exprs 는 ⟦Ek⟧ 토큰이 가리키는 앞서 읽은 괄호 식들."""
    if wrap:  # 줄 바꿈만 있는 상자(계산식)일 때. 칸이 갈린 표 안이면 '│ │' 는 칸 경계라 잇지 않는다
        s = unwrap(s)
    if re.search(r"[┌┐└┘├┤│─]", s):
        return None, "layout"
    ts = tokens(s)
    if ts is None:
        return None, "token"
    if not any(k == "op" for k, _ in ts) and not any(k == "ref" for k, _ in ts):
        return None, "noOperator"
    pos = [0]

    def peek():
        return ts[pos[0]] if pos[0] < len(ts) else (None, None)

    def atom():
        k, v = peek()
        if k == "lp":
            pos[0] += 1
            e = add()
            k2, v2 = peek()
            if k2 != "rp" or PAIR[v] != PAIR[v2]:  # '(A + B]' 처럼 짝이 다르면 읽지 않는다
                raise ValueError("paren")
            pos[0] += 1
            return e
        if k == "val":
            pos[0] += 1
            return v
        if k == "ref":
            pos[0] += 1
            if v >= len(exprs) or exprs[v][0] is None:
                raise ValueError("ref")
            return exprs[v][0]
        if k == "op" and v == "-":  # 단항 마이너스: 0 - x
            pos[0] += 1
            return ["sub", ["num", 0, 1, ""], atom()]
        raise ValueError("operand")

    def mul():
        e = atom()
        while peek() in (("op", "*"), ("op", "/")):
            op = peek()[1]
            pos[0] += 1
            e = ["mul" if op == "*" else "div", e, atom()]
        return e

    def add():
        e = mul()
        while peek() in (("op", "+"), ("op", "-")):
            op = peek()[1]
            pos[0] += 1
            e = ["add" if op == "+" else "sub", e, mul()]
        return e

    try:
        e = add()
    except ValueError as x:
        return None, str(x)
    if pos[0] != len(ts):
        return None, "trailing"
    if any(not sane(v) for v in variables(e)):
        return None, "layout"
    return e, None


def sane(v):
    """식 변수 이름이 말이 되는가. 위아래로 쓴 식을 한 줄로 펴면 'A B', '1 12', '감면율 건물시가표준액' 처럼
    다른 줄의 조각이 섞인다: 글자 변수와 다른 낱말이 한 이름에 있거나, 수만으로 된 여러 조각이면 거부."""
    w = v.split()
    if any(ch in v for ch in "※○:：─"):
        return False
    if len(w) > 1 and any(re.fullmatch(r"[A-Z]", x) for x in w):
        return False
    if len(w) > 1 and sum(bool(re.fullmatch(r"[\d.,%]+", x)) for x in w) >= 1:
        return False
    return not re.search(r"\d\.$", v)


def unwrap(s):
    """상자 안에서 줄이 바뀐 자리 '…마│ │목' 을 잇는다. 낱말 가운데면 붙이고, 띄어 쓴 자리면 한 칸."""
    s = re.sub(r"(?<=[가-힣])│\s*│(?=[가-힣])", "", s)
    return re.sub(r"\s*│\s*│\s*", " ", s)


def is_arith(body):
    """괄호 안이 산술 식인가: 연산 기호가 있고 문장(…한다, …말한다)이 아니다."""
    if re.search(r"(?:한다|말한다|본다|같다|이다)\s*$", body):
        return False
    if re.search(r"[＋+×÷Ｘ]", body):
        return True
    return bool(re.search(r"(?<=\S)\s*[－−]\s*(?=\S)|(?<=\S)\s+-\s+(?=\S)", body))


# ---------------------------------------------------------------- 상자 계산식
LEGEND = re.compile(r"^\s*([A-Za-z][A-Za-z0-9]{0,2})\s*[:：]\s*(.+?)\s*$")
EQ = re.compile(r"^\s*([^=＝:：]{1,60}?)\s*[=＝]\s*(.+)$")


def box_lines(box):
    """상자 하나 → 내용 줄 목록. 세로줄로 칸이 갈린 상자(표)는 None. 가로 구분선(├)은 "├", 분수 가로줄은 "─"."""
    lines = []
    for ln in box.split("\n") if "\n" in box else re.split(r"(?=[│├])", box):
        ln = ln.strip()
        if ln.startswith("├"):
            lines.append("├")
            continue
        if not ln.startswith("│"):
            continue
        inner = re.sub(r"[└┘]─.*$", "", ln).strip().strip("│")
        if re.fullmatch(r"[\s─]*─{3,}[\s─┤]*", inner):  # 분수 가로줄: 위아래로 쓴 식
            lines.append("─")
            continue
        if "│" in inner:
            return None
        lines.append(inner.strip())
    return lines


def formulas(text):
    """단위 본문의 상자 계산식들 → [{"name", "expr", "text", "legend", "vars", "reason"}].
    상자 안의 '이름 = 식' 줄마다 하나씩 (B = D × (E - F) 같은 보조식 포함). 'A: 설명' 줄은 상자 전체가 함께 쓴다.
    위아래로 쓴 분수, 상자 속 상자, 칸이 갈린 배치는 읽지 않고 reason 으로 남긴다."""
    out = []
    for box in re.findall(r"┌.*?┘", text, re.S):
        if box.count("┌") > 1:
            out.append({"name": "", "expr": None, "text": box[:80], "legend": {}, "vars": [], "reason": "nested"})
            continue
        lines = box_lines(box)
        if lines is None:
            continue
        legend, last = {}, None
        eqs = []  # (이름, 식 문자열, 분수 줄이 섞였는가)
        cur = None
        for ln in lines:
            m, q = LEGEND.match(ln), EQ.match(ln)
            if not ln:
                continue
            if ln == "├" or ln.startswith("비고"):
                cur, last = None, None
                continue
            if ln == "─":
                if cur is not None:
                    cur[2] = True
                continue
            if m and not q:
                last, cur = m.group(1), None
                legend[last] = m.group(2)
            elif q:
                cur, last = [q.group(1).strip(), q.group(2).strip(), False], None
                eqs.append(cur)
            elif cur is not None:
                cur[1] += " " + ln
            elif last:
                legend[last] += " " + ln
        for name, rhs, frac in eqs:
            e, why = parse_expr(rhs)
            if frac:
                e, why = None, "fraction"
            out.append({"name": name, "expr": e, "text": rhs, "legend": dict(legend),
                        "vars": sorted(set(variables(e))) if e else [], "reason": why})
    return out


def has_table(text):
    """본문에 칸이 갈린 상자(표)가 있는가."""
    return any(box_lines(b) is None for b in re.findall(r"┌.*?┘", text, re.S))


def variables(e):
    if e is None:
        return []
    if e[0] == "var":
        return [e[1]]
    if e[0] == "num":
        return []
    return variables(e[1]) + variables(e[2])


# ---------------------------------------------------------------- 말로 된 식
NUMP = rf"(?P<n>{RATE_TOK}|{NUMK}\s*원|\d+(?:\.\d+)?)(?![\d.])"
PHRASES = [
    ("mul", re.compile(rf"(?P<x>\S+?)에\s*{NUMP}\s*(?:을|를)\s*곱한\s*(?P<w>금액|값|수)")),
    ("sub", re.compile(rf"(?P<x>\S+?)에서\s*{NUMP}\s*(?:을|를)\s*(?:뺀|차감한|공제한)\s*(?P<w>금액|값|수)")),
    ("add", re.compile(rf"(?P<x>\S+?)에\s*{NUMP}\s*(?:을|를)\s*(?:더한|가산한)\s*(?P<w>금액|값|수)")),
    ("div", re.compile(rf"(?P<x>\S+?)(?:을|를)\s*{NUMP}\s*(?:으로|로)\s*나눈\s*(?P<w>금액|값|수|비율)")),
    ("max", re.compile(rf"(?P<x>\S+?)(?:와|과|또는)\s*{NUMP}\s*중\s*(?:큰|많은|높은)\s*(?P<w>금액|값|수|것)")),
    ("min", re.compile(rf"(?P<x>\S+?)(?:와|과|또는)\s*{NUMP}\s*중\s*(?:적은|작은|낮은)\s*(?P<w>금액|값|수|것)")),
    ("mul", re.compile(rf"(?P<x>[^\s의]+?)의\s*(?P<n>{RATE_TOK})(?![\d.])(?!\s*(?:을|를)?\s*(?:곱|초과|넘|이상|이하|미만|범위|이내))")),
]


def phrases(s, exprs=()):
    """절 하나 → [{"op", "expr", "text"}]. 오른쪽 피연산자가 수인 것만 읽는다.
    왼쪽 피연산자는 바로 앞 어절(조사를 뗀 것) 하나만 이름으로 둔다: 그 앞까지가 수식어인지는 문법이 정한다."""
    out, taken = [], []
    for op, rx in PHRASES:
        for m in rx.finditer(s):
            if any(a < m.end() and m.start() < b for a, b in taken):
                continue
            n = number(m.group("n"))
            if n is None:
                continue
            x = m.group("x")
            r = EREF.fullmatch(x)
            left = exprs[int(r.group(1))][0] if r and int(r.group(1)) < len(exprs) and exprs[int(r.group(1))][0] else ["var", name_of(x)]
            if left == ["var", ""]:
                continue
            out.append({"op": op, "expr": [op, left, n], "text": m.group(0), "at": m.start()})
            taken.append((m.start(), m.end()))
    out.sort(key=lambda d: d.pop("at"))  # 같은 문구가 되풀이돼도 나온 자리 순서
    return out


def show(e):
    """트리 → 읽기 쉬운 식."""
    if e is None:
        return "?"
    if e[0] == "num":
        q = Fraction(e[1], e[2])
        return f"{q}{'원' if e[3] == 'won' else ''}" if e[3] != "rate" else f"{float(q * 100):g}%"
    if e[0] == "var":
        return e[1]
    sym = {"add": "+", "sub": "-", "mul": "×", "div": "÷"}
    if e[0] in sym:
        return f"({show(e[1])} {sym[e[0]]} {show(e[2])})"
    return f"{e[0]}({show(e[1])}, {show(e[2])})"


if __name__ == "__main__":
    e, _ = parse_expr("(A － B + C) × D - E")
    assert show(e) == "((((A - B) + C) × D) - E)", show(e)
    assert parse_expr("총급여액 - 3천 300만원")[0] == ["sub", ["var", "총급여액"], ["num", 33000000, 1, "won"]]
    assert parse_expr("사업연도 월수 ÷ 12")[0] == ["div", ["var", "사업연도 월수"], ["num", 12, 1, ""]]
    assert parse_expr("5천760만원을 초과하는 초과배당금액 × 100분의 24")[0] == \
        ["mul", ["var", "5천760만원을 초과하는 초과배당금액"], ["num", 6, 25, "rate"]]
    assert parse_expr("1- 25 × 경과된 과세기간의 수")[0][0] == "sub"
    assert parse_expr("A×B")[0] == ["mul", ["var", "A"], ["var", "B"]]
    assert parse_expr("⟦E0⟧ × D", [(["add", ["var", "B"], ["var", "C"]], None)])[0] == \
        ["mul", ["add", ["var", "B"], ["var", "C"]], ["var", "D"]]
    assert parse_expr("A + (B")[1] == "paren"
    assert parse_expr("총급여 │ │ 7천만원 - 2천100만원", wrap=False)[1] == "layout"
    assert parse_expr("A")[1] == "noOperator"
    assert parse_expr("A × B × 1 12")[1] == "layout" and parse_expr("A B-C-D")[1] == "layout"
    assert formulas("┌─┐ │세액 = A × B │ │ ───── │ │ C │ └─┘")[0]["reason"] == "fraction"
    assert show(parse_expr("{[A-(A×B)-(A×C)]-D} × E")[0]) == "((((A - (A × B)) - (A × C)) - D) × E)"
    assert show(parse_expr("[{A － (B ＋ C)} × 100분의 10]")[0]) == "((A - (B + C)) × 10%)"
    assert formulas("┌──┐\n│세액 = A × B │\n│A: 수량 │\n└──┘")[0]["expr"] == ["mul", ["var", "A"], ["var", "B"]]
    assert formulas("┌──┐ │세액 = A × B │ └──┘")[0]["expr"] == ["mul", ["var", "A"], ["var", "B"]]
    assert show(parse_expr("[(A + B - C) × D] - E")[0]) == "((((A + B) - C) × D) - E)"
    assert parse_expr("제1조제2항제4호바목의 세액 - 같은 호 마│ │목의 세액")[0][2] == ["var", "같은 호 마목의 세액"]
    assert parse_expr("이익 × 지배주주등의 │ │주식보유비율")[0][2] == ["var", "지배주주등의 주식보유비율"]
    assert is_arith("B ＋ C") and is_arith("총급여액 - 3천 300만원") and not is_arith("제1항은 제외한다")
    assert not is_arith("2024. 1. 1.") and not is_arith("이하 \"법\"이라 한다")
    box = ("┌────┐\n│한도금액 = (A － B + C) × D - E │\n│ │\n│A: 상속재산의 가액 │\n│B: 수유자가 받은 재산의 가액 │\n"
           "│C: 재산가액 │\n│D: 법정상속분(공동상속인 중 상속을 포기한 사람이 │\n│있는 경우를 말한다) │\n│E: 증여세 과세표준 │\n└────┘")
    f = formulas(box)
    assert len(f) == 1 and f[0]["name"] == "한도금액" and f[0]["vars"] == ["A", "B", "C", "D", "E"], f
    assert f[0]["legend"]["D"].endswith("있는 경우를 말한다)") and f[0]["reason"] is None
    f = formulas("┌─┐ │세액 = A × B ÷ C │ │A: 대상세액 │ ├─┤ │비고: B는 다음 계산식에 따른다. │ │B = D × (E - F) │ │D: 소득 │ └─┘")
    assert [(x["name"], x["vars"]) for x in f] == [("세액", ["A", "B", "C"]), ("B", ["D", "E", "F"])], f
    assert formulas("┌─┐ │A = B × C │ │ ┌─┐ │ │ │x│ └─┘")[0]["reason"] == "nested"
    assert formulas("┌──┬──┐\n│과세표준│세율│\n└──┴──┘") == []
    p = phrases("그 대가로 받은 금액에 110분의 100을 곱한 금액을 공급가액으로 한다")
    assert [d["expr"] for d in p] == [["mul", ["var", "금액"], ["num", 10, 11, "rate"]]], p
    p = phrases("공제액을 합친 금액과 5억원 중 큰 금액으로 공제받을 수 있다")
    assert [d["expr"] for d in p] == [["max", ["var", "금액"], ["num", 500000000, 1, "won"]]], p
    p = phrases("순금융재산의 가액의 100분의 20 또는 2천만원 중 큰 금액")
    assert [d["op"] for d in p] == ["mul"], p  # '…의 100분의 20 또는 2천만원' 의 큰 쪽은 왼쪽이 식이라 읽지 않는다
    p = phrases("제1호의 금액을 12로 나눈 금액에 근속연수를 곱한 금액")
    assert [d["expr"] for d in p] == [["div", ["var", "금액"], ["num", 12, 1, ""]]], p
    assert phrases("발행주식총수의 100분의 10을 초과하여 보유") == []
    # 리뷰(#14) 반영
    assert number("0분의 1") is None and parse_expr("A × 0분의 1")[0] is None
    assert phrases("금액에 0분의 1을 곱한 금액") == []
    assert parse_expr("(A + B]") == (None, "paren") and parse_expr("[A + (B × C)]")[1] is None
    e = parse_expr("(한도금액⟦E0⟧ × C)", [(["add", ["var", "A"], ["var", "B"]], None)])[0]
    assert e == ["mul", ["var", "한도금액"], ["var", "C"]], e
    p = phrases("한도금액⟦E0⟧에 100분의 20을 곱한 금액", [(["add", ["var", "A"], ["var", "B"]], None)])
    assert p[0]["expr"][1] == ["var", "한도금액"], p
    p = phrases("A에 2를 곱한 금액과 B에 3을 곱한 금액, 다시 A에 2를 곱한 금액")
    assert [d["expr"][1][1] for d in p] == ["A", "B", "A"] and "at" not in p[0], p
    f = formulas("┌──────┐\n│ X = A × B │\n│ Y = A + B │\n│ A: 갑 │\n└──────┘")
    assert len(f) == 2 and f[0]["legend"] == f[1]["legend"] and f[0]["legend"] is not f[1]["legend"], f
    print("karith ok")

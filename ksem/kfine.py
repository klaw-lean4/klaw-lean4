"""과태료·벌칙 상한 검사 (결정적, LLM 없음).

조례의 과태료 금액이 상한 이내인지 모든 조례에 대해 확인한다.
상한의 출처 (우선순위):
  1. 조례가 같은 단위에서 인용한 법률 조문에 'N원 이하의 과태료'가 있으면 그 상한
  2. 지방자치법 제156조제2항: 공공시설 부정사용 50만원, 사용료 등 징수를 면한 자 면탈액의 5배
  3. 지방자치법 제34조제1항: 조례 위반 과태료 1천만원
본문 상한과 별표(부과기준) 금액도 대조한다. 벌금·징역을 정한 조례는 법률 위임 인용이 있는지 본다(제28조 단서).
"""
import re

UNIT = {"억": 10**8, "천만": 10**7, "백만": 10**6, "십만": 10**5, "만": 10**4, "천": 10**3, "백": 100, "십": 10, "": 1}
AMT = r"\d[\d,]*(?:\.\d+)?(?:억|천만|백만|십만|만|천|백)?(?:\s?\d[\d,]*(?:천만|백만|십만|만|천|백))*"
MONEY = re.compile(r"(?<![\d,.])(" + AMT + r")\s?원")
PART = re.compile(r"(\d[\d,]*(?:\.\d+)?)\s*(억|천만|백만|십만|만|천|백)?")

def won(s):
    """'1천만' → 10000000, '1억 5천만' → 150000000, '500,000' → 500000, '2만5천' → 25000"""
    total = 0
    for num, unit in PART.findall(s):
        v = float(num.replace(",", ""))
        total += int(round(v * UNIT[unit or ""]))
    return total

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

def fine_caps(article_text):
    """법률 조문에서 과태료 상한들: 과태료를 정한 문장의 모든 'N원 이하'."""
    caps = []
    for sent in re.split(r"(?<=다)\.\s*", article_text):
        if "과태료" in sent:
            caps += [won(m.group(1)) for m in UPTO_RX.finditer(sent)]
    return caps

def table_fines(table):
    """별표(부과기준)에서 과태료 금액으로 보이는 값. 기준 금액(매출액 50억원 이상 등)은 뺀다.
    '(단위: 만원)' 표의 맨 숫자 칸은 만원 단위로 읽는다."""
    out = []
    for m in MONEY.finditer(table):
        after, before = table[m.end(): m.end() + 12], table[max(0, m.start() - 20): m.start()]
        if THRESH_AFTER.match(after) or THRESH_BEFORE.search(before):
            continue
        out.append(won(m.group(1)))
    if re.search(r"단위\s*[:：]\s*만\s*원", table):
        for m in re.finditer(r"[│|]\s*(\d[\d,]*)\s*(?=[│|])", table):
            out.append(int(m.group(1).replace(",", "")) * 10**4)
    return out

def label(won_):
    if won_ % 10**8 == 0: return f"{won_//10**8}억원"
    if won_ % 10**4 == 0: return f"{won_//10**4:,}만원"
    return f"{won_:,}원"

if __name__ == "__main__":
    for s, v in [("1천만", 10**7), ("500만", 5*10**6), ("1억 5천만", 15*10**7), ("500,000", 500000), ("2만5천", 25000), ("10", 10)]:
        assert won(s) == v, (s, won(s))
    assert [a for a, *_ in amounts("50만원 이하의 과태료, 1차 위반 10만원")] == [500000, 100000]
    print("ok")

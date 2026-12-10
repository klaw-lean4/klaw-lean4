"""2단계 — 렉서.

법령 문장을 토큰열로 바꾼다. 토큰 종류(닫힌 집합):

  LAW     「법령명」                      v=법령명
  REF     조문 참조                        v=dict(조,항,호,목,부분,rel)  예: 제3조의2제1항제4호가목 본문
  SELF    이 법 / 이 영 / 이 규칙 / 이 조례 ...
  SAME    같은 법 / 같은 조 / 같은 항 / 같은 호 / 같은 목 / 이 조 / 이 항 / 이 호
  LP RP   여는/닫는 괄호   ( ) （ ）
  Q       "인용어" / “인용어”             v=문자열
  DANSEO  '다만,'
  SUBITEM 세목 표지 1) 2) 가) 나)  (괄호가 아님)
  LAWNO   법률 제N호 / 대통령령 제N호 … (공포번호; 조문 참조가 아님)
  FORM    별지 제N호서식 / 별표 N  (조문 참조가 아님)
  STRUCT  제N편 / 제N장 / 제N절 / 제N관  (구조 참조; 법령 맥락만 이어 줌)
  RANGE   '부터'  /  '까지' 는 WORD 의 조사로 남김
  WORD    그 밖의 어절. josa 필드에 뒤붙은 조사·어미 표지를 남긴다
  END     문장 끝 마침표

참조 문법(정규 문법):
  REF  := 조부 항부? 호부? 목부? 부분?  |  항부 호부? 목부? 부분?  |  호부 목부? 부분?  |  목부 부분?
  조부 := 제 N 조 (의 N)*
  항부 := 제 N 항
  호부 := 제 N 호 (의 N)*
  목부 := [가-하] 목 (의 N)*
  부분 := 본문 | 단서 | 전단 | 후단 | 각 호 외의 부분 | 각 목 외의 부분
"""
import re
from dataclasses import dataclass, field


@dataclass(slots=True)
class Tok:
    kind: str
    text: str
    v: object = None
    josa: str = ""
    pos: int = 0

    def __repr__(self):
        return f"{self.kind}({self.text}{'|' + self.josa if self.josa else ''})"


N = r"\d+"
JO = rf"제\s?{N}\s?조(?:의\s?{N})*"
HANG = rf"제\s?{N}\s?항"
HO = rf"제\s?{N}\s?호(?:의\s?{N})*"
MOK = rf"[가나다라마바사아자차카타파하]\s?목(?:의\s?{N})*"
# 참조 뒤 경계: 문자열 끝·비한글·조사(뒤에 한글이 더 붙지 않는 것)만 허용 → '다목적', '안전조치' 오인 방지
JOSA_B = r"(?=$|[^가-힣]|제\s?\d|(?:의|에|에서|에도|에는|에게|을|를|과|와|부터|까지|및|은|는|이|가|로|으로|만|중|이나|나|도|단서|본문|전단|후단)(?:[^가-힣]|$))"
PART = r"(?:\s?(?:본문|단서|전단|후단|각\s호\s외의\s부분|각\s목\s외의\s부분|각\s호|각\s목))"
REF_RE = rf"(?:{JO}(?:\s?{HANG})?(?:\s?{HO})?(?:\s?{MOK})?|{HANG}(?:\s?{HO})?(?:\s?{MOK})?|{HO}(?:\s?{MOK})?|(?<![가-힣]){MOK}{JOSA_B})(?:{PART}){{0,2}}"

SELF_RE = r"(?<![가-힣])이\s(?:법|영|규칙|조례|훈령|예규|고시|령|부령|헌법)" + JOSA_B
SAME_RE = r"(?<![가-힣])(?:같은|이)\s(?:법|영|규칙|조|항|호|목|표)" + JOSA_B + r"|(?<![가-힣])(?:전조|전항|전호|본조|본항)" + JOSA_B + r"|(?<![가-힣])동(?:조|항|호|법|령|규칙)" + JOSA_B

MASTER = re.compile(
    rf"(?P<LAW>「[^「」]*」)"
    rf"|(?P<Q>\"[^\"]*\"|“[^”]*”|'[^']*'|‘[^’]*’)"
    rf"|(?P<DANSEO>다만\s?,)"
    rf"|(?P<LAWNO>(?:법률|대통령령|총리령|[가-힣]{{1,12}}부령|[가-힣]{{0,12}}규칙|조례|훈령|고시|예규)\s?제\s?[\d\-]+\s?호)"
    rf"|(?P<FORM>제\s?\d+\s?급(?=\s?제\s?\d)|(?:별지|별표|부표)\s?(?:제\s?)?\d+(?:호|의\d+)*(?:의\d+)*\s?(?:서식)?|제\s?\d+\s?호(?:의\d+)*\s?서식)"
    rf"|(?P<STRUCT>제\s?\d+\s?(?:편|장|절|관)(?:의\d+)?(?:\s?제\s?\d+\s?(?:장|절|관)(?:의\d+)?)*)"
    rf"|(?P<REF>{REF_RE})"
    rf"|(?P<SELF>{SELF_RE})"
    rf"|(?P<SAME>{SAME_RE})"
    rf"|(?P<SUBITEM>(?<![^\s목)])(?:\d{{1,2}}|[가나다라마바사아자차카타파하])\)(?![^\s(]*\)))"
    rf"|(?P<LP>[(（])"
    rf"|(?P<RP>[)）])"
)

TAIL = re.compile(r"(?:(?!제\s?\d)(?!별[표지])(?![가나다라마바사아자차카타파하]목)[가-힣])*")  # 토큰 바로 뒤에 붙은 조사


_PARSE_JO_RX = re.compile(r"제(\d+)조((?:의\d+)*)")
_PARSE_HANG_RX = re.compile(r"제(\d+)항")
_PARSE_HO_RX = re.compile(r"제(\d+)호((?:의\d+)*)")
_PARSE_MOK_RX = re.compile(r"(?:^|[조항호])([가나다라마바사아자차카타파하])목((?:의\d+)*)")
_PARSE_PART_RX = re.compile(r"(본문|단서|전단|후단|각호외의부분|각목외의부분|각호|각목)$")
_NON_WS_RX = re.compile(r"\S+")
_DIGIT_DOT_RX = re.compile(r"\d\.$")
_STRAY_REF_RX = re.compile(r"제\s?\d+\s?[조항호]")


def parse_ref(s):
    s2 = "".join(s.split())
    d = {}
    m = _PARSE_JO_RX.search(s2)
    if m:
        d["조"] = m.group(1) + (m.group(2).replace("의", "-") if m.group(2) else "")
    m = _PARSE_HANG_RX.search(s2)
    if m:
        d["항"] = int(m.group(1))
    m = _PARSE_HO_RX.search(s2)
    if m:
        d["호"] = m.group(1) + (m.group(2).replace("의", "-") if m.group(2) else "")
    m = _PARSE_MOK_RX.search(s2)
    if m:
        d["목"] = m.group(1) + (m.group(2).replace("의", "-") if m.group(2) else "")
    m = _PARSE_PART_RX.search(s2)
    if m:
        d["부분"] = m.group(1)
    return d


# 그림 뒤 괄호 설명을 붙인다(원인 이슈 #57). 공백 여러 칸·줄바꿈도 접는다: ksem.FORMULA_PAREN 과 같은 동작.
# ksem 과 다른 점 하나(N-버전으로 일부러 따로 둠): lexer 는 <o:p> 같은 다른 태그를 지우지 않아 그 태그가 사이에 끼면
# 붙지 않는다. 둘 다 '<' 가 있는 본문에만 적용한다. 두 구현의 같은 점과 다른 점은 tests/test_regressions.py 가 본다
FORMULA_PAREN = re.compile(r"\[수식\]\s+\((?![0-9]{1,3}\)|[가-힣ⅰ-ⅻⅠ-Ⅻ]\))")  # 다음 항목 번호 "(1)", "(가)" 는 붙이지 않음
IMG = re.compile(r"<img\b[^>]*>(?:\s*</img\s*>)?|</img\s*>", re.I)  # 사이 본문은 남긴다: ksem.IMG_TAG 와 같은 뜻 (#30 리뷰)  # 대소문자 무시: ksem.IMG_TAG 와 같은 정책 (#30 리뷰)
BOX = re.compile(r"[┌┐└┘├┤┬┴┼─│━┃┏┓┗┛┣┫┳┻╋]+")
HANJA_GLOSS = re.compile(r"\(([\u4e00-\u9fff\u3400-\u4dbf]+(?:[ㆍ·,\s][\u4e00-\u9fff]+)*)\)")


def normalize(text):
    """렉싱 전 정규화: 수식·표 이미지 → [수식], 한자 병기 제거(어절 안 괄호)."""
    t = FORMULA_PAREN.sub("[수식](", IMG.sub(" [수식] ", text)) if "<" in text else text  # 짝 잃은 </img> 도 지운다 (#6), 괄호 설명은 붙임 (#57)
    t = BOX.sub(" ", t)
    if "(" in t:
        t = HANJA_GLOSS.sub("", t)
    return " ".join(t.split())


_TAIL_KINDS = frozenset(("LAW", "Q", "REF", "SELF", "SAME", "RP", "FORM", "STRUCT", "LAWNO"))


def lex(text):
    text = normalize(text)
    toks = []
    i = 0
    n = len(text)

    def words(seg, base):
        off = base
        for raw_w in seg.split(" "):
            wlen = len(raw_w)
            if not wlen:
                off += 1
                continue
            w = raw_w
            if w in (",", "，"):
                toks.append(Tok("COMMA", w, pos=off))
                off += wlen + 1
                continue
            end = w[-1] == "." and not (wlen >= 2 and w[-2].isdecimal())
            if end:
                w = w[:-1]
            comma = bool(w) and w[-1] == ","
            if comma:
                w = w[:-1]
            if w:
                toks.append(Tok("WORD", w, pos=off))
            if comma:
                toks.append(Tok("COMMA", ",", pos=off + wlen - 1))
            if end:
                toks.append(Tok("END", ".", pos=off + wlen - 1))
            off += wlen + 1

    while i < n:
        m = MASTER.search(text, i)
        if not m:
            words(text[i:], i)
            break
        if m.start() > i:
            words(text[i:m.start()], i)
        kind = m.lastgroup
        s = m.group()
        t = Tok(kind, s, pos=m.start())
        if kind == "LAW":
            t.v = s[1:-1].strip()
        elif kind == "Q":
            t.v = s[1:-1]
        elif kind == "REF":
            t.v = parse_ref(s)
        elif kind == "SELF":
            t.v = s.split()[-1]
        elif kind == "SAME":
            t.v = s.replace(" ", "")
        j = m.end()
        has_tail = kind in _TAIL_KINDS
        if has_tail and j < n and "\uac00" <= text[j] <= "\ud7a3":
            tm = TAIL.match(text, j)
            if tm and tm.end() > j:
                t.josa = tm.group()
                j = tm.end()
        toks.append(t)
        if has_tail:
            if j < n and text[j] == ".":
                toks.append(Tok("END", ".", pos=j))
                j += 1
            if j < n and text[j] == ",":
                toks.append(Tok("COMMA", ",", pos=j))
                j += 1
        i = j
    return toks


def stray_refs(toks):
    """참조처럼 보이지만 REF 토큰으로 소비되지 않은 조각 (렉싱 실패 지표)."""
    bad = []
    for t in toks:
        if t.kind == "WORD" and "제" in t.text and _STRAY_REF_RX.search(t.text):
            bad.append(t.text)
    return bad

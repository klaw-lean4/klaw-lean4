"""법령이 아닌 원문을 법령 레코드 꼴로 바꾼다 (#258).

헌재결정례(detc), 판례(prec), 법령해석례(expc), 행정심판례(decc), 조약(trty), 별표·서식(licbyl)을 klawc.parse_law_xml 이 내는
레코드와 같은 꼴로 바꾸면 링커, 구조 검사, 문장층, 충돌 검사, Lean 생성이 법령과 같은 코드로 돈다(`klawc all --doc <유형>`).
여기에는 판정이 없다. 어느 칸을 읽는지와 원문의 모양만 정한다.

판례·헌재·해석례·심판례 (CASE)
  그 문서가 스스로 내린 말만 읽는다: 판결요지·결정요지·재결요지·회답과 주문. 이유·전문·판시사항·질의요지에는 옮겨 적은 법 조문,
  당사자 주장, 질문이 섞여 있어 규범으로 읽지 않는다(skipped 로 건수만 남긴다).
  case_atom: 이 문서의 사안을 나타내는 원자. 사안은 형식화하지 않았으므로 규범마다 조건으로 붙인다. 그래서 이 규범이 낀 충돌은
  모든 상황에서 성립하는 B 가 되지 않는다.
  fams: 문서가 인용한 법령의 가족들. 요지·회답의 규범은 이 가족들에 넣어 같은 법령을 다룬 문서와, 그 법령의 규범에 맞댄다.
  주문은 당사자에게만 미치므로 문서 안에서만 본다.
조약 (trty)
  ktrty 가 조를 제1조부터 끊김 없이 읽은 조약만. 조약 안에서만 검사한다. 법률과의 위아래는 정하지 않는다(#190).
별표·서식 (licbyl)
  licbyl 목록에는 본문이 없고, 본문은 법령 XML 의 별표단위에 있다. 법령 XML 하나가 레코드 하나가 되고 별표 하나가 조 하나가 된다.
  표의 줄과 문장이 아닌 글(제목, 빈칸)은 형식화하지 않고 건수만 센다.
"""
import os
import re
from collections import Counter

CASE = ("detc", "prec", "expc", "decc")
KINDS = CASE + ("trty", "licbyl")
NAME = {"detc": "헌재결정례", "prec": "판례", "expc": "법령해석례", "decc": "행정심판례", "trty": "조약", "licbyl": "별표·서식"}
CASE_LEVEL = 9  # 규범의 위계 밖. 특별규정·상위법 해소 규칙은 같은 위계이거나 위쪽일 때만 쓰이므로 법령과 얽히지 않는다

# 조 코드 대신 쓰는 칸 코드: 칸 종류 × SEC + 번호 코드(artnum). 조 번호는 네 자리를 넘지 않으므로 겹치지 않는다
SEC = 100_000_000
SECTIONS = {1: "주문", 2: "판결요지", 3: "결정요지", 4: "재결요지", 5: "회답", 6: "별표", 7: "서식", 8: "부록"}
_SEC_OF = {v: k for k, v in SECTIONS.items()}
ANNEX_MIN = 6 * SEC  # 이 위의 조 코드는 별표·서식·부록이다
ORDER = _SEC_OF["주문"] * SEC  # 주문 칸의 코드

# 유형별: (ID 칸, 사건번호 칸, 날짜 칸, {읽는 칸: 칸 이름}, 주문을 담은 본문 칸, 읽지 않는 칸, 인용 법령을 더 찾을 칸)
SPEC = {
    "detc": ("헌재결정례일련번호", "사건번호", "종국일자", {"결정요지": "결정요지"}, "전문", ("판시사항", "전문", "심판대상조문"), ("참조조문", "심판대상조문")),
    "prec": ("판례정보일련번호", "사건번호", "선고일자", {"판결요지": "판결요지"}, "판례내용", ("판시사항", "판례내용"), ("참조조문",)),
    "expc": ("법령해석례일련번호", "안건번호", "해석일자", {"회답": "회답"}, None, ("질의요지", "이유"), ("안건명", "질의요지")),
    "decc": ("행정심판례일련번호", "사건번호", "의결일자", {"재결요지": "재결요지", "주문": "주문"}, None, ("청구취지", "이유"), ()),
}

_BR_RX = re.compile(r"<br\s*/?>|</p>", re.I)
_TAG_RX = re.compile(r"</?[A-Za-z][^>]*>")
_JUMUN_RX = re.compile(r"(?:[【\[]\s*주\s*문\s*[】\]]|^[ \t]*주\s{2,}문[ \t]*$)(?P<body>.*?)(?=[【\[]\s*이\s*유\s*[】\]]|^[ \t]*이\s{2,}유[ \t]*$)", re.S | re.M)
# 문단 머리: 줄 첫머리의 [1], 가., 1. (공백이나 줄 끝이 뒤따를 때만: '1.5배' 는 아니다)
_HEAD_RX = re.compile(r"^[ \t]*(?:\[\d{1,2}\]|[가-하]\.(?=\s)|\d{1,2}\.(?=\s))[ \t]*", re.M)
# 옛 판을 인용했다는 표지. 문서 어디든 있으면 그 문서의 '없는 조' 는 판을 모르는 것으로 본다(kcase 보다 넓게 거른다)
_OLD_RX = re.compile(r"(?<![가-힣])구\s*[「｢(]?\s*[가-힣]|(?:개정|폐지|제정)되기\s*(?:이\s*)?전|전의\s*것|종전의?\s")


def section_label(code):
    """칸 코드 → '판결요지', '별표 1의2'. 칸 코드가 아니면 None."""
    k = code // SEC
    if k not in SECTIONS:
        return None
    n = code % SEC
    return SECTIONS[k] + (f" {n // 1000}" + (f"의{n % 1000}" if n % 1000 else "") if n else "")


def plain(text):
    """HTML 줄바꿈은 줄바꿈으로, 다른 태그는 지운다. '<개정 …>' 은 태그가 아니므로 남는다."""
    return _TAG_RX.sub(" ", _BR_RX.sub("\n", text or "")).replace("&lt;", "<").replace("&gt;", ">").replace("&nbsp;", " ")


_POLITE_RX = re.compile(r"([가-힣])니다(?![가-힣])")


def _plain_end(m):
    c = m.group(1)
    if c == "습":
        return "다"            # 있습니다 → 있다 (않습니다는 아래에서 먼저 바꾼다)
    n = ord(c) - 0xAC00
    if n % 28 != 17:           # 받침 ㅂ 이 아니면 높임 어미가 아니다
        return m.group(0)
    if c in "입닙":            # 것입니다 → 것이다, 아닙니다 → 아니다
        return chr(ord(c) - 17) + "다"
    return chr(ord(c) - 13) + "다"   # 합니다 → 한다, 됩니다 → 된다, 봅니다 → 본다


def plain_style(text):
    """높임말 종결('…할 수 없습니다')을 평서형('…할 수 없다')으로. 해석례의 회답이 이렇게 쓴다. 문장 문법은 법령의 평서형만 안다.
    어미의 활용만 바꾸고 낱말은 바꾸지 않는다. '할 수는 없다' 의 보조사 '는' 도 뺀다.
    '하여야 할 것이다' 는 그대로 둔다: 의무를 단정한 것인지 미룬 것인지는 해석이므로 고르지 않고 형식화 실패로 센다."""
    t = _POLITE_RX.sub(_plain_end, text.replace("않습니다", "않는다"))
    return re.sub(r"(?<=수)는(?= (?:없다|있다))", "", t)


def blocks(text):
    """문단 머리([1], 가., 1.)로 나눈 글. 원문의 줄바꿈은 글 속에서 자유로이 나오므로 공백으로 잇는다."""
    cuts = [m.start() for m in _HEAD_RX.finditer(text)]
    if not cuts or cuts[0] > 0:
        cuts = [0] + cuts
    out = []
    for a, b in zip(cuts, cuts[1:] + [len(text)]):
        t = " ".join(_HEAD_RX.sub("", text[a:b], count=1).split())
        if t:
            out.append(t)
    return out


def jumun(text):
    """본문에서 주문. 이유 머리가 뒤따를 때만 읽는다(끝을 모르면 이유가 섞인다). 없으면 ''."""
    m = _JUMUN_RX.search(text)
    return m.group("body").strip() if m else ""


def section(name, paras, num=0, title=""):
    """칸 하나 = 조 하나. 문단에는 1부터 번호를 붙인다(원문의 번호가 아니라 이 칸에서의 순서)."""
    return {"code": _SEC_OF[name] * SEC + num, "title": title, "text": "", "deleted": False, "effective": "",
            "paras": [{"no": i, "text": t, "items": [], "deleted": False} for i, t in enumerate(paras, 1)]}


def _record(path, sha, **kw):
    return {"file": os.path.basename(path), "sha256": sha, "kind": "", "effective": "", "org": "", "articles": [], "amendment": "",
            "roundtrip_checked": 0, "roundtrip_ok": 0, "structure": "doc", "eff_clause": None, "addendum": "", "addendum_date": "",
            "add_signals": [], "annex_known": False, "annexes": [], **kw}


def _text(root, tag):
    return "\n".join(e.text for e in root.iter(tag) if e.text and e.text.strip())


def cited_names(kind, text, bare):
    """글이 인용한 법령 이름들. 판례·헌재의 참조조문은 「」 없이 쓰므로 bare 로 읽는다."""
    import kcase
    out = {n for n, *_ in kcase.extract_quoted(text)}
    if bare:
        out |= {n for n, *_ in kcase.extract_bare(text)}
    return {kcase.ALIAS.get(n.strip(), n.strip()) for n in out}


def parse_case(kind, root, path, sha):
    import kcase, ksemcheck
    id_tag, no_tag, date_tag, secs, whole, skip, extra = SPEC[kind]
    did = _text(root, id_tag).strip()
    if not did:
        return None  # 같은 PrecService 라도 판례와 심판례는 ID 칸이 다르다
    no = _text(root, no_tag).strip()
    arts, st = [], Counter()
    for tag, name in secs.items():
        t = plain_style(plain(_text(root, tag)))
        if t.strip():
            arts.append(section(name, blocks(t)))
    if whole:
        full = plain(_text(root, whole))
        j = jumun(full)
        if j:
            arts.append(section("주문", blocks(j)))
        elif full.strip():
            st["noOrder"] += 1
    for tag in skip:
        st["skipped:" + tag] += bool(_text(root, tag).strip())
    said = "\n".join(p["text"] for a in arts for p in a["paras"])
    refs = plain("\n".join(_text(root, t) for t in extra))
    names = cited_names(kind, said, True) | cited_names(kind, refs, True)
    return _record(path, sha, id=kind.upper() + did, name=f"{NAME[kind]} {no or did}", kind=NAME[kind], articles=arts, doc=kind,
                   doc_date=kcase.doc_date(_text(root, date_tag).strip()), old_version=bool(_OLD_RX.search(said + "\n" + refs)),
                   own_name="", level=CASE_LEVEL, case_atom=f"사안: {NAME[kind]} {no} ({did})",
                   fams=sorted({ksemcheck.family_key(n) for n in names}), doc_stats=dict(st))


def parse_trty(path, sha):
    import ktrty
    t = ktrty.parse_treaty(path)
    if t is None or not t["id"]:
        return None
    arts = []
    if t["contiguous"]:
        for a in ktrty.as_law(t)["articles"]:
            # 항의 호는 '가.', 목은 '(1)': 번호를 법령 레코드의 정수 코드로
            for p in a["paras"]:
                for k, it in enumerate(p["items"], 1):
                    it["no"] = k * 1000
                    it["subs"] = [{"no": j, "text": s["text"]} for j, s in enumerate(it["subs"], 1)]
            arts.append({"title": "", "effective": "", **a})
    st = {} if t["contiguous"] else {"noArticles": 1}  # 본문이 첨부파일에만 있거나 조 번호가 이어지지 않는다
    rat = t.get("ratified") or ""
    st["ratified:" + (rat or "unknown")] = 1
    return _record(path, sha, id="TRTY" + t["id"], name=t["name"] or f"조약 {t['no']}", kind="조약", effective=t["eff"],
                   articles=arts, doc="trty", doc_date=t["eff"], old_version=False, level=1, fam="조약" + t["id"],
                   ratified=rat, doc_stats=st)


# ---------------------------------------------------------------- 별표·서식
_TABLE_RX = re.compile(r"[─-╿]")  # 선 그리기 문자: 표의 줄
_BLOCK_RX = re.compile(r"^\s*(?:\d{1,2}\.(?!\d)|[가-하]\.|\d{1,2}\)|[가-하]\)|\(\d{1,2}\)|\([가-하]\)|[①-⑳※■◦○●□·∙\-*<\[]|비\s*고)")
_SENT_RX = re.compile(r"다\s*(?:\.|$)")
_WORD_RX = re.compile(r"[가-힣]+")
_MARK_RX = re.compile(r"^\s*(?:\d{1,2}\.(?!\d)|[가-하]\.|\d{1,2}\)|[가-하]\)|\(\d{1,2}\)|\([가-하]\)|[※■◦○●□·∙*])\s*")
_ANNEX_KIND = {"별표": "별표", "서식": "서식", "별지": "서식"}


def vocabulary(texts):
    """줄바꿈에 걸리지 않은 낱말의 집합. 줄 끝에서 잘린 낱말을 이을지 가르는 데 쓴다."""
    out = Counter()
    for t in texts:
        for line in t.split("\n"):
            ws = _WORD_RX.findall(line)
            out.update(ws[1:-1])
    return out


def join_wrapped(lines, vocab):
    """정해진 폭에서 잘린 줄들을 잇는다. 원문은 낱말 가운데서도 자르고 띄어쓰기를 남기지 않는다.
    앞 줄 끝 낱말과 뒷 줄 첫 낱말을 붙인 말이 같은 법령의 다른 곳에 있으면 붙이고, 아니면 띄운다."""
    out = lines[0].strip()
    for ln in lines[1:]:
        ln = ln.strip()
        a, b = re.search(r"[가-힣]+$", out), re.match(r"[가-힣]+", ln)
        glue = bool(a and b and vocab.get(a.group(0) + b.group(0)))
        out += ("" if glue else " ") + ln
    return " ".join(out.split())


def annex_blocks(text, vocab):
    """별표 본문 → (문장이 든 글 덩어리들, 집계). 표의 줄은 버리고 센다."""
    st, cur, out = Counter(), [], []

    def flush():
        if cur:
            t = _SPLIT_BRANCH_RX.sub(r"\1", _MARK_RX.sub("", join_wrapped(cur, vocab), count=1))
            if _SENT_RX.search(t):
                out.append(t)
            else:
                st["notSentence"] += 1
            cur.clear()
    for line in text.split("\n"):
        if not line.strip():
            continue  # 원문은 줄마다 빈 줄을 둔다: 빈 줄은 문단 경계가 아니다
        if _TABLE_RX.search(line):
            flush()
            st["tableLines"] += 1
            continue
        if _BLOCK_RX.match(line):
            flush()
        cur.append(line)
        if re.search(r"다\.\s*$", line):
            flush()
    flush()
    return out, st


def parse_licbyl(root, path, sha, artnum):
    g = lambda u, t: (u.findtext(t) or "").strip()
    lid = next((e.text.strip() for e in root.iter("법령ID") if e.text and e.text.strip()), "")
    name = next((e.text.strip() for e in root.iter("법령명_한글") if e.text and e.text.strip()), "")
    kind = next((e.text.strip() for e in root.iter("법종구분") if e.text and e.text.strip()), "")
    eff = next((e.text.strip() for e in root.iter("시행일자") if e.text and e.text.strip()), "")
    if not lid or not name:
        return None
    units = list(root.iter("별표단위"))
    texts = [u.findtext("별표내용") or "" for u in units]
    body = [e.text or "" for t in ("조문내용", "항내용", "호내용", "목내용") for e in root.iter(t)]
    vocab = vocabulary(texts + body)
    arts, st = [], Counter()
    for u, t in zip(units, texts):
        sec = _ANNEX_KIND.get(g(u, "별표구분"), "부록")
        st[sec] += 1
        bs, bst = annex_blocks(t, vocab)
        st.update(bst)
        try:
            num = artnum(g(u, "별표번호") or "0", g(u, "별표가지번호"))
        except ValueError:
            num = 0
        a = section(sec, bs, num, g(u, "별표제목"))
        a["text"], a["no_sem"] = a["title"], True  # 제목의 인용('제8조 관련')은 링커만 본다. 문장이 아니다
        arts.append(a)
    import ksemcheck
    return _record(path, sha, id="BYL" + lid, name=f"{name} 별표·서식", kind=kind, effective=eff, articles=arts, doc="licbyl",
                   doc_date=eff, old_version=False, own_name=name, level=ksemcheck.level_of(kind, name),
                   fam=ksemcheck.family_key(name), doc_stats=dict(st))


def parse(kind, root, path, sha, artnum):
    """원문 하나 → 법령 레코드. 그 유형의 문서가 아니면 None."""
    if kind in CASE:
        return parse_case(kind, root, path, sha)
    if kind == "trty":
        return parse_trty(path, sha)
    return parse_licbyl(root, path, sha, artnum)


# 줄바꿈에 끊긴 가지번호: '제25조의 6제1항' → '제25조의6제1항'. '제3조의 2개월' 은 건드리지 않는다
_SPLIT_BRANCH_RX = re.compile(r"(제\s?\d+조의)\s+(?=\d{1,2}(?:제\d|\s?(?:에|및|와|의|ㆍ|·|,|\)|제\d)))")


_OLD_AFTER_RX = re.compile(r"[^.()]{0,20}\([^)]{0,80}(?:개정|폐지|삭제)(?:되|하)?기? ?전")


def annex_doubt(text, start, end, rel):
    """별표 본문의 인용 하나를 현행 조로 단정할 수 없는 까닭. 없으면 ""."""
    if re.search(r"(?:종전|개정 ?전)(?:의|에)?\s*$", text[max(0, start - 12): start]) or _OLD_AFTER_RX.match(text[end: end + 110]):
        return "oldVersion"          # '종전의 법 제32조(법률 제○호로 개정되기 전의 것)'
    if re.match(r"항", text[end:]) and re.search(r"의\s?\d+$", text[start:end]):
        return "garbled"             # '제11조의2항': 가지번호인지 항인지 원문으로 가를 수 없다
    if rel and re.match(r"같은|동", text[start:end].lstrip()):
        q = text.rfind("「", 0, start)
        if q >= 0 and text[q:start].count(")") > text[q:start].count("("):
            return "sameLaw"         # 「갑법」 제1조(「을법」 제2조에서 준용하는 경우를 포함한다), 같은 법 …: 갑법인지 을법인지
    return ""


def unverifiable(law, dst, ref):
    """이어지지 않는 인용을 '없는 조' 라고 말할 수 없는 까닭. 말할 수 있으면 None."""
    k = law.get("doc")
    if k in CASE:
        if law["old_version"]:
            return "oldVersion"
        if ref.get("same_law"):
            return "sameLaw"         # '같은 법' 이 가리키는 법령은 글만으로 확정할 수 없다 (kcase 와 같은 기준)
        eff = re.sub(r"\D", "", dst.get("effective") or "")
        if not law["doc_date"] or len(eff) != 8 or law["doc_date"] < eff:
            return "versionUnknown"  # 문서 날짜에 시행 중이던 판을 현행 원문으로 알 수 없다
    if ref.get("doubt"):
        return ref["doubt"]
    if k == "licbyl" and ref.get("bare"):
        return "bareArticle"         # 별표 안의 계약서·약정이 쓰는 자기 조 번호일 수 있다
    if k == "trty":
        if dst["id"] != law["id"]:
            return "versionUnknown"  # 조약이 적은 국내법은 체결 당시의 판이다
        if not ref.get("explicit"):
            return "otherTreaty"     # 개정의정서의 '제27조' 는 고치는 협약의 조일 수 있다. '이 협약 제27조' 만 자기 조로 단정한다
        nums = sorted({a["code"] // 1000 for a in law["articles"]})
        if nums != list(range(1, len(nums) + 1)):
            return "gappedArticles"  # 조를 다 나누지 못한 조약(개정의정서가 옮겨 적은 조 제목 등): 없는 것과 못 읽은 것을 가를 수 없다
        if ref["dst_para"] or ref["dst_item"] or ref.get("dst_mok"):
            return "paraStyle"       # 조약의 항 번호는 적는 방식이 여럿이라, 읽지 못한 것과 없는 것을 가를 수 없다
    return None

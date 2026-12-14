#!/usr/bin/env python3
"""klawc: 대한민국 법령 컴파일러 (1~4단계 + Lean 코드 생성).

표준 라이브러리만 사용. 사람의 판단 없이 원문 스냅샷 → 진단 + Lean 프로젝트까지 한 번에 돈다.

  python3 klawc.py all --raw <raw/날짜 디렉터리> --out <출력 디렉터리>

단계
  1. parse   : 법제처 XML → 조·항·호·목 AST (out/ast/*.json)
  2. resolve : 본문의 인용을 절대 주소로 (같은 법, 법, 영, 「법령명」, 이 법, 상대 항·호)
  3. check   : 구조 진단 (없는 조문, 삭제된 조문, 없는 항·호 인용, 중복 조문번호, 위임 미이행 후보, 준용 순환)
  4. emit    : Lean 4 프로젝트 생성. 인용이 유효하다는 것과 각 구조 결함을 커널이 decide 로 증명.

등급
  A  : 원문 구조만으로 커널이 증명 (없는/삭제된 조문 인용, 없는 항·호, 중복 번호)
  M  : 기계적 신호, 증명 아님 (위임 미이행 후보, 준용 순환) — 결함이라 단정하지 않는다
"""
import argparse, copy, glob, json, os, pickle, re, sys, hashlib
from concurrent.futures import ThreadPoolExecutor
try:
    from lxml import etree as ET
    _HAS_LXML = True
except ImportError:
    import xml.etree.ElementTree as ET
    _HAS_LXML = False
try:
    import orjson as _orjson
    _loads = _orjson.loads
except ImportError:
    _orjson = None
    _loads = json.loads
from collections import defaultdict, Counter
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from kmem import Pool  # fork 전 gc.freeze (#180)
import kmem
import analysis
import kdocs

CIRCLED = {c: i + 1 for i, c in enumerate("①②③④⑤⑥⑦⑧⑨⑩⑪⑫⑬⑭⑮⑯⑰⑱⑲⑳㉑㉒㉓㉔㉕㉖㉗㉘㉙㉚㉛㉜㉝㉞㉟㊱㊲㊳㊴㊵㊶㊷㊸㊹㊺㊻㊼㊽㊾㊿")}
GANADA = "가나다라마바사아자차카타파하"

def norm(s):
    return "".join(s.split()) if s else ""

# 가운뎃점 네 가지(U+00B7 · , U+318D ㆍ, U+30FB ・, U+2027 ‧). 이름 찾기의 두 번째 단계에서만 한 글자로 맞춘다 (#179)
_DOTS_FOLD = str.maketrans({"·": "ㆍ", "・": "ㆍ", "‧": "ㆍ"})

def name_key(s):
    """가운뎃점 글자만 다른 이름을 같은 키로. norm() 결과(dst_name 등)는 바꾸지 않는다 (#179)."""
    return norm(s).translate(_DOTS_FOLD)

def fold_index(byname_id):
    """name_key → id. 같은 키를 쓰는 서로 다른 이름이 둘 이상이면 그 키는 넣지 않는다(어느 문서인지 모름, #179)."""
    groups = {}
    for n, i in byname_id.items():
        groups.setdefault(name_key(n), []).append(i)
    return {k: v[0] for k, v in groups.items() if len(set(v)) == 1}

def lookup_law(byname_id, fold_id, name, src_org="", byname_orgs=None):
    """정확한 이름이 먼저, 없으면 가운뎃점을 맞춘 키(겹치지 않을 때만). 이미 이어지던 인용의 dst 는 그대로다.
    같은 이름의 문서가 여럿이고 기관/지자체(org)가 있으면 같은 org의 유일한 문서로만 푼다(#239)."""
    if not name:
        return None
    if byname_orgs and name in byname_orgs:
        same = [i for i, o in byname_orgs[name] if src_org and o == src_org]
        return same[0] if len(same) == 1 else None
    i = byname_id.get(name)
    return i if i is not None else fold_id.get(name_key(name))

def txt(el, tag):
    x = el.find(tag)
    return (x.text or "").strip() if x is not None and x.text else ""

def artnum(no, branch=""):
    """'3', '2' → 3002 (제3조의2). 조문 번호를 자연수로: 커널 계산에 문자열을 쓰지 않기 위해."""
    n = int(no) if str(no).isdigit() else 0
    b = int(branch) if str(branch).isdigit() else 0
    return n * 1000 + b

def itemlabel(code):
    n, b = divmod(code, 1000)
    return f"제{n}호" + (f"의{b}" if b else "")

_ITEM_NO_RX = re.compile(r"(\d+)(?:의(\d+))?")

def item_no(ho):
    """호 번호. 원문 XML은 '제1호의2'를 <호번호>1.</호번호><호가지번호>2</호가지번호> 로 따로 준다."""
    m = _ITEM_NO_RX.match(txt(ho, "호번호"))
    if not m:
        return 0
    br = m.group(2) or txt(ho, "호가지번호")
    return artnum(m.group(1), br if br != "0" else "")

def artlabel(code):
    if code >= kdocs.SEC:
        return kdocs.section_label(code)  # 판결요지, 별표 1 같은 법령 아닌 원문의 칸 (#258)
    n, b = divmod(code, 1000)
    return f"제{n}조" + (f"의{b}" if b else "")

DELETED = re.compile(r"^\s*(제\d+조(의\d+)?\s*)?삭제\s*(<|〈|\[|$)")

# ---------------------------------------------------------------- 1. parse
INFO_TAGS = ("기본정보", "자치법규기본정보", "행정규칙기본정보")
ID_TAGS = ("법령ID", "자치법규ID", "행정규칙ID", "법령일련번호", "자치법규일련번호", "행정규칙일련번호")
NAME_TAGS = ("법령명_한글", "법령명한글", "자치법규명", "행정규칙명", "법령명")
KIND_TAGS = ("법종구분", "자치법규종류", "행정규칙종류", "법령구분명")
EFF_TAGS = ("시행일자", "시행일자_", "발령일자")
ART_SPLIT = re.compile(r"(?m)(?=^\s*제\s*\d+\s*조(?:\s*의\s*\d+)?\s*(?:\(|\s|$))")
PARA_SPLIT = re.compile(r"(?=[①-⑳㉑-㉟㊱-㊿])")
ITEM_SPLIT = re.compile(r"(?m)(?=^\s*\d+(?:의\d+)?\.\s)")

def first(el, tags, deep=True):
    if el is None:
        return ""
    for t in tags:
        x = el.find(t)
        if x is not None and x.text and x.text.strip():
            return x.text.strip()
    if deep:
        for t in tags:
            x = el.find(".//" + t)
            if x is not None and x.text and x.text.strip():
                return x.text.strip()
    return ""

_PARA_ITEM_HEAD_RX = re.compile(r"\s*(\d+)(?:의(\d+))?\.")
_PARA_CIRCLED_LEAD_RX = re.compile(r"^[①-㊿]\s*")
_ART_TEXT_HEAD_RX = re.compile(r"제\s*(\d+)\s*조(?:\s*의\s*(\d+))?\s*(?:\(([^)]*)\))?")
# #318: 장·절 표제 행('제2장 조직' 등)은 조가 아니다. Python \s 는 U+3000/U+00A0 를 이미 포함한다
_HEADING_LINE_RX = re.compile(r"^\s*제\s*\d+\s*(편|장|절)(\s|\u3000|\u00a0|$|<)", re.M)
# '제2장 내지 제5장' 인용 구간은 표제가 아닌 본문이다(측정: admrul 표제류 4만여 줄 중 본문 4줄)
_HEADING_REF_RANGE_RX = re.compile(r"제\s*\d+\s*(편|장|절)\s*내지\s*제\s*\d+\s*(편|장|절)")

def para_from_text(no, text):
    parts = ITEM_SPLIT.split(text)
    head, items = parts[0], []
    for p in parts[1:]:
        m = _PARA_ITEM_HEAD_RX.match(p)
        items.append({"no": artnum(m.group(1), m.group(2) or "") if m else 0, "text": p.strip(), "subs": []})
    return {"no": no, "text": head.strip(), "items": items, "deleted": bool(DELETED.search(_PARA_CIRCLED_LEAD_RX.sub("", head)))}

def articles_from_text(full):
    """구조 태그가 없는 본문(행정규칙 등): 원문 텍스트에서 조·항·호를 다시 세운다."""
    # #318: 장·절 표제 행을 줄 단위 제거. 제거하지 않으면 표제 행이 앞 조문 본문에 섞여 들어온다.
    # 중간 인용('제2장의', '제2편제1장')은 장·절 뒤에 공백이 없어 _HEADING_LINE_RX 가 거부한다.
    if _HEADING_LINE_RX.search(full):
        full = "\n".join(ln for ln in full.split("\n")
                         if not (_HEADING_LINE_RX.match(ln) and not _HEADING_REF_RANGE_RX.search(ln)))
    arts = []
    for chunk in ART_SPLIT.split(full):
        body = chunk.strip()
        m = _ART_TEXT_HEAD_RX.match(body)
        if not m:
            continue
        code = artnum(m.group(1), m.group(2) or "")
        paras = []
        ps = PARA_SPLIT.split(body[m.end():])
        if len(ps) > 1:
            for k, p in enumerate(ps[1:], 1):
                paras.append(para_from_text(CIRCLED.get(p.strip()[:1], k), p.strip()))
            head = body[: m.end()] + ps[0]
        else:
            pp = para_from_text(0, body[m.end():])
            if pp["items"]:
                pp["text"] = ""
                paras.append(pp)
            sep = pp["items"][0]["text"][:10] if pp["items"] else ""
            head = body if not sep else body[: m.end()] + body[m.end():].split(sep)[0]
        arts.append({"code": code, "title": m.group(3) or "", "text": head.strip(), "deleted": bool(DELETED.search(body)),
                     "paras": paras})
    return arts

def context_view(full):
    """전체 AST → 문맥 전용 AST. parse_law_xml(is_ctx=True) 가 만드는 값과 같게 맞춘다.
    파스 캐시가 다른 조각의 전체 AST 를 문맥으로 재사용할 때, 다시 읽지 않고 이 모양으로 바꾼다."""
    law = skeleton(copy.deepcopy(full))
    # 문맥 전용 파싱은 이 셋을 만들지 않는다 (skeleton() 만으로는 전체 AST 의 값이 남는다)
    law["eff_clause"] = None
    law["addendum_date"] = ""
    law.pop("add_signals", None)
    law["expiry"] = {"targets": [], "skipped": []}
    for x in law.get("annexes", []):
        x["title"] = ""
    return law

def skeleton(law):
    """문맥 전용 법령: 인용 대상 확인에 필요한 번호 구조만 남긴다."""
    law["context"] = True
    law["addendum"] = ""
    law["annexes"] = [{**x, "text": ""} for x in law.get("annexes", [])]
    for a in law["articles"]:
        # 과태료 조는 본문을 fine_text 에 따로 남긴다: 조례가 근거로 든 법률의 과태료 상한을 kfine 이 읽는다 (#170).
        # text 는 비우므로 다른 단계는 예전처럼 번호 구조만 본다
        paras = [(p["no"], " ".join([p["text"]] + [it["text"] for it in p["items"]]
                                    + [sb.get("text", "") for it in p["items"] for sb in it.get("subs", [])])) for p in a["paras"]]
        whole = " ".join([a["text"]] + [t for _, t in paras])
        if "과태료" in whole:
            a["fine_text"] = {"all": whole, "paras": paras}
        a["text"] = ""
        for p in a["paras"]:
            p["text"] = ""
            for it in p["items"]:
                it["text"] = ""
                it["subs"] = [{"no": s["no"], "text": ""} for s in it.get("subs", [])]
    return law

BODY_TAGS = frozenset(("조문내용", "조내용", "항내용", "호내용", "목내용"))
_DIGITS6_RX = re.compile(r"\d{6}")
_PARA_LEAD_RX = re.compile(r"^[①-㊿]\s*")
_NON_DIGIT_RX = re.compile(r"\D")
_FAM_SUF_RX = re.compile(r"(?:시행규칙|시행령)$")

def ast_text(art):
    """조 하나의 AST 에 남은 본문 텍스트 (조문내용, 항, 호, 목 순서)."""
    parts = [art["text"]]
    for p in art["paras"]:
        parts.append(p["text"])
        for it in p["items"]:
            parts.append(it["text"])
            parts += [sb["text"] for sb in it.get("subs", [])]
    return "".join(parts)

def roundtrip(unit, art):
    """Text 층 왕복: XML 조 단위의 본문을 이어 붙인 것과 파싱한 조·항·호·목을 이어 붙인 것이 공백을 빼고 같은가."""
    want = "".join((x.text or "") for x in unit.iter() if x.tag in BODY_TAGS)
    return norm(want) == norm(ast_text(art))

def parse_law_xml(path, is_ctx=False, part=None, doc=""):
    with open(path, "rb") as fh:
        raw = fh.read()
    root = ET.fromstring(raw)
    if doc and not is_ctx:  # 법령 아닌 원문을 같은 꼴의 레코드로 (#258)
        return kdocs.parse(doc, root, path, hashlib.sha256(raw).hexdigest(), artnum)
    info = None
    for t in INFO_TAGS:
        info = root.find(t)
        if info is not None:
            break
    if info is None:
        for t in INFO_TAGS:
            info = root.find(".//" + t)
            if info is not None:
                break
    has_info = info is not None
    if info is None:
        info = root
    # <기본정보>/<자치법규기본정보>/<행정규칙기본정보> 헤더 내부는 크기가 작으므로 항상 깊이 탐색하고,
    # 국가 법령(<법령><기본정보>)이 아닌 경우에만 루트에서 추가 탐색해 대용량 조례(>64KB)에서도 지자체기관명을 놓치지 않는다.
    org = first(info, ("지자체기관명",), deep=True)
    if not org and root.tag != "법령":
        org = first(root, ("지자체기관명",), deep=(not has_info or info.tag != "기본정보"))
    law = {
        "file": os.path.basename(path),
        "sha256": hashlib.sha256(raw).hexdigest(),
        "id": first(info, ID_TAGS) or (first(root, ID_TAGS) if not has_info else "") or os.path.splitext(os.path.basename(path))[0],
        "name": first(info, NAME_TAGS) or (first(root, NAME_TAGS) if not has_info else ""),
        "kind": first(info, KIND_TAGS) or (first(root, KIND_TAGS) if not has_info else ""),
        "effective": first(info, EFF_TAGS) or (first(root, EFF_TAGS) if not has_info else ""),
        "org": org or "",
        "articles": [],
        "amendment": "",
    }
    amendments = [(x.text or "").strip() for x in root.iter("개정문내용") if (x.text or "").strip()]
    if amendments:
        law["amendment"] = amendments[-1]
    jm = root.find("조문")
    units_ = (jm.findall("조문단위") if jm is not None else None) or list(root.iter("조문단위")) or (list(jm.iter("조")) if jm is not None else list(root.iter("조")))  # 부칙 안의 조는 본문이 아니다
    structured = [u for u in units_ if u.find("조문번호") is not None]
    law["roundtrip_checked"] = law["roundtrip_ok"] = 0
    if structured:
        for u in structured:
            if txt(u, "조문여부") not in ("조문", "", "Y"):
                continue  # 장·절 제목(전문). 자치법규는 Y/N
            no = txt(u, "조문번호")
            if len(no) == 6 and _DIGITS6_RX.fullmatch(no) and not txt(u, "조문가지번호"):
                code = artnum(str(int(no[:4])), str(int(no[4:])) if int(no[4:]) else "")  # 자치법규: 000102 = 제1조의2
            else:
                code = artnum(no, txt(u, "조문가지번호"))
            body = txt(u, "조문내용") or txt(u, "조내용")
            if not body.strip() and u.find("항") is None and u.find("호") is None:
                continue  # 내용 없는 빈 조 (자치법규 원문에 장 제목 자리로 들어간 것)
            note = txt(u, "조문참고자료")
            nd = note_date(note)  # 본문이 아니라 참고 칸에만 있는 조 단위 개정·이동 표지 (#209)
            nds = note_detc(note) if "헌" in note else []
            if u.find("항") is None and u.find("호") is None and body:
                fa = articles_from_text(body)  # 자치법규: 항·호가 조내용 텍스트 안에만 있다
                if len(fa) == 1 and fa[0]["code"] == code:
                    art = {"code": code, "title": txt(u, "조제목") or fa[0]["title"], "text": fa[0]["text"],
                           "deleted": fa[0]["deleted"], "paras": fa[0]["paras"], "effective": txt(u, "조문시행일자")}
                    if nd:
                        art["note_date"] = nd
                    if nds:
                        art["note_detc"] = nds
                    if roundtrip(u, art):
                        law["articles"].append(art)
                        law["roundtrip_checked"] += 1; law["roundtrip_ok"] += 1
                        continue
            art = {"code": code, "title": txt(u, "조문제목") or txt(u, "조제목"), "text": body,
                   "deleted": bool(DELETED.search(body)), "paras": [], "effective": txt(u, "조문시행일자")}
            if nd:
                art["note_date"] = nd
            if nds:
                art["note_detc"] = nds  # 법제처의 헌재 결정 주석: 주문 추출과 따로 세는 대조군 (#208)
            for h in u.findall("항"):
                hn = txt(h, "항번호")
                ptxt = txt(h, "항내용")
                para = {"no": CIRCLED.get(hn[:1], len(art["paras"]) + 1) if hn else len(art["paras"]) + 1,
                        "text": ptxt, "items": []}
                para["deleted"] = bool(DELETED.search(_PARA_LEAD_RX.sub("", ptxt)))
                for ho in h.findall("호"):
                    item = {"no": item_no(ho), "text": txt(ho, "호내용"), "subs": []}
                    for mok in ho.findall("목"):
                        mm = txt(mok, "목번호")[:1]
                        item["subs"].append({"no": GANADA.index(mm) + 1 if mm in GANADA else 0, "text": txt(mok, "목내용")})
                    para["items"].append(item)
                art["paras"].append(para)
            if not art["paras"]:  # 항 없이 호가 조문 바로 아래
                items = []
                for ho in u.findall("호"):
                    item = {"no": item_no(ho), "text": txt(ho, "호내용"), "subs": []}
                    for mok in ho.findall("목"):
                        mm = txt(mok, "목번호")[:1]
                        item["subs"].append({"no": GANADA.index(mm) + 1 if mm in GANADA else 0, "text": txt(mok, "목내용")})
                    items.append(item)
                if items:
                    art["paras"].append({"no": 0, "text": "", "items": items, "deleted": False})
            law["articles"].append(art)
            law["roundtrip_checked"] += 1; law["roundtrip_ok"] += roundtrip(u, art)
        law["structure"] = "xml"
    else:
        texts = [(x.text or "") for x in root.iter() if x.tag in ("조문내용", "조내용", "본문") and x.text]
        law["articles"] = articles_from_text("\n".join(texts))
        law["structure"] = "text"
        if not law["articles"] and "과징금" in law["name"]:
            # 조 없이 I. 1. 가. 로 나눈 과징금 고시: 산정 사슬의 자르는 문장을 찾도록 원문을 남긴다 (#224)
            law["plain_text"] = "\n".join(texts)
    make_skel = bool(is_ctx)
    if not make_skel and part and law["id"]:
        fam = _FAM_SUF_RX.sub("", norm(law["name"]))
        make_skel = (int(hashlib.md5(fam.encode()).hexdigest()[:8], 16) % part[1] != part[0])
    # 시행일·유효기간 조항(민법 제157조·제160조, #221): 이 판본의 공포(발령)일자·번호와 같은 부칙만 본다
    law["eff_clause"] = None if make_skel else own_eff_clause(root, info, law["effective"])
    # 부칙: 가장 최근 것만 (옛 부칙은 옛 조문 번호를 가리킨다). 문맥 전용(skeleton) 법령은 부칙을 쓰지 않는다.
    law["addendum"] = ""
    law["addendum_date"] = ""
    # 원문 XML 은 마지막 제정·전부개정 뒤의 부칙만 싣는다: 가장 이른 부칙 공포일이 지금 조 번호 체계의 시작일이다 (#208)
    law["base_date"] = min((d for d in (_NON_DIGIT_RX.sub("", txt(u, "부칙공포일자")) for u in root.iter("부칙단위")) if len(d) == 8),
                           default="")
    if not make_skel:
        adds = []
        for u in root.iter("부칙단위"):
            d = _NON_DIGIT_RX.sub("", txt(u, "부칙공포일자"))
            body = "\n".join((x.text or "") for x in u.iter("부칙내용") if x.text)
            if body:
                adds.append((d, body))
        # 부칙의 문언 신호(#142)는 모든 부칙에서 뽑는다. 최근 부칙만 남기는 addendum 과 달리 옛 부칙의 날짜도 본다.
        law["add_signals"] = [(d, k, info, q) for d, body in adds for k, info, q in text_signals(body)]
        if adds:
            best_add = max(adds)
            law["addendum"] = best_add[1]
            law["addendum_date"] = best_add[0]
    # 별표·서식: 구분 1 = 별표, 2 = 별지·서식. 번호 = 번호 × 1000 + 가지번호. 과태료가 든 표와 과징금 부과기준 표만
    # 본문을 남긴다(메모리, 과징금은 #224).
    law["annex_known"] = root.find("별표") is not None
    law["annexes"] = []
    for u in root.iter("별표단위"):
        kd = {"별표": 1, "별지": 2, "서식": 2}.get(txt(u, "별표구분"), 0)
        if kd:
            if make_skel:
                law["annexes"].append({"kind": kd, "code": artnum(txt(u, "별표번호"), txt(u, "별표가지번호")), "title": "", "text": ""})
            else:
                body = txt(u, "별표내용")
                law["annexes"].append({"kind": kd, "code": artnum(txt(u, "별표번호"), txt(u, "별표가지번호")), "title": txt(u, "별표제목"),
                                       "text": body if ("과태료" in body or "과징금" in txt(u, "별표제목")) else ""})
    # 부칙이 조항별로 정한 효력 기한(#214). 기준일과 무관한 값만 만든다: 지났는지는 mark_expired 가 기준일로 정한다
    law["expiry"] = {"targets": [], "skipped": []} if make_skel else expiry_clauses(root, info, law["articles"], units_)
    if make_skel and law["id"]:
        skeleton(law)
    return law

# ---------------------------------------------------------------- 2. resolve
CITE = re.compile(
    r"(?:「(?P<law>[^」]{1,80})」\s*(?:\([^)]{0,40}\)\s*)?(?:중\s*)?|(?P<rel>같은\s?법\s?시행(?:령|규칙)|같은\s?법|(?<![가-힣])이\s?(?:법|영|규칙|조례)|같은\s?영|같은\s?규칙|(?<![가-힣])(?:법|영|규칙|조례))\s*(?:중\s*)?)?"
    r"제(?P<a>\d+)조(?:의(?P<ab>\d+))?(?:\([^()]{1,40}\))?(?:\s*제(?P<p>\d+)항)?(?:\s*제(?P<i>\d+)호(?:의(?P<ib>\d+))?)?(?:\s*(?P<m>[가나다라마바사아자차카타파하])목)?")
DELEG = re.compile(r"(대통령령|총리령|[가-힣]+부령|부령|조례|규칙)(?:으로|로)\s*정(?:한다|하는|할|하여|하되)")
JUNYONG = re.compile(r"준용")
# 준용의 목적어일 때만 준용 간선이다: "제X조를 준용한다". "제X조에 따라 준용되는", 괄호 속 인용은 아니다
JUNYONG_OBJ = re.compile(r"^(?:\s|제\d+조(?:의\d+)?|제\d+항|제\d+호(?:의\d+)?|제\d+목|부터|까지|및|또는|와|과|ㆍ|·|,|각\s*호|의|규정|전단|후단|본문|단서|중|\([^()]*\)|「[^」]*」|같은\s*법|이\s*법)*(?:을|를)?\s*(?:각각\s*)?준용한다")
SUB_RX = re.compile(r'["“]([^"”]{1,30})["”](?:은|는)\s*["“]([^"”]{1,30})["”](?:으로|로)')

_JUN_THIS_CASE_RX = re.compile(r"준용한다\.?\s*이\s*경우")

def parse_subs(seg):
    """준용 문장 바로 뒤의 '이 경우 "A"는 "B"로 본다' 치환쌍. 없으면 빈 목록."""
    i = seg.find("준용한다")
    rest = seg[i:] if i >= 0 else ""
    if not _JUN_THIS_CASE_RX.match(rest) or "본다" not in rest:
        return []
    return [[a.strip(), b.strip()] for a, b in SUB_RX.findall(rest[: rest.index("본다") + 2])]

def in_paren(text, pos):
    return text.count("(", 0, pos) > text.count(")", 0, pos)
_QNAME_MAX = 80  # 「」 안 이름의 최대 길이
LAWNAME_RX = re.compile(r"「([^」]{1,%d})」" % _QNAME_MAX)
# 조문 바로 앞이 '「X」(' (#61). '$'는 search(text, pos, m_start)의 endpos(=조문 시작)에서 맞는다.
_QUOTED_PAREN_RX = re.compile(r"「([^」]{1,%d})」\s*[（(]\s*$" % _QNAME_MAX)
# 위 정규식을 찾을 창: '「' + 이름 + '」' + '(' (3자) 에 괄호 앞뒤 공백을 더한 길이가 창 안이어야 한다.
# 정규식의 \s* 는 제한이 없고, 공백 상한은 이 창 크기가 정한다: 공백 합계 ≤ 87 - len(이름).
# 이름이 상한(80자)일 때 7자이고, 짧은 이름은 더 많은 공백도 받는다(시험 _qw). 이름 안·괄호 앞뒤의 줄바꿈도 공백이다
# 7은 관측값이 아니라 여유값이다: #63 서버 집계에서 바뀐 18건은 「X」 와 괄호 사이 공백이 모두 0자였다
_QPAREN_WS_MAX = 7
_QUOTED_PAREN_WIN = _QNAME_MAX + 3 + _QPAREN_WS_MAX
# 「X」 뒤 건너뛴 괄호가 조문 목록일 때 안의 조도 같은 법의 인용으로 덧붙인다 (#64): '(제132조 및)', '(제10조, 제12조)'.
# 해설이 섞인 '(제132조 기준)' 같은 목록 아닌 괄호는 손대지 않는다
_PAREN_ARTS_RX = re.compile(
    r"^\s*제\d+조(?:의\d+)?"
    r"(?:\s*(?:,|·|ㆍ|및|또는|그리고)\s*제\d+조(?:의\d+)?)*"
    r"\s*(?:,|·|ㆍ|및|또는|그리고)?\s*$")
_PAREN_IN_CITE_RX = re.compile(r"」\s*\(([^()]{1,40})\)")
_PAREN_ART_RX = re.compile(r"제(\d+)조(?:의(\d+))?")
# 관계어 마커 바로 뒤 괄호('이 법(제8조는 제외한다)', '같은 법 시행규칙(제7조제3항 …)') (#65).
# '$'는 search(text, pos, m_start)의 endpos(=인용 제N조 시작)에서 맞는다. 창은 가장 긴 마커 '같은 법 시행규칙'(9자) + 공백 여유.
_REL_PAREN_RX = re.compile(r"((?:같은\s?법\s?시행(?:령|규칙))|(?:같은\s?법)|(?:이\s?(?:법|영|규칙|조례))|(?:같은\s?영)|(?:같은\s?규칙))\s*[（(]\s*$")
_REL_PAREN_WIN = 24
BARE_LAW = re.compile(r"((?:[가-힣ㆍ·]+\s?){1,8}?)\s*$")
QUOTED = re.compile(r'"[^"\n]{1,200}?"|“[^“”]{1,200}?”|‘[^‘’]{1,200}?’')

AMEND_NOTE = re.compile(r"\[[^\]]{0,80}(?:종전|본조신설|이동|전문개정|제목개정)[^\]]{0,80}\]|<[^>]{0,60}(?:개정|신설|이동)[^>]{0,60}>")

def mask_quotes(text):
    """인용부호 안 문구("제88조 내지 제93조"는 …로 본다)는 인용이 아니라 바꿔 읽을 문자열이다.
    개정 표지([종전 제18조는 제20조로 이동], <개정 2020.1.1>)도 인용이 아니다."""
    text = AMEND_NOTE.sub(lambda m: " " * len(m.group(0)), text)
    return QUOTED.sub(lambda m: m.group(0)[0] + " " * (len(m.group(0)) - 2) + m.group(0)[-1], text)

_ALT_BARE_RX = re.compile(r"([가-힣ㆍ·]{2,}(?:법|법률|령|규칙))\s*제\d+조")
_KOR_WORD_RX = re.compile(r"[가-힣ㆍ·]+")
_LAW_SUF_RX = re.compile(r"(?:법|법률|령|규칙|규정|조례)$")
_LAW_ONLY_SUF_RX = re.compile(r"(?:법|법률)$")
_AMEND_TEXT_RX = re.compile(r"다음과\s*같이\s*개정한다|일부개정|전부개정")
_AMEND_TAIL_RX = re.compile(r"일부개정법률\s*$|개정법률\s*$")
_EXT_LAW_RX = re.compile(
    r"(?:(?:^|[^가-힣])[가-힣ㆍ·]{2,}(?:법|법률|령|규칙|규정|의정서|협약|협정|헌장|정관|세칙|지침|요령)"
    r"|(?:^|[^가-힣])(?:학칙|강령))\s*$"
)
_SELF_DOC_TAIL_RX = re.compile(r"(?:^|[^가-힣])이\s*(?:법|영|규칙|조례|요령|지침|규정|세칙|강령|학칙)\s*$")
_ALIAS_PAREN_TAIL_RX = re.compile(r"\s*\(\s*이하[^)]{0,40}\)\s*(?:중\s*)?$")
_RANGE_GAP_RX = re.compile(r"부터|내지")
_SENT_DA_SPLIT_RX = re.compile(r"다\.\s")

def is_ext_law_before(text, pos):
    """조문 인용 바로 앞이 카탈로그 밖 외부 법령·문서 이름인지 판정 (#265)."""
    win = text[max(0, pos - 60): pos]
    win = _ALIAS_PAREN_TAIL_RX.sub("", win)
    if _SELF_DOC_TAIL_RX.search(win):
        return False
    return bool(_EXT_LAW_RX.search(win))

def alt_laws(text, pos, named, own):
    """「」 없이 쓴 조문 인용의 다른 읽기: 같은 문장 앞쪽에 이름이 나온 다른 법령들 (가까운 것부터).
    기본 읽기(자기 법)가 없는 조문을 가리킬 때만 쓴다 — 해석되는 읽기를 고르는 모호성 해소."""
    out = []
    for p0, nm in reversed(named):
        if p0 < pos and nm != own and nm not in out:
            out.append(nm)
    for mm in _ALT_BARE_RX.finditer(text, 0, pos):
        nm = mm.group(1)
        if nm != own and nm not in out:
            out.append(nm)
    return out[:4]

# 행정규칙 이름의 끝말 (#53). 일반명사이기도 해서('…기준은 별지로 한다') 말뭉치에 있는 이름과 완전히 같을 때만,
# 그리고 이름과 조문 사이에 공백만 있을 때만 받는다('철도차량기술기준(제11조제2항에 따른 …)'의 괄호 안 조는 자기 문서의 조).
# 조사가 붙은 꼴('…기준의 제1조', '…지침에 따른 제1조')은 일부러 받지 않는다: 오탐을 막는 쪽이다 (#59 리뷰)
_ADM_SUF_RX = re.compile(r"(?:지침|기준|고시|요령|지시|세칙|훈령|예규)$")

def bare_law_before(byname, text, pos, alias=None, dup=(), fold_id=None):
    """「」 없이 쓴 법령명: '민사소송법 제122조'. 앞쪽 단어들의 가장 긴 접미사가 알려진 법령명이면 그 법.
    이름 뒤 '(이하 …)' 괄호는 건너뛰고, 가운뎃점 정규화(fold_id)도 함께 본다 (#265).
    dup: 말뭉치에서 둘 이상의 문서가 쓰는 이름. 행정규칙 이름 분기는 이 이름을 고르지 않는다(어느 문서인지 모름, #59 리뷰)."""
    scan_pos = pos
    am = _ALIAS_PAREN_TAIL_RX.search(text, max(0, pos - 55), pos)
    if am:
        scan_pos = am.start()
    # 가운뎃점만 있는 낱말은 빈 낱말이 되므로 뺀다. 남기면 '…지침 ㆍ 제12조'가 이웃으로 판정된다 (#89 리뷰)
    spans = [(mm.start(), mm.end(), w) for mm in _KOR_WORD_RX.finditer(text, max(0, scan_pos - 60), scan_pos)
             if (w := mm.group(0).strip("ㆍ·"))]
    if spans and spans[-1][2] == "중":
        spans = spans[:-1]
    words = [w for _, _, w in spans]
    adjacent = bool(spans) and not text[spans[-1][1]: scan_pos].strip()  # 마지막 낱말 끝과 조문(또는 괄호) 사이가 공백뿐
    for k in range(min(8, len(words)), 0, -1):
        cand = "".join(words[-k:])
        in_cat = cand in byname or (fold_id is not None and name_key(cand) in fold_id)
        if in_cat and _LAW_SUF_RX.search(cand):
            return cand
        if alias and cand in alias:
            return alias[cand]
        # 별칭 뒤에 둔다: 별칭과 겹치면 예전처럼 별칭이 이긴다 (#59 리뷰)
        if adjacent and in_cat and _ADM_SUF_RX.search(cand):
            return None if cand in dup else cand
    return None
HEADING = re.compile(r"^\s*제\d+조(?:의\d+)?(?:\([^)]*\))?")

def units(law):
    """(조코드, 항번호, 호번호, 텍스트) — 인용을 찾을 단위."""
    for a in law["articles"]:
        if a.get("deleted"):
            continue
        yield a["code"], 0, 0, HEADING.sub("", a["text"], count=1)
        for p in a["paras"]:
            if p.get("deleted"):
                continue
            yield a["code"], p["no"], 0, p["text"]
            for it in p["items"]:
                yield a["code"], p["no"], it["no"], it["text"] + " " + " ".join(s["text"] for s in it["subs"])

def parent_names(name):
    """시행령 → 모법, 시행규칙 → 시행령·모법."""
    n = norm(name)
    out = {}
    if n.endswith("시행령"):
        out["법"] = n[: -3]
    if n.endswith("조례시행규칙"):
        out["조례"] = n[: -4]
    if n.endswith("시행규칙"):
        out["영"] = n[: -4] + "시행령"
        out["법"] = n[: -4]
    return out

# '같은 조 제7항'·'이 항' 은 나열 사이에 와도 앞 인용의 법령을 바꾸지 않는다 (#193)
REL_TOK = re.compile(r"(?:같은|이|동)\s?(?:조|항|호)(?![가-힣])|제\d+(?:항|호)(?:의\d+)?|[가나다라마바사아자차카타파하]목|\s*\([^)]{0,80}\)|\(|전단|후단|본문|단서|각\s?호\s?외의\s?부분|각\s?(?:호|목|항)|의\s?규정")
ALIAS_DEF = re.compile(r"「([^」]{1,80})」\s*(?:\([^)]{0,30}\)\s*)?\(\s*이하\s*[\"“]([^\"”]{1,20})[\"”]\s*(?:이)?라\s?한다")
ADDENDA_BEFORE = re.compile(r"부칙\s*(?:\([^)]{0,40}\)\s*)?$")
# 나열 사이 글: 접속어만 있으면 앞 인용의 법령을 잇는다. '제10조제1항부터 제3항까지, 같은 조 제7항, 제26조' 처럼
# 항 범위와 '같은 조' 를 지우고 나면 접속어가 넷 이상 남을 수 있다 (#193)
LIST_GAP = re.compile(r"^\s*(?:(?:및|또는|·|ㆍ|,|부터|까지|에서|내지|와|과|이나|나|그리고)\s*){0,6}$")
REL_PI = re.compile(r"(?P<same>(?:같은|이|동)\s?(?:조|항)\s*)?(?:제(?P<p>\d+)항(?:\s*제(?P<i>\d+)호(?:의(?P<ib>\d+))?(?:\s*(?P<m1>[가나다라마바사아자차카타파하])목)?)?|(?<![\d항])제(?P<i2>\d+)호(?:의(?P<ib2>\d+))?(?:\s*(?P<m2>[가나다라마바사아자차카타파하])목)?)(?!\s*(?:의\s*\d+\s*)?(?:서식|증|표))")
# '별지 제3호서식', '법률 제12345호', '고시 제2020-1호' 같은 문서 번호는 조문 인용이 아니다
_FRAG_TOK_RX = re.compile(r"본문|단서|전단|후단|각\s?호\s?외의\s?부분|\s*\([^)]{0,80}\)")
NOT_REL_BEFORE = re.compile(r"(?:같은\s?표|비고|전조|전항|전호|별표\s*\d+(?:의\d+)?|부칙|별지|별표|서식|법률|령|규칙|고시|훈령|예규|조례|공고|지침|규정|결정|사건|등록|허가|면허|번호)\s*$")

# 조약 본문에서 다른 조약의 조: '헌장 제3조', '빈 협약 제5조'. '이 협약 제5조'·'본 협정 제5조' 는 자기 조다 (#258)
_OTHER_TREATY_RX = re.compile(r"(?<!이 )(?<!이)(?<!본 )(?<!본)(?:협약|협정|조약|의정서|규약|헌장|규정|규칙|부속서|결의|선언)(?:\s*[0-9가-힣A-Z]{1,3})?(?:의)?\s*$")

# 서식 원문에서 닫는 낫표가 깨진 이름: '특별법? 제10조'. 이름을 다 읽지 못했으므로 자기 법령의 조로 보지 않는다 (#258)
_BROKEN_NAME_RX = re.compile(r"(?:법|법률|령|규칙|규정|조례)\s*[?？」｣』\ufffd]+\s*$")
_THIS_TREATY_RX = re.compile(r"(?<![가-힣])(?:이|본)\s?(협약|협정|조약|의정서|규약|헌장|약정)(?:의)?\s*$")
_TREATY_KIND_RX = re.compile(r"협약|협정|조약|의정서|규약|헌장|약정")

_RESOLVE_CTX = None

def _init_resolve_worker(ctx):
    global _RESOLVE_CTX
    _RESOLVE_CTX = ctx

def _resolve_one_law(l):
    byname_id, live_labels, dup_names, fold_id, byname_orgs = _RESOLVE_CTX
    refs, deleg, junyong = [], [], []
    lid = l["id"]
    lname = l["name"]
    src_org = l.get("org", "")
    # 법령 아닌 원문 (#258): 별표의 '제8조'·'이 영' 은 딸린 법령의 것이고(own_name), 판례의 '제3조'·'이 법' 은 어느 법인지 모른다('').
    doc = l.get("doc", "")
    own_name = l.get("own_name", lname)
    own = norm(own_name)
    own_id = lookup_law(byname_id, fold_id, own, src_org, byname_orgs) if "own_name" in l else lid

    def mkref(code, pno, ino, text, m0, m1, target, art, para, item, mok=0):
        if item // 1000 > 300 or para > 100 or art // 1000 > 2000:
            return {}
        ref = {"src": lid, "src_name": lname, "src_art": code, "src_para": pno, "src_item": ino,
               "dst_name": target, "dst_art": art, "dst_para": para, "dst_item": item, "dst_mok": mok,
               "quote": text[max(0, m0 - 30): m1 + 30],
               "dst": own_id if target == own else lookup_law(byname_id, fold_id, target, src_org, byname_orgs)}
        if doc == "trty" and mok and not item:
            ref["dst_item"], ref["dst_mok"] = mok * 1000, 0  # 조약의 '가.' 는 항 바로 아래의 호 자리다
        refs.append(ref)
        return ref

    par = parent_names(own_name)
    law_units = list(units(l))
    alias = {}
    for _c, _p, _i, _t in law_units:
        if "이하" in _t:
            for am in ALIAS_DEF.finditer(_t):
                alias[norm(am.group(2))] = norm(am.group(1))
    own_items = {(a["code"], p["no"]): bool(p["items"]) for a in l["articles"] for p in a["paras"]}
    own_treaty = (_TREATY_KIND_RX.findall(l["name"]) or [""])[-1] if doc == "trty" else ""
    last_explicit = None
    last_code = None
    # '같은 영'·'같은 규칙'의 대상: 이 조에서 마지막으로 인용한 '…령'·'…규칙' 문서 (#119 리뷰)
    # '같은 법 시행령 제7조 및 같은 영 제5조'에서 last_explicit 은 갑법이지만 '같은 영'은 갑법 시행령이다
    last_sub = {}
    for code, pno, ino, text0 in law_units:
        if code != last_code:
            last_explicit, last_code = None, code
            last_sub = {}
        if not text0 or text0.isspace():
            continue
        text = mask_quotes(text0)
        if _AMEND_TEXT_RX.search(text):
            text = " " * len(text)
        spans = []
        prev_end, prev_target, prev_ref = None, None, None
        bare_spans = set()
        qparen_end = None  # 「X」( 괄호 경로로 정한 첫 조의 괄호 닫는 자리 (#74)
        named = [(mm.start(), norm(mm.group(1))) for mm in LAWNAME_RX.finditer(text)] if "「" in text else []
        for m in CITE.finditer(text):
            defaulted = False
            chained_range = False
            paren_amb = False
            lawname, rel = m.group("law"), m.group("rel")
            m_start, m_end = m.start(), m.end()
            if named:
                before = [nm for p0, nm in named if p0 < m_start]
                if before:
                    last_explicit = before[-1]
            if ADDENDA_BEFORE.search(text[max(0, m_start - 50): m_start]) or _AMEND_TAIL_RX.search(text[max(0, m_start - 20): m_start]):
                spans.append((m_start, m_end, None, 0, 0)); prev_end = None
                continue
            bare = None if (lawname or rel) else bare_law_before(byname_id, text, m_start, alias, dup_names, fold_id)
            rel_paren = None
            in_qparen = qparen_end is not None and m_start < qparen_end
            qparen_end = None
            if not (lawname or rel):
                # '「X」(제10조, 제12조를 제외한다)': 「X」 바로 뒤 괄호의 첫 조문은 X 의 조다. X 가 말뭉치 이름일 때만 (#61).
                # 서식 이름처럼 말뭉치에 없는 X('「…회의록(붙임16)」(제12조제7항에 따라 …')는 예전처럼 둔다
                # 약칭(별칭표)은 보지 않는다: 약칭 「」 문제는 #65 에서 따로 다룬다. 같은 이름의 문서가 둘 이상이어도
                # 「X」 제N조 일반 인용과 같이 byname_id 그대로 쓴다(dup_names 는 「」 없는 행정규칙 이름에만, #59)
                # 이 경로는 괄호의 첫 조만 정한다. 둘째 조부터('제10조, 제12조')는 기존 나열 경로(LIST_GAP, prev_target)가
                # 첫 조의 대상을 이어받는다. '이 지침 제20조'처럼 관계어가 붙은 조는 rel 경로로 따로 간다(시험 _qm)
                # 한계: 괄호 안에 관계어 없이 X 가 아닌 조가 섞이면 그 조도 X 로 간다(원문만으로 가를 수 없음, 시험 _qm 에 고정)
                # 이 경로가 bare_law_before 결과보다 우선한다(시험 _qr2)
                pm = _QUOTED_PAREN_RX.search(text, max(0, m_start - _QUOTED_PAREN_WIN), m_start)
                if pm and lookup_law(byname_id, fold_id, norm(pm.group(1)), src_org, byname_orgs) is not None:
                    bare = norm(pm.group(1))
                    qparen_end = text.find(")", m_end)
                    qparen_end = None if qparen_end < 0 else qparen_end
                elif bare is None:
                    # '이 법(제8조는 제외한다)', '같은 법 시행규칙(제7조제3항 …)': 관계어 마커 바로 뒤 괄호의 첫 조문은
                    # 마커의 대상 것이다 (#65). 대상 판정은 rel 갈래와 같다: 이법/이영/이규칙/이조례 → 자기 문서,
                    # 같은법시행X → 마지막 명시 법 + 접미사, 같은 X → 마지막 명시 법. 같은 법의 선행자가 없으면
                    # 못 정리고 예전처럼 own 폴백(defaulted)이다. bare_law_before가 이미 법명을 찾았으면 그 법이
                    # 괄호 앞의 법이므로 건드리지 않는다. 둘째 조부터는 나열 경로(LIST_GAP, prev_target)가 잇는다.
                    # rel 갈래와 달리 last_explicit 을 갱신하지 않는다: '같은 법 시행규칙 제7조 … 같은 법 제3조'에서
                    # 둘째 '같은 법' 은 시행규칙이 아니라 선행 법(갑법)을 가리킨다.
                    rm = _REL_PAREN_RX.search(text, max(0, m_start - _REL_PAREN_WIN), m_start)
                    if rm:
                        r65 = norm(rm.group(1))
                        if r65 in ("이법", "이영", "이규칙", "이조례"):
                            rel_paren = own
                        elif last_explicit is not None and r65.startswith("같은법시행"):
                            rel_paren = last_explicit + r65[len("같은법"):]
                        elif r65 in ("같은영", "같은규칙") and last_sub.get(r65[2:]):
                            rel_paren = last_sub[r65[2:]]
                        elif last_explicit is not None and r65.startswith("같은"):
                            rel_paren = last_explicit
            if lawname:
                target = norm(lawname); last_explicit = target
                # 건너뛴 괄호가 조문 목록이면 안의 조도 같은 법의 인용으로 덧붙인다 (#64)
                pm64 = _PAREN_IN_CITE_RX.search(text, m_start, m_end)
                if pm64 and _PAREN_ARTS_RX.match(pm64.group(1)):
                    for am in _PAREN_ART_RX.finditer(pm64.group(1)):
                        a0 = pm64.start(1) + am.start()
                        a1 = pm64.start(1) + am.end()
                        mkref(code, pno, ino, text, a0, a1, target,
                              artnum(am.group(1), am.group(2) or ""), 0, 0)
            elif bare:
                target = bare; last_explicit = target
            elif rel_paren:
                target = rel_paren
            elif rel:
                r = norm(rel)
                if r in ("이법", "이영", "이규칙", "이조례"):
                    target = own
                elif r.startswith("같은법시행"):
                    if last_explicit is None:
                        spans.append((m_start, m_end, None, 0, 0)); prev_end = None
                        continue
                    target = last_explicit + r[len("같은법"):]
                elif r in ("같은영", "같은규칙") and last_sub.get(r[2:]):
                    target = last_sub[r[2:]]
                elif r.startswith("같은"):
                    if last_explicit is None:
                        spans.append((m_start, m_end, None, 0, 0)); prev_end = None
                        continue
                    target = last_explicit
                else:
                    target = par.get(r)
                    if target is not None and (lookup_law(byname_id, fold_id, target, src_org, byname_orgs) is None or (r == "법" and not _LAW_ONLY_SUF_RX.search(target))):
                        target = None
                    if target is None:
                        prev_end, prev_target = m_end, None
                        spans.append((m_start, m_end, None, 0, 0))
                        continue
                    last_explicit = target
            elif is_ext_law_before(text, m_start):
                spans.append((m_start, m_end, None, 0, 0)); prev_end, prev_target = m_end, None
                continue
            elif prev_end is not None and LIST_GAP.match(REL_TOK.sub("", text[prev_end: m_start])):
                target = prev_target
                # 「X」( 괄호 안에서 관계어 없이 이어진 둘째 조부터는 X 의 조인지 지금 문서의 조인지 원문으로 가를 수 없다 (#74).
                # 고르지 않는다: 대상은 지금처럼 X 로 두고, 지금 문서를 다른 읽기(alts)로 남긴다. 인용 검사는 X 에 그 조가
                # 없을 때만 alts 를 보므로, 두 읽기 모두에서 없는 조일 때만 danglingArticle 이 된다(status_note ok_ambig).
                if in_qparen and target is not None and target != own:
                    qparen_end = text.find(")", m_end)
                    qparen_end = None if qparen_end < 0 else qparen_end
                    paren_amb = True
                gap_clean = REL_TOK.sub("", text[prev_end: m_start])
                chained_range = bool(_RANGE_GAP_RX.search(gap_clean))
                if target is None:
                    spans.append((m_start, m_end, None, 0, 0)); prev_end = m_end
                    continue
            elif doc and _BROKEN_NAME_RX.search(text[max(0, m_start - 12): m_start]):
                spans.append((m_start, m_end, None, 0, 0)); prev_end, prev_target = m_end, None
                continue
            elif doc == "trty" and _OTHER_TREATY_RX.search(text[max(0, m_start - 30): m_start]):
                spans.append((m_start, m_end, None, 0, 0)); prev_end, prev_target = m_end, None
                continue
            else:
                target = own
                defaulted = True
            ref = mkref(code, pno, ino, text, m_start, m_end, target, artnum(m.group("a"), m.group("ab") or ""),
                        int(m.group("p")) if m.group("p") else 0,
                        artnum(m.group("i"), m.group("ib") or "") if m.group("i") else 0,
                        GANADA.index(m.group("m")) + 1 if m.group("m") else 0)
            if not ref:
                spans.append((m_start, m_end, None, 0, 0)); prev_end = None
                continue
            if doc == "trty" and own_treaty:
                tm = _THIS_TREATY_RX.search(text[max(0, m_start - 12): m_start])
                # 항공협정의 '이 협약 제90조' 는 시카고협약이다: 자기 이름의 종류와 같을 때만 자기를 가리킨다
                if tm and tm.group(1) == own_treaty:
                    ref["explicit"] = True
            if doc == "licbyl":
                why = kdocs.annex_doubt(text, m_start, m_end, bool(rel))
                if why:
                    ref["doubt"] = why
            # 별표 본문의 이름 없는 '제6조' 는 표준계약서·부록 약정 자신의 조일 수 있다. 제목의 '(제8조 관련)' 은 딸린 법령의 조다
            if doc == "licbyl" and pno and (defaulted or (prev_ref and prev_ref.get("bare") and not (lawname or bare or rel_paren or rel))):
                ref["bare"] = True
                bare_spans.add((m_start, m_end))
            if doc and rel and norm(rel).startswith("같은"):
                ref["same_law"] = True
            if defaulted:
                ref["alts"] = alt_laws(text, m_start, named, own)
            elif paren_amb:
                ref["alts"], ref["amb"] = [own], "paren_list"
            spans.append((m_start, m_end, target, ref["dst_art"], ref["dst_para"],
                          "i" if m.group("i") else ("p" if m.group("p") else "a")))
            tail_jun = text[m_end: m_end + 300]
            is_jun = bool(doc not in kdocs.CASE and ref["dst"] and "준용" in tail_jun and not in_paren(text, m_start)
                          and JUNYONG_OBJ.match(tail_jun))
            subs = parse_subs(text0[m_end: m_end + 400]) if is_jun else []
            if is_jun:
                ref["subs"] = subs
                junyong.append(ref)
            if chained_range and prev_ref and ref["dst"] and prev_ref.get("dst") == ref["dst"] and \
                    not (prev_ref["dst_para"] or prev_ref["dst_item"] or ref["dst_para"] or ref["dst_item"]):
                labels = live_labels.get(ref["dst"], {})
                try:
                    mids = analysis.art_range(artlabel(prev_ref["dst_art"]), artlabel(ref["dst_art"]), list(labels))
                except ValueError:
                    mids = []
                for lb in mids:
                    if labels[lb] in (prev_ref["dst_art"], ref["dst_art"]):
                        continue
                    r2 = mkref(code, pno, ino, text, m_start, m_end, target, labels[lb], 0, 0)
                    if r2:
                        r2["range"] = True
                        if is_jun:
                            r2["subs"] = subs
                            junyong.append(r2)
            prev_end, prev_target, prev_ref = m_end, target, ref
            if target and target != own:
                if target.endswith("령"):
                    last_sub["영"] = target
                elif target.endswith("규칙"):
                    last_sub["규칙"] = target
        if spans:
            masked_parts = []
            cur_p = 0
            for a0, a1, *_ in spans:
                if a0 > cur_p:
                    masked_parts.append(text[cur_p:a0])
                if a1 > cur_p:
                    st_p = max(a0, cur_p)
                    masked_parts.append(" " * (a1 - st_p))
                    cur_p = a1
            if cur_p < len(text):
                masked_parts.append(text[cur_p:])
            masked = "".join(masked_parts)
        else:
            masked = text
        anchors = list(spans)
        for m in REL_PI.finditer(masked):
            m_start, m_end = m.start(), m.end()
            if NOT_REL_BEFORE.search(masked[max(0, m_start - 8): m_start]):
                continue
            prev = None
            for an in anchors:
                if an[1] <= m_start and (prev is None or an[1] > prev[1]):
                    prev = an
            gap = masked[prev[1]: m_start] if prev is not None else ""
            chained = prev is not None and (bool(LIST_GAP.match(gap)) or (
                bool(LIST_GAP.match(_FRAG_TOK_RX.sub("", gap)))
                and len(prev) > 5 and prev[5] == ("p" if m.group("p") else "i")))
            tgt, art = own, code
            own_para0 = False
            same = (m.group("same") or "").replace(" ", "")
            if same.startswith("이"):
                chained = False
            if same and same[0] in "같동" and prev is not None:
                tgt, art = prev[2], prev[3]
            elif chained:
                tgt, art = prev[2], prev[3]
            if m.group("p"):
                para = int(m.group("p"))
                item = artnum(m.group("i"), m.group("ib") or "") if m.group("i") else 0
            else:
                item = artnum(m.group("i2"), m.group("ib2") or "")
                if same.endswith("항") and same[0] in "같동" and prev is not None:
                    para = prev[4]
                elif same.endswith("항"):
                    para = pno
                elif chained or (same and prev is not None):
                    para = prev[4]
                elif same:
                    para = pno
                else:
                    para = pno if own_items.get((code, pno)) else 0
                    own_para0 = pno == 0 and bool(own_items.get((code, 0)))
                if not para and not own_para0:
                    anchors.append((m_start, m_end, tgt, art, 0, "i"))
                    continue
            if tgt is None:
                anchors.append((m_start, m_end, None, 0, para, "i")); continue
            mk = m.group("m1") or m.group("m2")
            r = mkref(code, pno, ino, text, m_start, m_end, tgt, art, para, item, GANADA.index(mk) + 1 if mk else 0)
            if r:
                r["relative"] = True
                if prev is not None and (prev[0], prev[1]) in bare_spans:
                    r["bare"] = True
            anchors.append((m_start, m_end, tgt, art, para, "p" if m.group("p") and not m.group("i") else "i"))
        for m in () if doc in kdocs.CASE else DELEG.finditer(text0):
            deleg.append({"law": lid, "law_name": lname, "art": code, "para": pno, "to": m.group(1),
                          "quote": text[max(0, m.start() - 40): m.end() + 10]})
    return refs, deleg, junyong

def resolve(laws, jobs=None):
    byname_id = {norm(l["name"]): l["id"] for l in laws}
    byname_all = {}
    for l in laws:
        byname_all.setdefault(norm(l["name"]), []).append((l["id"], l.get("org", "")))
    byname_orgs = {n: v for n, v in byname_all.items() if len(v) > 1 and any(o for _, o in v)}
    seen = Counter(norm(l["name"]) for l in laws)
    dup_names = frozenset(n for n, k in seen.items() if k > 1)  # 이름이 같은 문서가 둘 이상 (#59 리뷰)
    live_labels = {l["id"]: {artlabel(a["code"]): a["code"] for a in l["articles"] if not a["deleted"]} for l in laws}
    active = [l for l in laws if not l.get("context")]
    fold_id = fold_index(byname_id)
    for n in byname_orgs:
        fold_id.pop(name_key(n), None)
    ctx = (byname_id, live_labels, dup_names, fold_id, byname_orgs)
    refs, deleg, junyong = [], [], []
    if len(active) >= 64 and (jobs is None or jobs > 1):
        n_workers = min(jobs or (os.cpu_count() or 4), len(active))
        with Pool(n_workers, initializer=_init_resolve_worker, initargs=(ctx,)) as pool:
            for r_l, d_l, j_l in pool.imap(_resolve_one_law, active, chunksize=32):
                refs += r_l; deleg += d_l; junyong += j_l
    else:
        _init_resolve_worker(ctx)
        for l in active:
            r_l, d_l, j_l = _resolve_one_law(l)
            refs += r_l; deleg += d_l; junyong += j_l
    return refs, deleg, junyong

# 별표·별지 인용. 다른 법령의 별표("법 별표 1", "「X」 별표 2")는 이름이 앞에 붙으므로 건너뛴다.
ANNEX_A = re.compile(r"(?<![가-힣])별표\s*(\d+)(?:\s*의\s*(\d+))?")
ANNEX_B = re.compile(r"(?<![가-힣])별지\s*제\s*(\d+)\s*호(?:\s*의\s*(\d+))?\s*서식")
ANNEX_OTHER = re.compile(r"(?:법률|법|령|영|규칙|조례|규정|」)\s*$")
ANNEX_AFTER_CITE = re.compile(r"(?:법|영|령|규칙|조례)\s*제\d+조(?:의\d+)?(?:\s*제\d+항)?(?:\s*제\d+호)?\s*(?:및|또는|,|·)?\s*$")

def annex_refs(laws):
    """본문이 자기 법령의 별표·별지를 가리키는 인용. 별표 목록(별표 요소)이 있는 원문만 대상이다."""
    out = []
    for l in laws:
        if l.get("context") or not l.get("annex_known"):
            continue
        for code, pno, ino, text0 in units(l):
            if "별표" not in text0 and "별지" not in text0:
                continue
            text = mask_quotes(text0)
            if _AMEND_TEXT_RX.search(text):
                continue
            for rx, kd in ((ANNEX_A, 1), (ANNEX_B, 2)):
                for m in rx.finditer(text):
                    window = text[max(0, m.start() - 80): m.start()]
                    window = _SENT_DA_SPLIT_RX.split(window)[-1]
                    # 앞에 다른 법령(「」, 법·영 제N조)을 부른 같은 문장이면 그 법령의 별표일 수 있다: 판단 보류
                    if ANNEX_OTHER.search(window[-12:]) or "」" in window or ANNEX_AFTER_CITE.search(window):
                        continue
                    out.append({"law": l["id"], "law_name": l["name"], "art": code, "para": pno, "item": ino, "kind": kd,
                                "annex": artnum(m.group(1), m.group(2) or ""), "quote": text[max(0, m.start() - 30): m.end() + 30]})
    return out

# ---------------------------------------------------------------- 3. check
def art_matches(a, r):
    """조문 사본 하나가 인용을 만족하는가. Lean Art.matches 와 같은 판정:
    항 번호 0 의 호·목은 삭제되지 않은 어느 항에 있든 본다. 목 인용에는 호 번호도 있어야 한다."""
    if a["deleted"]:
        return False
    para, item, mok = r["dst_para"], r["dst_item"], r.get("dst_mok", 0)
    if mok and not item:
        return False
    if para:
        ps = [p for p in a["paras"] if p["no"] == para]
        if not ps or all(p.get("deleted") for p in ps):
            return False
    pool = [p for p in a["paras"] if not p.get("deleted") and (not para or p["no"] == para)]
    if item and not any(i["no"] == item for p in pool for i in p["items"]):
        return False
    if mok and item and not any(sb["no"] == mok for p in pool for i in p["items"] if i["no"] == item for sb in i.get("subs", [])):
        return False
    return True

def ref_resolves(idx, dst, r):
    return any(art_matches(a, r) for a in idx.get(dst, {}).get(r["dst_art"], ()))

def index(laws):
    idx = {}
    for l in laws:
        arts = defaultdict(list)
        for a in l["articles"]:
            arts[a["code"]].append(a)
        idx[l["id"]] = arts
    return idx

ADD_AMEND = re.compile(r"((?:제\d+조(?:의\d+)?(?:제\d+항)?(?:제\d+호(?:의\d+)?)?\s*(?:(?:및|,|·|ㆍ|부터|까지)\s*)?)+)의\s*개정\s*규정")
ADD_DATE = re.compile(r"\d{4}년\s*\d{1,2}월\s*\d{1,2}일")
ADD_EFF = re.compile(r"(\d{4}년\s*\d{1,2}월\s*\d{1,2}일|공포\s*후\s*\d+\s*(?:개월|년|일)[^,.]{0,15}날)부터\s*시행")
_ADD_SENT_SPLIT_RX = re.compile(r"(?<=다)\.\s*|시행하고,|시행하며,")
_ADD_ART_RX = re.compile(r"제(\d+)조(?:의(\d+))?(?:제(\d+)항)?")

# ---------------------------------------------------------------- 시행일·유효기간 (민법 제157조·제160조, #221)
# 부칙의 "이 법은 공포 후 6개월이 경과한 날부터 시행한다"를 민법의 기간 계산으로 날짜로 바꿔 법령정보의 시행일자와
# 견준다. 계산은 lean/KLawC/Core/Period.lean 과 같은 정의이고, 어긋난다는 주장은 커널 decide 로 닫는다(Periods.lean).
_EFF_SUBJ = r"이\s*(?:법률|법|영|규칙|조례|훈령|예규|고시|규정|지침|령|공고|지시|요령|기준)(?:은|는)"
_EFF_N_RX = re.compile(_EFF_SUBJ + r"\s*(?:공포|발령)(?:한\s*날|일)?\s*(?:후|로부터|부터)\s*(\d+)\s*(일|개월|월|년)\s*(?:이|가)?\s*(?:경과한|지난)\s*날\s*(?:부터|로부터)\s*시행한다")
_EFF_P_RX = re.compile(_EFF_SUBJ + r"\s*(?:공포|발령)한\s*날\s*(?:부터|로부터)\s*시행한다")
_EFF_D_RX = re.compile(_EFF_SUBJ + r"\s*(\d{4})\s*[년.]\s*(\d{1,2})\s*[월.]\s*(\d{1,2})\s*일?\.?\s*(?:부터|로부터)\s*시행한다")
_VALID_RX = re.compile(_EFF_SUBJ + r"\s*(공포|발령|시행)한\s*날\s*(?:부터|로부터)\s*(\d+)\s*(일|개월|월|년)\s*간?\s*(?:효력을\s*가진다|유효하다)")
_ADD_HEAD_RX = re.compile(r"^\s*부\s*칙\s*(?:<[^>]*>|\((?:제\s*\d|개정)[^)]*\))?\s*")
_ADD_OTHER_RX = re.compile(r"^\s*부\s*칙\s*\((?!제\s*\d|개정)")  # 부칙(정부조직법): 다른 법률의 부칙(타법개정)
_ADD_SEG_RX = re.compile(r"(?=부\s*칙\s*[<(（])")
_EFF_UNIT = {"일": "days", "개월": "months", "월": "months", "년": "years"}


def _d8(s):
    s = _NON_DIGIT_RX.sub("", s or "")
    return (int(s[:4]), int(s[4:6]), int(s[6:8])) if len(s) == 8 else None


def own_eff_clause(root, info, effective):
    """이 판본 자신의 부칙(공포일자·번호가 기본정보와 같은 것)의 시행일 조항과 유효기간 조항. 없으면 None.

    타법개정 판본의 부칙(부칙(정부조직법) <…>)은 다른 법률의 시행일이므로 보지 않는다.
    자치법규는 부칙 하나에 모든 부칙이 이어 붙어 있어, 부칙공포일자가 공포일자와 같을 때 마지막 조각만 본다."""
    prom = _d8(first(info, ("공포일자", "발령일자")))
    pno = _NON_DIGIT_RX.sub("", first(info, ("공포번호", "발령번호"))).lstrip("0")
    eff = _d8(effective)
    if not prom or not eff or eff[0] == 9999:  # 자치법규 시행일자 9999.12.31. 은 모름 표시
        return None
    body = None
    for u in root.iter():
        if u.tag not in ("부칙단위", "부칙") or u.find("부칙공포일자") is None:
            continue
        if _d8(txt(u, "부칙공포일자")) != prom:
            continue
        c = "\n".join((x.text or "") for x in u.iter("부칙내용") if x.text)
        if u.tag == "부칙" and u.find("부칙단위") is None and root.find(".//자치법규기본정보") is not None:
            segs = [x for x in _ADD_SEG_RX.split(c) if x.strip()]
            body = segs[-1] if segs else c
        elif _NON_DIGIT_RX.sub("", txt(u, "부칙공포번호")).lstrip("0") == pno:
            body = c
    if not body or _ADD_OTHER_RX.match(body):
        return None
    flat = re.sub(r"\s+", " ", _ADD_HEAD_RX.sub("", body.strip(), count=1))
    out = {"prom": list(prom), "eff": list(eff)}
    m = _EFF_N_RX.search(flat)
    if m and m.start() < 40:
        out.update(form="elapsed", n=int(m.group(1)), unit=_EFF_UNIT[m.group(2)])
    else:
        m = _EFF_D_RX.search(flat)
        dt = [int(m.group(1)), int(m.group(2)), int(m.group(3))] if m and m.start() < 40 else None
        if dt and 1 <= dt[2] <= days_in(dt[0], dt[1]):  # "2015년 00월 00일" 자리 표시자, 달력에 없는 날(invalidDate)은 빼고
            out.update(form="date", date=dt)
        elif dt:
            m = None
        else:
            m = _EFF_P_RX.search(flat)
            if m and m.start() < 40:
                out["form"] = "prom"
    if "form" in out:
        out["proviso"] = "다만" in flat[m.end():m.end() + 8]
        out["text"] = flat[m.start():m.end()]
    v = _VALID_RX.search(flat)
    if v:
        out["valid"] = {"from": v.group(1), "n": int(v.group(2)), "unit": _EFF_UNIT[v.group(3)], "text": v.group(0)}
    return out if ("form" in out or "valid" in out) else None


# lean/KLawC/Core/Period.lean 과 같은 정의. 날짜는 (연, 월, 일).
def p_succ(x):
    y, m, d = x
    if d < days_in(y, m):
        return (y, m, d + 1)
    return (y, m + 1, 1) if m < 12 else (y + 1, 1, 1)


def p_pred(x):
    y, m, d = x
    if 1 < d:
        return (y, m, d - 1)
    return (y, m - 1, days_in(y, m - 1)) if 1 < m else (y - 1, 12, 31)


def p_add_days(n, x):
    for _ in range(n):
        x = p_succ(x)
    return x


def p_shift_months(x, k):
    y, m, d = x
    t = m - 1 + k
    return (y + t // 12, t % 12 + 1, d)


def p_month_end(s, k):
    c = p_shift_months(s, k)
    return p_pred(c) if c[2] <= days_in(c[0], c[1]) else (c[0], c[1], days_in(c[0], c[1]))


def p_expiry(s, n, unit):
    if unit == "days":
        return p_add_days(max(n - 1, 0), s)
    return p_month_end(s, n if unit == "months" else 12 * n)


def p_elapsed_day(p, n, unit):
    """"p 후 n 단위가 경과한 날" (제157조 초일 불산입, 제159조 말일 종료, 제160조 역 계산)."""
    return p_succ(p_expiry(p_succ(p), n, unit))


def p_last_day(p, n, unit, zero_hour):
    return p_expiry(p if zero_hour else p_succ(p), n, unit)


def period_faults(laws, date=""):
    """시행일 조항과 시행일자의 어긋남(effectiveDate), 기준일 전에 끝난 유효기간(validityExpired). 신호 M.

    effectiveDate: 부칙 시행일 조항을 민법 제157조·제159조·제160조로 계산한 날이 기본정보 시행일자와 다르다.
    validityExpired: "공포한 날부터 N년간 효력을 가진다"의 말일이 초일 산입·불산입 두 읽기 모두에서 기준일보다 앞선다."""
    out, basis = [], _d8(date)
    for l in laws:
        c = l.get("eff_clause")
        if l.get("context") or not c:
            continue
        base = {"grade": "M", "law": l["id"], "law_name": l["name"], "art": 0, "para": 0, "item": 0}
        prom, eff = tuple(c["prom"]), tuple(c["eff"])
        if "form" in c:
            if c["form"] == "elapsed":
                exp, how = p_elapsed_day(prom, c["n"], c["unit"]), "elapsed"
            elif c["form"] == "date":
                exp, how = tuple(c["date"]), "date"
            else:
                exp, how = prom, "prom"
            if exp != eff:
                f = {**base, "kind": "effectiveDate", "form": how, "prom": list(prom), "eff": list(eff), "expect": list(exp),
                     "proviso": c["proviso"], "quote": c["text"],
                     "msg": f"부칙 '{c['text']}'에 따른 시행일은 {'.'.join(map(str, exp))}." +
                            ("(민법 제157조·제160조로 계산)" if how == "elapsed" else "") +
                            f"인데 법령정보 시행일자는 {'.'.join(map(str, eff))}.이다"}
                f["meta_is_prom"] = eff == prom  # 시행일자가 공포일과 같다: 자치법규 메타데이터에 흔한 기본값
                if how == "elapsed":
                    # 초일을 산입하면(제157조 본문과 다른 셈) 시행일자와 맞는가
                    f.update(n=c["n"], unit=c["unit"], first_day_counted=p_succ(p_expiry(prom, c["n"], c["unit"])) == eff)
                    if f["first_day_counted"]:
                        f["msg"] += ". 초일을 산입해 세면 시행일자와 같다"
                out.append(f)
        v = c.get("valid")
        if v and basis:
            start = eff if v["from"] == "시행" else prom
            ends = [p_last_day(start, v["n"], v["unit"], z) for z in (False, True)]
            if all(e < basis for e in ends):
                out.append({**base, "kind": "validityExpired", "start": list(start), "n": v["n"], "unit": v["unit"],
                            "basis": list(basis), "ends": [list(e) for e in ends], "quote": v["text"],
                            "msg": f"부칙 '{v['text']}'의 기간이 기준일 {'.'.join(map(str, basis))}. 전에 끝났다"
                                   f"(초일 불산입 {'.'.join(map(str, ends[0]))}., 산입 {'.'.join(map(str, ends[1]))}.)"})
    return out


# ---------------------------------------------------------------- 조항별 효력 기한 (#214, M)
# 부칙의 "제53조제3항 및 제6항의 개정규정은 2022년 12월 31일까지 효력을 가진다"를 같은 법령의 조항에 잇는다.
# 법령 전체의 "공포한 날부터 N년간"(validityExpired)과 다르다: 날짜가 적혀 있고 조항 일부만 가리킨다.
# 문장 전체가 아래 꼴에 맞을 때만 잇고, 나머지는 이유와 함께 skipped 로 센다(추측하지 않는다).
_EXP_CAND_RX = re.compile(r"개정\s*규정.*?일까지(?:만)?\s*(?:그\s*)?(?:효력|유효)")
_EXP_SENT_SPLIT_RX = re.compile(r"(?<=다)\.\s*")
_EXP_HEAD_RX = re.compile(r"^\s*(?:제\d+조(?:의\d+)?\s*\((?P<title>(?:[^()]|\([^()]*\))*)\)\s*)?(?:[①-⑳㉑-㉟㊱-㊿]\s*)?(?:다만\s*,?\s*)?")
_EXP_RX = re.compile(r"(?:이\s*(?:법률|법|영|규칙|조례|훈령|예규|고시|규정|지침|령)\s*(?:의\s*)?)?(?P<list>제\d+조.*?)\s*의\s*개정\s*규정은\s*"
                     r"(?P<y>\d{4})년\s*(?P<m>\d{1,2})월\s*(?P<d>\d{1,2})일까지(?:만)?\s*(?:그\s*)?(?:효력을\s*(?:가진다|갖는다)|유효하다)\s*\.?\s*")
_EXP_REF_RX = re.compile(r"(?:제(\d+)조(?:의(\d+))?)?(?:제(\d+)항)?(?:제(\d+)호(?:의(\d+))?)?")
_EXP_SEP_RX = re.compile(r"및|또는|와|과|,|·|ㆍ")
_EXP_MOVE_RX = re.compile(r"\[[^\[\]]*(?:에서|로)\s*이동[^\[\]]*\]")
_EXP_SEG_DATE_RX = re.compile(r"^\s*부\s*칙\s*[<(（][^>)）]*?(\d{4})\s*\.\s*(\d{1,2})\s*\.\s*(\d{1,2})")


def _exp_ref(s, i, prev):
    """s[i:] 의 조·항·호 인용 하나: ((조, 항, 호), 끝 위치). 생략된 조·항은 앞 인용에서 잇는다. 못 읽으면 None.
    앞 인용과 단위가 맞지 않는 생략("제3조 및 제2항")은 어느 조의 항인지 모르므로 읽지 않는다."""
    m = _EXP_REF_RX.match(s, i)
    if m.end() == i:
        return None
    a, p, it = m.group(1), m.group(3), m.group(4)
    item = artnum(it, m.group(5) or "") if it else 0
    if a:
        return (artnum(a, m.group(2) or ""), int(p or 0), item), m.end()
    if prev is None or (p and not prev[1]) or (not p and not prev[2]):
        return None
    return (prev[0], int(p) if p else prev[1], item), m.end()


def expiry_list(s):
    """"제3조제1항 및 제3항, 제5조부터 제7조까지" → [(인용, 범위 끝 또는 None), …]. 단서·각 호·별표처럼 다른 말이 섞이면 None."""
    s, i, out, prev = re.sub(r"\s+", "", s), 0, [], None
    while True:
        r = _exp_ref(s, i, prev)
        if r is None:
            return None
        (lo, i), hi = r, None
        prev = lo
        if s.startswith("부터", i):
            r = _exp_ref(s, i + 2, lo)
            if r is None or not s.startswith("까지", r[1]):
                return None
            hi, i = r[0], r[1] + 2
            depth = lambda x: 3 if x[2] else 2 if x[1] else 1
            if depth(lo) != depth(hi) or lo[:depth(lo) - 1] != hi[:depth(hi) - 1] or not lo < hi:
                return None
            prev = hi
        out.append((lo, hi))
        if i == len(s):
            return out
        m = _EXP_SEP_RX.match(s, i)
        if not m:
            return None
        i = m.end()


def _exp_expand(lo, hi, arts):
    """본문에 살아 있는 조·항·호 가운데 인용(또는 범위)에 드는 것들. 호만 인용한 조(제5조제1호)는 항 0."""
    hi = hi or lo
    if not lo[1] and not lo[2]:
        return sorted({(a["code"], 0, 0) for a in arts if lo[0] <= a["code"] <= hi[0]})
    ps = [(a["code"], p) for a in arts if a["code"] == lo[0] for p in a["paras"] if not p.get("deleted")]
    if not lo[2]:
        return sorted({(c, p["no"], 0) for c, p in ps if lo[1] <= p["no"] <= hi[1]})
    return sorted({(c, p["no"], it["no"]) for c, p in ps if p["no"] == lo[1] for it in p["items"]
                   if lo[2] <= it["no"] <= hi[2] and not DELETED.search(_PARA_ITEM_HEAD_RX.sub("", it["text"], count=1))})


def _exp_marks(text, kinds=""):
    """개정 표지의 날짜들 'YYYYMMDD'. 제목개정은 내용을 고친 것이 아니라 뺀다. kinds 를 주면 그 종류만."""
    out = []
    for m in _AMEND_MARK_RX.finditer(text or ""):
        k = re.sub(r"\s+", "", m.group(0))[1:]
        if k.startswith("제목개정") or (kinds and not re.match(kinds, k)):
            continue
        out += [f"{d.group(1)}{int(d.group(2)):02d}{int(d.group(3)):02d}" for d in _YMD_RX.finditer(m.group(1))]
    return out


def _exp_last_mark(tgt, arts, notes):
    """(그 조항을 마지막으로 고친 개정 표지 날짜, 조 번호 이동 표지 날짜). 없으면 ''.
    항의 기한은 그 항의 표지로 본다: 같은 조의 다른 항만 뒤에 고친 것은 이 항의 재개정이 아니다.
    조 전체에 걸리는 표지([전문개정 …], [본조신설 …], 조문 머리의 <개정 …>, 조문참고자료)는 항·호에도 건다."""
    code, para, item = tgt
    marks, moves = [], []
    for a in arts:
        if a["code"] != code:
            continue
        body = [a["text"]] + [t for p in a["paras"] for t in [p["text"]] + [x["text"] for it in p["items"] for x in [it] + it.get("subs", [])]]
        whole = " ".join(body) + " " + notes.get(code, "")
        marks += _exp_marks(whole, "" if not para and not item else "전문개정|본조신설") + _exp_marks(a["text"]) + _exp_marks(notes.get(code, ""))
        for p in a["paras"]:
            if (para or item) and p["no"] == para:
                marks += _exp_marks(p["text"])
                for it in p["items"]:
                    if not item or it["no"] == item:
                        for x in [it] + it.get("subs", []):
                            marks += _exp_marks(x["text"])
        for m in _EXP_MOVE_RX.finditer(whole):
            ds = [f"{d.group(1)}{int(d.group(2)):02d}{int(d.group(3)):02d}" for d in _YMD_RX.finditer(m.group(0))]
            moves.append(max(ds) if ds else "99999999")  # 날짜 없는 이동 표지: 부칙보다 앞인지 모르므로 뒤로 본다
    return max(marks, default=""), max(moves, default="")


def addenda(root):
    """부칙마다 (공포일 (연, 월, 일) 또는 None, 본문). 자치법규는 한 칸에 이어 붙은 부칙을 조각으로 나누고
    조각 머리의 날짜를 쓴다(조각이 여럿인데 머리에 날짜가 없으면 None)."""
    ordin = root.find(".//자치법규기본정보") is not None
    for u in root.iter():
        if u.tag not in ("부칙단위", "부칙"):
            continue
        groups, d = [], None
        for c in u:
            if c.tag == "부칙공포일자":
                d = _d8(c.text)
                groups.append((d, []))
            elif c.tag == "부칙내용" and c.text:
                if not groups:
                    groups.append((None, []))
                groups[-1][1].append(c.text)
        for d, ts in groups:
            body = "\n".join(ts)
            segs = [x for x in _ADD_SEG_RX.split(body) if x.strip()] if ordin else [body]
            if len(segs) == 1:
                yield d, segs[0]
                continue
            for x in segs:
                m = _EXP_SEG_DATE_RX.match(x)
                yield (tuple(int(g) for g in m.groups()) if m else None), x


def expiry_clauses(root, info, articles, units_=()):
    """부칙이 정한 조항별 효력 기한: {"targets": [...], "skipped": [...]}.

    targets: {art, para, item, expires, prom, mark, quote}. 같은 조항에 기한이 둘 이상이면 가장 늦은 것.
    skipped 의 why: otherLaw(「」·다른 법령의 부칙), unread(꼴이 다름), proviso(바로 뒤에 "다만"), noDate(부칙 공포일 모름·
    달력에 없는 날짜), noTarget(본문에 그 조항이 없음), reamended(부칙 뒤에 다시 고침), moved(부칙 뒤에 조 번호 이동),
    rewritten(부칙 뒤 전부개정 판본)."""
    arts = [a for a in articles if not a.get("deleted")]
    notes = defaultdict(str)
    for u in units_:
        t = " ".join((x.text or "") for x in u.iter("조문참고자료"))
        if t.strip():
            notes[artnum(txt(u, "조문번호"), txt(u, "조문가지번호"))] += " " + t
    rewritten = _d8(first(info, ("공포일자", "발령일자"))) if "전부개정" in first(info, ("제개정구분", "제개정구분명")) else None
    best, skipped = {}, []
    for prom, body in addenda(root):
        if "개정" not in body:
            continue
        flat = re.sub(r"\s+", " ", body.strip())
        other = bool(_ADD_OTHER_RX.match(flat))
        sents = _EXP_SENT_SPLIT_RX.split(_ADD_HEAD_RX.sub("", flat, count=1))
        for k, sent in enumerate(sents):
            if not _EXP_CAND_RX.search(sent):
                continue
            def skip(why, tgt=None):
                skipped.append({"why": why, "prom": list(prom) if prom else None, "quote": sent.strip()[:240],
                                **(dict(zip(("art", "para", "item"), tgt)) if tgt else {})})
            hm = _EXP_HEAD_RX.match(sent)
            m = _EXP_RX.fullmatch(sent, hm.end())
            if other or "「" in sent:
                skip("otherLaw"); continue
            refs = expiry_list(m.group("list")) if m else None
            if refs is None:
                skip("unread"); continue
            if k + 1 < len(sents) and re.match(r"\s*(?:다만|단)\s*,", sents[k + 1]):
                skip("proviso"); continue  # 기한에 예외가 붙는다: 무엇이 남는지 정하지 않는다
            until = (int(m.group("y")), int(m.group("m")), int(m.group("d")))
            if prom is None or not 1 <= until[2] <= days_in(until[0], until[1]):
                skip("noDate"); continue
            if rewritten and prom < rewritten:
                skip("rewritten"); continue
            p8 = "%04d%02d%02d" % prom
            for lo, hi in refs:
                tgts = _exp_expand(lo, hi, arts)
                if not tgts:
                    skip("noTarget", lo)
                for t in tgts:
                    mark, move = _exp_last_mark(t, arts, notes)
                    if move > p8 or mark > p8:
                        skip("moved" if move > p8 else "reamended", t); continue
                    row = {"art": t[0], "para": t[1], "item": t[2], "expires": list(until), "prom": list(prom),
                           "mark": list(_d8(mark)) if mark else None, "quote": sent[hm.end():].strip()[:240]}
                    if t not in best or (best[t]["expires"], best[t]["prom"]) < (row["expires"], row["prom"]):
                        best[t] = row
    return {"targets": [best[t] for t in sorted(best)], "skipped": skipped}


def mark_expired(laws, date):
    """기한이 있는 법령에 l["expired"] = ((조, 항, 호, 기한, 기준일 전에 지났는가), …) 를 단다. 지난 것이 없거나 기준일이 없으면 달지 않는다.
    문장층 캐시는 이 값과 무관하고, 레코드 캐시는 문맥 서명(ksemcheck._ctx_sig)으로 갈린다."""
    basis = _d8(date)
    for l in laws:
        rows = tuple((t["art"], t["para"], t["item"], tuple(t["expires"]), tuple(t["expires"]) < basis)
                     for t in l.get("expiry", {}).get("targets", ())) if basis else ()
        if any(r[4] for r in rows):
            l["expired"] = rows


def expiry_faults(laws, date=""):
    """부칙이 정한 효력 기한이 기준일 전에 지난 조항이 본문에 있다(provisionExpired). 신호 M. 기한 당일은 아직 효력이 있다."""
    out, basis = [], _d8(date)
    for l in laws:
        if not basis or l.get("context"):
            continue
        for t in l.get("expiry", {}).get("targets", ()):
            if not tuple(t["expires"]) < basis:
                continue
            lab = artlabel(t["art"]) + (f"제{t['para']}항" if t["para"] else "") + (itemlabel(t["item"]) if t["item"] else "")
            dot = lambda d: ".".join(map(str, d)) + "."
            out.append({"grade": "M", "kind": "provisionExpired", "law": l["id"], "law_name": l["name"], **t, "basis": list(basis),
                        "msg": f"부칙({dot(t['prom'])})이 정한 {lab}의 효력 기한 {dot(t['expires'])}이 기준일 {dot(basis)} 전에 지났고, 그 조항이 본문에 있다"})
    return out


def expiry_summary(laws):
    """summary.json 의 expiry: 기한 문장을 이은 조항 수와, 잇지 않은 것의 이유별 수(분모)."""
    xs = [l["expiry"] for l in laws if not l.get("context") and l.get("expiry")]
    return {"targets": sum(len(x["targets"]) for x in xs), "unmarked": sum(t["mark"] is None for x in xs for t in x["targets"]),
            "skipped": dict(sorted(Counter(k["why"] for x in xs for k in x["skipped"]).items()))}


# ---------------------------------------------------------------- 문언 신호 (#142, M)
# 원문 문자열만으로 결정되는 신호. 띄어쓰기·낱말 선택처럼 판단이 드는 것은 다루지 않는다.
_SIG_RANK = {"조": 0, "항": 1, "호": 2, "목": 3}
_SIG_SEQ_RX = re.compile(r"(?:제\d+(?:조|항|호)(?:의\d+)?|[가-하]목)(?:제\d+(?:조|항|호)(?:의\d+)?|[가-하]목)+")
_SIG_UNIT_RX = re.compile(r"제\d+(조|항|호)(?:의\d+)?|[가-하](목)")
# 별표 안 구조("별표 2 가목제8호")와 문서 번호("군정법령제120호제2조")는 조문 인용이 아니다
_SIG_SEQ_SKIP_RX = re.compile(r"별표\s*\S*\s*$|(?:법령|법률|령|규칙|고시|훈령|예규|조례|공고)\s*$")
_SIG_DATE_RXS = (re.compile(r"(?<!\d)((?:19|20)\d{2})년\s*(\d{1,2})월\s*(\d{1,2})일"),
                 re.compile(r"(?<![\d.])((?:19|20)\d{2})\.\s*(\d{1,2})\.\s*(\d{1,2})\.(?!\d)"))
# 같은 어절 연속: 기능어만 본다. "가능한 한 한 곳"(한), "각 각"(띄어쓰기)은 바른 문장이거나 판단이 들어 뺀다
_SIG_DUP_RX = re.compile(r"(?<![^\s(])(및|또는|그|이|의|을|를|에|는|은|등)\s+\1(?=\s)")
_SIG_QUOTE_RX = re.compile(r"\"[^\"]*\"|“[^”]*”|「[^」]*」|‘[^’]*’|'[^']*'")
_SIG_DAYS = (31, 0, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31)


def days_in(y, m):
    """lean/KLawC/Core/Calendar.lean 의 daysIn 과 같은 정의."""
    if m == 2:
        return 29 if (y % 4 == 0 and (y % 100 != 0 or y % 400 == 0)) else 28
    return _SIG_DAYS[m - 1] if 1 <= m <= 12 else 0


def text_signals(text):
    """한 단위 본문에서 (종류, 내용, 원문 조각) 들. 종류: citeOrder, invalidDate, repeatedWord."""
    out = []
    for m in _SIG_SEQ_RX.finditer(text):
        rk = [_SIG_RANK[u.group(1) or u.group(2)] for u in _SIG_UNIT_RX.finditer(m.group(0))]
        if rk[0] == 3 or _SIG_SEQ_SKIP_RX.search(text[max(0, m.start() - 12):m.start()]):
            continue
        if any(b <= a for a, b in zip(rk, rk[1:])):
            out.append(("citeOrder", {"cite": m.group(0)}, text[max(0, m.start() - 30):m.end() + 30]))
    for rx in _SIG_DATE_RXS:
        for m in rx.finditer(text):
            y, mo, d = map(int, m.groups())
            if mo == 0 or d == 0:
                continue  # "6월 00일", "2017. 5. 0." 은 자리 표시자
            if d > days_in(y, mo):
                out.append(("invalidDate", {"date": [y, mo, d], "text": m.group(0)}, text[max(0, m.start() - 30):m.end() + 30]))
    tq = _SIG_QUOTE_RX.sub(lambda q: "Q" * len(q.group(0)), text)  # 인용 자리는 공백 아닌 같은 길이로: 뒤 조사가 홀로 서지 않게
    tq = "\n".join(ln if ("│" not in ln and "┃" not in ln) else " " * len(ln) for ln in tq.split("\n"))
    for m in _SIG_DUP_RX.finditer(tq):
        out.append(("repeatedWord", {"word": m.group(1)}, text[max(0, m.start() - 30):m.end() + 30]))
    return out

_CIRC_NO = "①②③④⑤⑥⑦⑧⑨⑩⑪⑫⑬⑭⑮⑯⑰⑱⑲⑳"
_SIG_MSG = {"citeOrder": lambda i: f"인용 '{i['cite']}'의 단위가 조 > 항 > 호 > 목 순서로 내려가지 않는다",
            "invalidDate": lambda i: f"날짜 '{i['text']}'은 달력에 없다({i['date'][1]}월은 {days_in(i['date'][0], i['date'][1])}일까지)",
            "repeatedWord": lambda i: f"같은 어절 '{i['word']}'가 잇달아 나온다"}


def _first_gap(nos):
    """1, 2, … 와 처음 어긋나는 자리: (앞 번호, 그 자리 번호). 맨 앞이 1이 아니면 (0, 첫 번호)."""
    for k, n in enumerate(nos):
        if n != k + 1:
            return (nos[k - 1] if k else 0), n
    return None


def signal_faults(laws):
    """#142 문언 신호(M): 인용 계층 순서, 달력에 없는 날짜, 같은 어절 연속, 항·호 번호 건너뜀. 문맥 전용 법령은 보지 않는다."""
    out = []
    for l in laws:
        if l.get("context"):
            continue
        base = {"grade": "M", "law": l["id"], "law_name": l["name"]}
        for code, pno, ino, text in units(l):
            for k, info, q in text_signals(text):
                out.append({**base, "kind": k, "art": code, "para": pno, "item": ino, **info, "quote": q, "msg": _SIG_MSG[k](info)})
        for d, k, info, q in l.get("add_signals", ()):
            out.append({**base, "kind": k, "art": 0, "para": 0, "item": 0, "addendum_date": d, **info, "quote": q,
                        "msg": f"부칙({d}): " + _SIG_MSG[k](info)})
        if l.get("doc"):
            continue  # 법령 아닌 원문의 문단 번호는 우리가 붙인 순서다 (#258)
        seen = Counter(a["code"] for a in l["articles"])
        for a in l["articles"]:
            if a.get("deleted") or seen[a["code"]] > 1:
                continue  # 같은 번호 사본이 여럿이면 어느 번호 열인지 가를 수 없다
            nos = [p["no"] for p in a["paras"] if p["no"]]
            if nos and nos[0] == 2 and "①" in a.get("text", ""):
                nos = [1] + nos  # 조문내용에 ①이 있고 항 요소는 ②부터
            gap = _first_gap(nos)
            if gap:
                f0 = lambda n: _CIRC_NO[n - 1] if 1 <= n <= len(_CIRC_NO) else str(n)
                out.append({**base, "kind": "paraJump", "art": a["code"], "para": 0, "item": 0, "numbers": nos,
                            "msg": f"원문 XML의 {artlabel(a['code'])} 항 번호가 " +
                                   (f"{f0(gap[0])} 다음 {f0(gap[1])}로 이어진다" if gap[0] else f"{f0(gap[1])}부터 시작한다")})
            for p in a["paras"]:
                its = [it["no"] for it in p["items"]]
                if not its or 0 in its:
                    continue
                bases = [n // 1000 for n in its if n % 1000 == 0]
                gap = _first_gap(bases)
                if gap:
                    where = artlabel(a["code"]) + (f" 제{p['no']}항" if p["no"] else "")
                    out.append({**base, "kind": "itemJump", "art": a["code"], "para": p["no"], "item": 0, "numbers": bases,
                                "msg": f"원문 XML의 {where} 호 번호가 " +
                                       (f"제{gap[0]}호 다음 제{gap[1]}호로 이어진다" if gap[0] else f"제{gap[1]}호부터 시작한다")})
    return out


def check(laws, refs, deleg, junyong, annex=(), date="", doc_stats=None):
    idx = index(laws)
    byid = {l["id"]: l for l in laws}
    faults, ok = [], []
    have = {l["id"]: {(a["kind"], a["code"]) for a in l.get("annexes", [])} for l in laws}
    for x in annex:  # 없는 별표·별지 인용
        if (x["kind"], x["annex"]) not in have[x["law"]]:
            nm = ("별표 " if x["kind"] == 1 else "별지 제") + f"{x['annex'] // 1000}" + (f"의{x['annex'] % 1000}" if x["annex"] % 1000 else "") + ("" if x["kind"] == 1 else "호서식")
            faults.append({"grade": "A", "kind": "danglingAnnex", "law": x["law"], "law_name": x["law_name"], "art": x["art"],
                           "para": x["para"], "item": x["item"], "dst": x["law"], "dst_art": 0, "annex_kind": x["kind"],
                           "annex_code": x["annex"], "quote": x["quote"], "msg": f"이 법령의 별표 목록에 없는 인용: {nm}"})
    # 중복 조문번호
    for l in laws:
        if l.get("context") or l.get("doc") == "licbyl":
            continue
        for code, arr in idx[l["id"]].items():
            if len(arr) > 1 and code:
                faults.append({"grade": "A", "kind": "duplicateArticle", "law": l["id"], "law_name": l["name"],
                               "art": code, "msg": f"{artlabel(code)}가 {len(arr)}번 나온다"})
    faults += signal_faults(laws)
    faults += period_faults(laws, date)
    faults += expiry_faults(laws, date)
    byname_chk = {norm(l["name"]): l for l in laws}
    # 인용 검사
    for r in refs:
        if r["dst"] is None:
            r["status"] = "external"; continue
        if r.get("alts") and not ref_resolves(idx, r["dst"], r):
            for nm in r["alts"]:
                al = byname_chk.get(nm)
                if al and ref_resolves(idx, al["id"], r):
                    r["dst"], r["dst_name"], r["status_note"] = al["id"], nm, "ok_ambig"
                    break
        src_doc = byid[r["src"]].get("doc")
        if src_doc and not ref_resolves(idx, r["dst"], r):  # 법령 아닌 원문: 옛 판을 인용했을 수 있으면 결함이라 하지 않는다 (#258)
            why = kdocs.unverifiable(byid[r["src"]], byid[r["dst"]], r)
            if why:
                r["status"] = "unverifiable"
                if doc_stats is not None:
                    doc_stats["ref:" + why] += 1
                continue
        arts = idx[r["dst"]].get(r["dst_art"])
        base = {"law": r["src"], "law_name": r["src_name"], "art": r["src_art"], "para": r["src_para"],
                "item": r["src_item"], "dst": r["dst"], "dst_name": byid[r["dst"]]["name"], "dst_art": r["dst_art"],
                "dst_para": r["dst_para"], "dst_item": r["dst_item"], "quote": r["quote"]}
        if not arts:
            r["status"] = "fault"; faults.append({"grade": "A", "kind": "danglingArticle", **base,
                "msg": f"「{byid[r['dst']]['name']}」 {artlabel(r['dst_art'])}는 없다"}); continue
        # 커널(Law.live / hasPara / hasItem)은 같은 번호의 모든 사본을 List.any 로 본다. 판정도 똑같이 한다.
        if all(a["deleted"] for a in arts):
            r["status"] = "fault"; faults.append({"grade": "A", "kind": "deletedArticle", **base,
                "msg": f"「{byid[r['dst']]['name']}」 {artlabel(r['dst_art'])}는 삭제되었다"}); continue
        if any(art_matches(a, r) for a in arts):
            r["status"] = "ok"; ok.append(r); continue
        # 사본 하나로는 만족하지 못한다: 원인을 가른다 (모든 사본의 항·호·목을 합쳐서 본다)
        para, item, mok = r["dst_para"], r["dst_item"], r.get("dst_mok", 0)
        live = [a for a in arts if not a["deleted"]]  # 커널의 Law.hasPara 등은 살아 있는 사본만 본다
        ps = [p for a in live for p in a["paras"] if p["no"] == para] if para else [p for a in live for p in a["paras"]]
        al = artlabel(r["dst_art"])
        if para and not ps:
            r["status"] = "fault"; faults.append({"grade": "A", "kind": "danglingPara", **base,
                "msg": f"{al}에는 제{para}항이 없다 (항 {max(len(a['paras']) for a in arts)}개)"}); continue
        if para and all(p.get("deleted") for p in ps):
            r["status"] = "fault"; faults.append({"grade": "A", "kind": "deletedPara", **base,
                "msg": f"{al} 제{para}항은 삭제되었다"}); continue
        ps_live = [p for p in ps if not p.get("deleted")]
        if item and not any(i["no"] == item for p in ps_live for i in p["items"]):
            r["status"] = "fault"; faults.append({"grade": "A", "kind": "danglingItem", **base,
                "msg": f"{al}" + (f" 제{para}항" if para else "") + f"에는 {itemlabel(item)}가 없다"}); continue
        if mok and (not item or not any(sb["no"] == mok for p in ps_live for i in p["items"] if i["no"] == item for sb in i.get("subs", []))):
            r["status"] = "fault"; faults.append({"grade": "A", "kind": "danglingMok", **base, "dst_mok": mok,
                "msg": f"{al}" + (f" 제{para}항" if para else "") + (f" {itemlabel(item)}에는 " if item else "에는 호 없이 ") + f"{GANADA[mok - 1]}목이 없다"}); continue
        # 조문 사본이 여럿이고 조건이 사본마다 나뉜 드문 경우: 커널 명세(사본 하나가 모두 만족)와 어긋난다. 결함이라 단정하지 않는다.
        r["status"] = "fault"; faults.append({"grade": "M", "kind": "copySplit", **base,
            "msg": f"{al}의 같은 번호 사본이 여럿이고 항·호·목 조건을 한 사본이 모두 만족하지 않는다"}); continue
    # 판례류·조약의 없는 조 인용: 커널이 닫는 사실은 같지만, 이름이 「」 없이 쓰이고 문서마다 판이 달라 신호(M)로만 낸다 (#258)
    for f in faults:
        if f["grade"] == "A" and byid[f["law"]].get("doc") in kdocs.CASE + ("trty",):
            f["grade"], f["kernel"] = "M", True
    # 기준일에 시행 중이 아닌 문안에서 나온 A 결함은 기준일 결함으로 말할 수 없다(스냅샷에는 법령마다 판본이 하나뿐이라
    # 시행 전 개정 판본이 들어온다). 출처·대상 판본의 시행일, 출처·대상 조의 조문시행일자 가운데 하나라도 기준일보다
    # 뒤이면 A 를 M 으로 내리고 그 사실을 붙인다. 커널 정리(_fault_)는 A 만 내므로 이 결함은 커널 진술에서 빠진다. (#136)
    # 99991231 같은 9999 년 값은 실제 시행일이 아니라 자리 표시자라 '모름'으로 보고 쓰지 않는다.
    date = _NON_DIGIT_RX.sub("", date or "")  # "2026-12-09"·"2026.12.09"도 YYYYMMDD로 맞춰 문자열 비교가 날짜 순서가 되게
    if date:
        def _after(v):
            d = _NON_DIGIT_RX.sub("", v or "")
            return d if len(d) == 8 and not d.startswith("9999") and d > date else ""
        def _art_after(law_id, code):
            return max((_after(a.get("effective")) for a in idx[law_id].get(code, [])), default="") if code else ""
        for f in faults:
            if f["grade"] != "A":
                continue
            why = []
            for side, lid, code in (("src", f.get("law"), f.get("art")), ("dst", f.get("dst"), f.get("dst_art"))):
                if not lid or lid not in byid:
                    continue
                eff = _after(byid[lid].get("effective"))
                if eff:
                    f[f"{side}_effective"] = eff
                    why.append(f"{'출처' if side == 'src' else '대상'} 판본 시행일 {eff}")
                aeff = _art_after(lid, code)
                if aeff:
                    f[f"{side}_art_effective"] = aeff
                    why.append(f"{'출처' if side == 'src' else '대상'} {artlabel(code)} 시행일 {aeff}")
            if why:
                f["grade"] = "M"
                f["msg"] += f" ({', '.join(why)}이 기준일 {date}보다 뒤: 기준일에 시행 중인 문안이 스냅샷에 없다)"
    # 위임 미이행 후보: 법률의 "대통령령으로 정한다"를 시행령이 한 번도 "법 제N조"로 받지 않음
    byname = {norm(l["name"]): l for l in laws}
    received = set((r["src"], r["dst"], r["dst_art"]) for r in refs if r["dst"])
    for d in deleg:
        if d["to"] != "대통령령":
            continue
        dec = byname.get(norm(d["law_name"]) + "시행령")
        if dec is None or dec.get("context"):
            continue
        if (dec["id"], d["law"], d["art"]) not in received:
            faults.append({"grade": "M", "kind": "delegationUnreceived", "law": d["law"], "law_name": d["law_name"],
                           "art": d["art"], "para": d["para"], "quote": d["quote"],
                           "msg": f"{artlabel(d['art'])}의 대통령령 위임을 「{dec['name']}」이 '법 {artlabel(d['art'])}'로 인용하지 않는다"})
    # 부칙: "제N조의 개정규정" 이 지금 법에 없는 조를 가리키면 A, 같은 조에 시행일이 둘 이상이면 M
    for l in laws:
        add = l.get("addendum") or ""
        if not add:
            continue
        dates = defaultdict(set)
        for sent in _ADD_SENT_SPLIT_RX.split(add):
            dm = ADD_EFF.search(sent)  # 시행일 문장만: "…의 개정규정은 2027년 1월 1일부터 시행" (적용례·특례의 날짜는 아니다)
            for m in ADD_AMEND.finditer(sent):
                for am in _ADD_ART_RX.finditer(m.group(1)):
                    code = artnum(am.group(1), am.group(2) or "")
                    if dm:
                        dates[(code, am.group(3) or "")].add(dm.group(1))
                    if code not in idx[l["id"]]:
                        faults.append({"grade": "A", "kind": "addendumDangling", "law": l["id"], "law_name": l["name"],
                                       "art": 0, "dst": l["id"], "dst_art": code, "quote": sent[:120],
                                       "msg": f"최근 부칙({l.get('addendum_date','')})이 가리키는 {artlabel(code)}의 개정규정이 본문에 없다"})
        for (code, pn), ds in dates.items():
            if len(ds) > 1:
                faults.append({"grade": "M", "kind": "addendumDateClash", "law": l["id"], "law_name": l["name"], "art": code,
                               "msg": f"최근 부칙이 {artlabel(code)}{'제'+pn+'항' if pn else ''}의 개정규정에 시행일을 둘 이상 준다: {sorted(ds)}"})
    # 준용 순환
    # 항 단위 그래프: (법, 조, 항). 항 없이 조 전체를 준용하면 (법, 조, 0) → 그 조의 모든 항
    g = defaultdict(dict)
    paras_of = defaultdict(dict)
    # 자기 자신을 가리키는 준용(같은 조·같은 항)은 간선으로 넣지 않는다. 순환이 아니라 문장 분석의 잔여물이다 (#5)
    for r in junyong:
        a = (r["src"], r["src_art"], r["src_para"])
        b = (r["dst"], r["dst_art"], r["dst_para"])
        if a == b:
            continue
        g[a][b] = None
        paras_of[(r["src"], r["src_art"])][r["src_para"]] = None
    # 보조 간선 (법, 조, 0) → (법, 조, 항). 다만 그 항이 자기 조 전체를 준용하면 그 항으로는 잇지 않는다.
    # 제6조제2항이 "제6조를 준용"하면 자기 아닌 나머지 항을 가리키므로, 2-노드 자기 순환은 허위다 (#5)
    for (lid, art), ps in paras_of.items():
        for p_ in ps:
            if p_ and (lid, art, 0) not in g[(lid, art, p_)]:
                g[(lid, art, 0)][(lid, art, p_)] = None
    def plabel(x):
        return f"{artlabel(x[1])}" + (f"제{x[2]}항" if x[2] else "")
    for scc in sorted(tarjan(g), key=min):
        if len(scc) > 1 or (scc[0] in g.get(scc[0], ())):
            # 대표 노드를 최소 튜플로 고르고, SCC 안의 실제 준용 간선(정렬된 인접 노드)을 따라 결정적 순서로 출력 (#206)
            rep = min(scc)
            scc_set = set(scc)
            order, seen = [], {rep}
            stack = [rep]
            while stack:
                u = stack.pop()
                order.append(u)
                for v in reversed(sorted(x for x in g.get(u, ()) if x in scc_set and x not in seen)):
                    seen.add(v)
                    stack.append(v)
            faults.append({"grade": "M", "kind": "junyongCycle", "law": rep[0], "art": rep[1],
                           "law_name": byid.get(rep[0], {}).get("name", ""),
                           "msg": "준용 순환: " + " → ".join(f"{byid.get(x[0],{}).get('name','?')} {plabel(x)}" for x in order)})
    return faults, ok

# ---------------------------------------------------------------- 헌재결정례 대조
# 판단은 주문에만 있다. 결정요지·판시사항·이유에는 반대의견과 사건 개요의 "헌법에 위반된다"가 섞인다 (#208).
# 순서가 중요하다: 한정 판단과 합헌을 먼저 가른다.
# "위반된다고 선언할 수 없다"(위헌 정족수 미달)와 "위반된다고 주장하면서"는 위헌 판단이 아니다.
# "위헌임을 확인한다"는 공권력 행사·불행사(입법 부작위 등)에 대한 주문이라 조문 대상으로 읽지 않는다.
DETC_RULING = [("한정위헌", re.compile(r"해석하는\s*한\s*헌법에\s*위반(?:된다|되고|되며)(?!고)")),
               ("한정합헌", re.compile(r"해석하는\s*한\s*헌법에\s*위반되지\s*아니(?:한다|하고|하며)")),
               ("위헌선언불가", re.compile(r"헌법에\s*위반된다고\s*선언할\s*수\s*없")),
               ("합헌", re.compile(r"헌법에\s*위반되지\s*아니(?:한다|하고|하며)")),
               ("위헌", re.compile(r"헌법에\s*위반(?:된다|되고|되며)(?!고)")),
               ("헌법불합치", re.compile(r"헌법에\s*합치(?:되지|하지)\s*아니(?:한다|하나|하고|하므로|하며)"))]
DETC_DEADLINE = re.compile(r"(\d{4})\.\s*(\d{1,2})\.\s*(\d{1,2})\.\s*(?:을|를)?\s*(?:시한으로|까지)")
_DETC_INTERIM = (("적용중지", re.compile(r"적용을\s*중지")), ("계속적용", re.compile(r"계속\s*적용")))
_DH = r"[^\S\n]*"  # 줄바꿈이 아닌 공백(전각 공백 포함)
# 주문 머리: 【주 문】·[주 문]은 어디서나, 괄호 없는 "주 문"은 줄 첫머리에서만. 끝은 이유 머리
_DETC_JUMUN_RX = re.compile(
    r"(?:[\[【]" + _DH + "주" + _DH + "문" + _DH + r"[\]】]|(?:^|\n)" + _DH + "주" + _DH + r"문(?=[^\S\n]|\n))(.*?)"
    r"(?=[\[【]" + _DH + "이" + _DH + "유" + _DH + r"[\]】]|\n" + _DH + "이" + _DH + r"유(?:" + _DH + r"\n|[^\S\n]{2,}|[^\S\n]+\d)|$)", re.S)
# 문장(…다.)과, 한 문장 안 판단 사이의 이음("…위반되고, …", "…아니하며, …")에서 자른다
_DETC_SENT_RX = re.compile(r"(?<=다)\.(?=\s|$)|(?<=[고며])\s*,(?=\s)")
_DETC_ART_RX = re.compile(r"제(\d+)조(?:의(\d+))?")
_DETC_MASK_RXS = (re.compile(r"‘[^’]*’"), re.compile(r"“[^”]*”"), re.compile(r'"[^"\n]*"'), re.compile(r"'[^'\n]*'"),
                  re.compile(r"\([^()]*\)"))
_DETC_PHRASE_RX = re.compile(r"[‘“\"']([^’”\"'\n]{2,200})[’”\"']")
_DETC_OLD_RX = re.compile(r"^\s*\([^()]*전의\s*것")
_DETC_GU_RX = re.compile(r"(?<![가-힣])구\s*$")
_DETC_SUBUNIT_RX = re.compile(r"\s*(?:제(\d+)항(?:\s*(?:전문|후문|본문|단서|전단|후단))?)?(?:\s*제(\d+)호(?:의(\d+))?)?")
_DETC_PARTIAL_RX = re.compile(r"중|가운데|부분|전단|후단|본문|단서")
_DETC_QUAL_RX = re.compile(r"(?<![가-힣])(?:중|가운데)(?![가-힣])")
_DETC_UNIT_RX = re.compile(r",|(?<![가-힣])및(?![가-힣])|(?<=부분)(?:과|와)(?=\s)")  # "… 부분과 제3조 …"도 단위 경계

def _detc_mask(t):
    """인용부호·괄호 속을 같은 길이 공백으로: 위치를 지키며 대상이 아닌 조문 번호를 가린다."""
    out = list(t)
    for rx in _DETC_MASK_RXS:
        for m in rx.finditer(t):
            out[m.start():m.end()] = " " * (m.end() - m.start())
    return "".join(out)

def detc_jumun(fields):
    """주문 문자열. <주문> 칸이 있으면 그것, 없으면 전문의 주문 머리부터 이유 머리까지. 결정요지·판시사항은 쓰지 않는다."""
    if fields.get("주문", "").strip():
        return fields["주문"]
    m = _DETC_JUMUN_RX.search(fields.get("전문", ""))
    return m.group(1).strip() if m else ""

def _detc_law_before(byname, ms, pos):
    """ms[pos] 의 '제N조' 바로 앞에 붙은 법령명. 「」 안이거나, 공백 경계에서 시작하는 가장 긴 접미가 코퍼스 법령명인 것.
    (법령, '구' 접두 여부, 법령명 끝 위치) 또는 (None, False, pos)."""
    base = max(0, pos - 90)
    head = ms[base:pos].rstrip()
    name_end = base + len(head)
    if head.endswith("」"):
        i = head.rfind("「")
        l = byname.get(norm(head[i + 1:-1])) if i >= 0 else None
        return (l, bool(_DETC_GU_RX.search(head[:i])), name_end) if l else (None, False, pos)
    for m in [None] + list(re.finditer(r"\s+", head)):  # 앞에서부터: 가장 긴 접미
        st = m.end() if m else 0
        nm = norm(head[st:])
        if nm.startswith("구") and nm[1:] in byname and nm not in byname:
            return byname[nm[1:]], True, name_end
        if nm in byname:
            return byname[nm], bool(_DETC_GU_RX.search(head[:st])), name_end
    return None, False, pos

def detc_targets(jumun, byname):
    """주문 문장마다 (판단, 대상 목록). 대상은 {law, code, old, partial, phrases, unit, deadline, interim}.
    불합치의 시한·잠정적용 문장은 바로 앞 불합치 문장의 대상에 붙인다."""
    out, last_hbh = [], None
    for sent in _DETC_SENT_RX.split(jumun):
        if not sent.strip():
            continue
        ruling = next((k for k, rx in DETC_RULING if rx.search(sent)), None)
        dl = DETC_DEADLINE.search(sent)
        interim = next((k for k, rx in _DETC_INTERIM if rx.search(sent)), "")
        if ruling is None:
            if last_hbh is not None and (dl or interim):
                for t in last_hbh[1]:
                    if dl and not t["deadline"]:
                        t["deadline"] = f"{dl.group(1)}{int(dl.group(2)):02d}{int(dl.group(3)):02d}"
                    t["interim"] = t["interim"] or interim
            continue
        targets = []
        if ruling in ("위헌", "헌법불합치"):
            ms = _detc_mask(sent)
            cur, cur_old = None, False
            pos, open_qual = 0, False
            for unit_m in list(_DETC_UNIT_RX.finditer(ms)) + [None]:
                end = unit_m.start() if unit_m else len(ms)
                u0, u1, pos = pos, end, (unit_m.end() if unit_m else len(ms))
                if open_qual:
                    # 앞 단위의 '중 …'이 아직 '부분'으로 닫히지 않았다: "제19조 중 제7조 및 제10조의 죄에 관한 부분"
                    open_qual = "부분" not in ms[u0:u1]
                    continue
                q = _DETC_QUAL_RX.search(ms, u0, u1)
                qpos = q.start() if q else u1
                open_qual = bool(q) and "부분" not in ms[q.end():u1]
                for am in _DETC_ART_RX.finditer(ms, u0, u1):
                    if am.start() >= qpos:
                        break  # '중'·'가운데' 뒤는 대상을 좁히는 문구다. 거기 나온 법령명도 잇지 않는다
                    l, old, name_end = _detc_law_before(byname, ms, am.start())
                    if l is not None:
                        # 법령명과 조 사이 괄호: "(… 개정되기 전의 것)"이면 이미 바뀐 판이 대상이다
                        cur, cur_old = l, old or bool(_DETC_OLD_RX.search(sent[name_end:am.start()]))
                    if cur is None:
                        continue
                    if re.search(r"부칙\s*$", ms[max(u0, am.start() - 10):am.start()]):
                        continue
                    unit = sent[u0:u1].strip()
                    sub = _DETC_SUBUNIT_RX.match(ms, am.end(), u1)
                    targets.append({"law": cur, "code": artnum(am.group(1), am.group(2) or ""), "old": cur_old,
                                    "para": int(sub.group(1)) if sub and sub.group(1) else 0,
                                    "item": artnum(sub.group(2), sub.group(3) or "") if sub and sub.group(2) else 0,
                                    "partial": bool(_DETC_PARTIAL_RX.search(ms, am.end(), u1)),
                                    "phrases": _detc_phrases(sent, ms, am.end(), u1),
                                    "unit": unit[:200], "deadline": "", "interim": interim})
                    if dl and ruling == "헌법불합치":
                        targets[-1]["deadline"] = f"{dl.group(1)}{int(dl.group(2)):02d}{int(dl.group(3)):02d}"
                    break  # 한 단위의 대상은 첫 조 하나다. 뒤의 조("같은 법 제82조를 준용하지 아니한 것")는 대상을 좁히는 문구
        out.append((ruling, targets))
        if ruling == "헌법불합치":
            last_hbh = out[-1]
    return out

def _detc_phrases(sent, ms, start, end):
    """대상 조를 좁히는 인용 문구. 다른 조 인용(… 제90조 가운데 ‘…’) 뒤의 문구는 그 조의 것이라 뺀다.
    줄임표(…)가 든 문구는 원문 그대로가 아니라 뺀다."""
    nxt = _DETC_ART_RX.search(ms, start, end)
    stop = nxt.start() if nxt else end
    return [p for m in _DETC_PHRASE_RX.finditer(sent, start, end) if m.start() < stop
            for p in [m.group(1)] if "…" not in p and "..." not in p]

_PHRASE_FOLD_RX = re.compile(r"[\s「」『』<>〈〉.,ㆍ·]")

def _phrase_key(t):
    """문구 대조용: 공백, 낫표, 가운뎃점, 마침표·쉼표를 지운다 ("형법 제319조" ↔ "「형법」 제319조")."""
    return _PHRASE_FOLD_RX.sub("", t or "")

def _art_text(a):
    parts = [a.get("text", "")]
    for p in a.get("paras", []):
        parts.append(p.get("text", ""))
        for it in p.get("items", []):
            parts.append(it.get("text", ""))
            parts += [sb.get("text", "") for sb in it.get("subs", [])]
    return _phrase_key(" ".join(parts))

# 원문의 개정 표지: "<개정 2007. 4. 11., 2019. 8. 27.>", "[전문개정 2011. 4. 7.]", "[본조신설 2015. 1. 28.]" (#8)
# 여는·닫는 기호는 < 〈 ＜ [ 〔 【 와 그 짝을 받는다 (#33 리뷰)
_AMEND_MARK_RX = re.compile(r"[<〈＜\[〔【]\s*(?:개\s*정|신\s*설|전\s*문\s*개\s*정|본\s*조\s*신\s*설|제\s*목\s*개\s*정)([^>〉＞\]〕】]*)[>〉＞\]〕】]")
_YMD_RX = re.compile(r"(\d{4})\.\s*(\d{1,2})\.\s*(\d{1,2})")

def ymd(s):
    """'20050331', '2005. 3. 31.' → '20050331'. 날짜가 아니면 ''."""
    s = s or ""
    m = re.search(r"(?<!\d)(\d{8})(?!\d)", s)
    if m:
        return m.group(1)
    d = _YMD_RX.search(s)
    return f"{d.group(1)}{int(d.group(2)):02d}{int(d.group(3)):02d}" if d else ""

# <조문참고자료> 의 조 단위 표지: "[전문개정 2008.3.28]", "[본조신설 …]", "[제목개정 …]",
# "[제12조에서 이동, 종전 제18조는 제24조로 이동 <2018.3.22>]". 다른 법령 개정규정의 유효기간 참고("… 유효함")는 표지가 아니다 (#209)
_NOTE_MARK_RX = re.compile(r"[\[〔【]([^\]〕】]*(?:개\s*정|신\s*설|이\s*동)[^\]〕】]*)[\]〕】]")

# 법제처가 단 헌재 결정 주석: "[단순위헌, 2018헌마1162, 2022.1.27, 국회법(… 개정된 것) 제54조의2 제1항 본문은 …]".
# 개정 표지가 아니다. 다만 "… 헌법재판소에서 위헌 결정된 이 조를 개정함"은 개정 표지다.
_NOTE_DETC_RX = re.compile(r"\[\s*(단순위헌|헌법불합치|한정위헌|한정합헌)\s*[,，]\s*((?:\d{2,4}헌[가-힣]{1,2}\d+\s*[,，·ㆍ]?\s*)+)[,，]?\s*(\d{4}\.\s*\d{1,2}\.\s*\d{1,2})")
_CASE_NO_RX = re.compile(r"\d{2,4}헌[가-힣]{1,2}\d+")

def note_detc(note):
    """<조문참고자료> 의 헌재 결정 주석 [(판단, (사건번호, …), 'YYYYMMDD')]. 판단은 detc_check 의 이름으로 맞춘다."""
    out = []
    for m in _NOTE_DETC_RX.finditer(note or ""):
        ruling = {"단순위헌": "위헌", "헌법불합치": "헌법불합치"}.get(m.group(1), m.group(1))
        out.append((ruling, tuple(_CASE_NO_RX.findall(m.group(2))), ymd(m.group(3))))
    return out

def note_date(note):
    """<조문참고자료> 문자열에서 개정·신설·이동 표지의 가장 늦은 날짜 'YYYYMMDD'. 없으면 ''."""
    best = ""
    for m in _NOTE_MARK_RX.finditer(note or ""):
        if "유효" in m.group(1):
            continue
        if _CASE_NO_RX.search(m.group(1)) and not re.search(r"개정함|삭제함", m.group(1)):
            continue  # 헌재 결정 주석: 날짜는 결정일이지 개정일이 아니다
        for d in _YMD_RX.finditer(m.group(1)):
            best = max(best, f"{d.group(1)}{int(d.group(2)):02d}{int(d.group(3)):02d}")
    return best

def last_amend_date(art):
    """조 하나(조문·항·호·목)의 개정 표지 가운데 가장 늦은 날짜 'YYYYMMDD'. 없으면 ''.
    조 단위 대조라 별표·부칙의 개정 표지는 보지 않는다. <조문참고자료> 의 표지(note_date)도 본다 (#209)."""
    parts = [art.get("text", "")]
    for p in art.get("paras", []):
        parts.append(p.get("text", ""))
        for it in p.get("items", []):
            parts.append(it.get("text", ""))
            parts += [sb.get("text", "") for sb in it.get("subs", [])]
    best = ""
    for t in parts:
        for m in _AMEND_MARK_RX.finditer(t or ""):
            for d in _YMD_RX.finditer(m.group(1)):
                best = max(best, f"{d.group(1)}{int(d.group(2)):02d}{int(d.group(3)):02d}")
    return max(best, art.get("note_date", ""))

def _detc_sub_gone(arts, para, item):
    """주문이 집은 항·호가 지금 조에 없거나 삭제됐는가. 항 번호가 없는 조(호만 있음)는 항을 따지지 않는다."""
    if not para and not item:
        return False
    for a in arts:
        ps = [p for p in a.get("paras", []) if p.get("no") == para]
        if not ps:
            if all(p.get("no") == 0 for p in a.get("paras", [])) and a.get("paras"):
                ps = a["paras"]  # 항 없이 호만 있는 조
            else:
                continue
        for p in ps:
            if p.get("deleted"):
                continue
            if not item:
                return False
            for it in p.get("items", []):
                if it.get("no") == item and not DELETED.search(re.sub(r"^\s*\d+(?:의\d+)?\.\s*", "", it.get("text", ""))):
                    return False
    return True

def detc_check(dirs, laws, snapshot, stats=None):
    """헌재결정례 XML 의 주문에서 위헌·헌법불합치 대상 (법령, 조)을 뽑고, 그 조가 현행 원문에 아직 살아 있는지 본다.
    원문이 결정 뒤 개정됐을 수 있어 확정이 아니라 M 신호다. 불합치는 개선입법 시한이 지났는지도 본다.
    구판(… 개정되기 전의 것)·일부 위헌(중 ‘…’ 부분)은 주문이 집은 문구가 현행 조에 글자 그대로 있을 때만 신호를 낸다 (#208)."""
    byname = {norm(l["name"]): l for l in laws}
    idx = index(laws)
    st = stats if stats is not None else {}
    for k in ("docs", "jumun", "sent_위헌", "sent_헌법불합치", "sent_합헌", "sent_한정위헌", "sent_한정합헌", "sent_위헌선언불가",
              "targets", "gone", "old_skip", "phrase_gone", "deadline_open", "signals", "annotated_signals"):
        st.setdefault(k, 0)
    # 대조군: 법제처가 현행 조에 단 위헌·불합치 주석. 주문 추출이 이 가운데 몇을 신호로 냈는지 센다
    st["annotations"] = sum(1 for l in laws for a in l["articles"] if not a["deleted"]
                            for r, _, _ in a.get("note_detc", ()) if r in ("위헌", "헌법불합치"))
    out, seen = [], 0
    for d in dirs:
        for f in sorted(glob.glob(os.path.join(d, "**", "*.xml"), recursive=True)):
            try:
                root = ET.fromstring(open(f, "rb").read())
            except Exception:
                continue
            seen += 1
            st["docs"] += 1
            fields = defaultdict(str)
            for el in root.iter():
                if isinstance(el.tag, str) and el.text and el.text.strip():
                    fields[el.tag] += el.text.strip() + "\n"
            jumun = detc_jumun(fields)
            if not jumun:
                continue
            st["jumun"] += 1
            case = (fields.get("사건번호", "") or os.path.basename(f)).strip()
            decided = ymd(fields.get("종국일자", "") or fields.get("선고일자", ""))
            done, emitted = set(), set()  # 신호는 조마다 하나
            for ruling, targets in detc_targets(jumun, byname):
                st["sent_" + ruling] += 1
                for t in targets:
                    l, code = t["law"], t["code"]
                    key = (l["id"], code, t["para"], t["item"])
                    if key in done or (l["id"], code) in emitted:
                        continue
                    done.add(key)
                    st["targets"] += 1
                    arts = [a for a in idx[l["id"]].get(code, ()) if not a["deleted"]]
                    if not arts or _detc_sub_gone(arts, t["para"], t["item"]):
                        st["gone"] += 1  # 조·항·호가 없거나 삭제됐다
                        continue
                    body = "".join(_art_text(a) for a in arts)
                    present = [p for p in t["phrases"] if _phrase_key(p) and _phrase_key(p) in body]
                    if t["old"] and not present:
                        st["old_skip"] += 1  # 이미 바뀐 판이 대상이고, 그 문구가 지금 조에 있다는 근거가 없다
                        continue
                    if t["partial"] and t["phrases"] and not present:
                        st["phrase_gone"] += 1
                        continue
                    # 결정(종국일자) 뒤에 그 조에 개정 표지가 있으면 따로 센다: 결정 대상 부분이 바뀌었는지는 원문만으로 알 수 없다
                    amended = max((last_amend_date(a) for a in arts), default="")
                    base = l.get("base_date", "")
                    if base and base > amended and len(decided) == 8 and base > decided:
                        amended = base  # 결정 뒤 전부개정·제정: 지금 조는 결정 당시 조 번호 체계가 아니다
                    mark = "전부개정·제정" if base and amended == base else "개정 표지"
                    after = bool(len(decided) == 8 and amended and amended > decided)
                    deadline = t["deadline"]
                    lab = artlabel(code)
                    extra = (" (구판 대상, 주문 문구가 현행 조에 있음)" if t["old"] else
                             " (일부 대상, 주문 문구가 현행 조에 있음)" if present else "")
                    if ruling == "위헌":
                        if after:
                            note = f"종국 {decided} 뒤 {mark} {amended}"
                        elif decided:
                            note = f"종국 {decided} 뒤 개정 표지 없음"
                        else:
                            note = "종국일자 없음, 결정 뒤 개정 여부 모름"
                        msg = f"헌재 {case} 위헌결정 대상 {lab}가 현행 원문에 아직 있다 ({note}){extra}"
                    elif deadline and deadline < snapshot:
                        msg = f"헌재 {case} 헌법불합치, 개선입법 시한 {deadline} 경과, {lab}가 현행 원문에 있다{extra}"
                        if after:
                            # 불합치는 시한 경과 문장을 남기고 개정 표지를 덧붙인다 (#33 리뷰)
                            msg += f" (종국 {decided} 뒤 {mark} {amended})"
                    else:
                        st["deadline_open"] += 1
                        continue
                    st["signals"] += 1
                    emitted.add((l["id"], code))
                    cases = set(_CASE_NO_RX.findall(case))
                    annotated = any(cases & set(c) for a in arts for _, c, _ in a.get("note_detc", ()))
                    st["annotated_signals"] += annotated
                    out.append({"grade": "M", "kind": "unconstitutionalAmendedAfter" if after else "unconstitutionalInForce",
                                "law": l["id"], "law_name": l["name"], "art": code, "case": case, "ruling": ruling,
                                "deadline": deadline, "decided": decided, "amended": amended,
                                "old_version": t["old"], "partial": t["partial"], "phrases_present": present,
                                "interim": t["interim"], "unit": t["unit"], "annotated": annotated, "msg": msg})
    return out, seen

def tarjan(g):
    """강연결 요소. analysis.sccs (반복형 Tarjan) 를 쓴다: 깊은 준용 사슬에서도 재귀 한계가 없다."""
    import analysis
    return analysis.sccs(g)

# ---------------------------------------------------------------- 4. emit Lean
LEAN_SRC = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "lean", "KLawC")

def kernel_tree():
    """손으로 쓴 Lean 커널(lean/KLawC 의 Core, Theories, Audit)을 {상대경로: 내용} 으로. 생성 프로젝트에 그대로 복사한다.
    커널의 원본은 이 한 곳뿐이다."""
    out = {}
    for rel in ("Core.lean", "Theories.lean", "AuditCmd.lean"):
        out[rel] = open(os.path.join(LEAN_SRC, rel), encoding="utf-8").read()
    for sub in ("Core", "Theories"):
        for fn in sorted(os.listdir(os.path.join(LEAN_SRC, sub))):
            if fn.endswith(".lean"):
                out[os.path.join(sub, fn)] = open(os.path.join(LEAN_SRC, sub, fn), encoding="utf-8").read()
    return out


_LEAN_IDENT_RX = re.compile(r"[^0-9A-Za-z_]")

def lean_ident(law_id):
    return "L" + _LEAN_IDENT_RX.sub("_", str(law_id))

def lean_doc(t):
    """문서 주석 안에 넣을 원문: 주석을 열고 닫는 토큰을 깨뜨린다."""
    return (t or "").replace("/-", "/ -").replace("-/", "- /")

def write_if_changed(path, text):
    """내용이 같으면 파일을 건드리지 않는다: lake 가 바뀐 모듈과 그 의존 모듈만 다시 빌드한다 (증분 검증)."""
    try:
        if open(path, encoding="utf-8").read() == text:
            return False
    except FileNotFoundError:
        pass
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path + ".tmp", "w", encoding="utf-8", newline="\n") as f:
        f.write(text)
    os.replace(path + ".tmp", path)
    return True

LAW_BUCKETS = 24
REF_BUCKETS = 12
_LEAN_LIST_LEAF = 32

def _prune_stale_lean(dirpath, keep_filenames):
    if not os.path.isdir(dirpath):
        return
    for fn in os.listdir(dirpath):
        if fn.endswith(".lean") and fn not in keep_filenames:
            try:
                os.unlink(os.path.join(dirpath, fn))
            except OSError:
                pass

def _emit_list_n(xs):
    if not xs:
        return "nilN"
    if len(xs) <= _LEAN_LIST_LEAF:
        acc = "nilN"
        for i, x in enumerate(reversed(xs), 1):
            sep = "\n      " if i % 8 == 0 else " "
            acc = f"(cN (nat_lit {x}){sep}{acc})"
        return acc
    mid = len(xs) // 2
    return f"(appN\n      {_emit_list_n(xs[:mid])}\n      {_emit_list_n(xs[mid:])})"

def _emit_list_p2(xs):
    if not xs:
        return "nilP2"
    if len(xs) <= _LEAN_LIST_LEAF:
        acc = "nilP2"
        for i, (x, y) in enumerate(reversed(xs), 1):
            sep = "\n      " if i % 4 == 0 else " "
            acc = f"(cP2 (nat_lit {x}) (nat_lit {y}){sep}{acc})"
        return acc
    mid = len(xs) // 2
    return f"(appP2\n      {_emit_list_p2(xs[:mid])}\n      {_emit_list_p2(xs[mid:])})"

def _emit_list_p3(xs):
    if not xs:
        return "nilP3"
    if len(xs) <= _LEAN_LIST_LEAF:
        acc = "nilP3"
        for i, (x, y, z) in enumerate(reversed(xs), 1):
            sep = "\n      " if i % 4 == 0 else " "
            acc = f"(cP3 (nat_lit {x}) (nat_lit {y}) (nat_lit {z}){sep}{acc})"
        return acc
    mid = len(xs) // 2
    return f"(appP3\n      {_emit_list_p3(xs[:mid])}\n      {_emit_list_p3(xs[mid:])})"

def _emit_list_r5(rs):
    if not rs:
        return "nilR5"
    if len(rs) <= _LEAN_LIST_LEAF:
        acc = "nilR5"
        for i, r in enumerate(reversed(rs), 1):
            sep = "\n    " if i % 2 == 0 else " "
            acc = (f"(cR5 (nat_lit {r['src_art']}) (nat_lit {r['dst_art']}) (nat_lit {r['dst_para']}) "
                   f"(nat_lit {r['dst_item']}) (nat_lit {r.get('dst_mok', 0)}){sep}{acc})")
        return acc
    mid = len(rs) // 2
    return f"(appR5\n    {_emit_list_r5(rs[:mid])}\n    {_emit_list_r5(rs[mid:])})"

def emit(laws, refs, faults, out):
    lean = os.path.join(out, "lean")
    laws_dir = os.path.join(lean, "KLawC", "Laws")
    refs_dir = os.path.join(lean, "KLawC", "Refs")
    os.makedirs(laws_dir, exist_ok=True)
    os.makedirs(refs_dir, exist_ok=True)
    write_if_changed(
        os.path.join(lean, "lakefile.toml"),
        'name = "klawc"\ndefaultTargets = ["KLawC"]\n\n[[lean_lib]]\nname = "KLawC"\ndefaultFacets = ["leanArts"]\n',
    )
    write_if_changed(os.path.join(lean, "lean-toolchain"), "leanprover/lean4:v4.35.0\n")
    for rel, text in kernel_tree().items():
        os.makedirs(os.path.dirname(os.path.join(lean, "KLawC", rel)), exist_ok=True)
        write_if_changed(os.path.join(lean, "KLawC", rel), text)
    numeric = {l["id"]: int(l["id"]) if l["id"].isdigit() else int(hashlib.md5(l["id"].encode()).hexdigest()[:8], 16) for l in laws}
    law_bucket_of = {lid: num % LAW_BUCKETS for lid, num in numeric.items()}
    mods = ["KLawC.Core", "KLawC.Theories"]

    def art_lit(a):
        ps = [p["no"] for p in a["paras"] if p["no"]]
        its = [(p["no"], i["no"]) for p in a["paras"] if not p.get("deleted") for i in p["items"]]  # 삭제된 항의 호·목은 넣지 않는다
        dps = sorted({n for n in ps if all(p.get("deleted") for p in a["paras"] if p["no"] == n)})
        mks = [(p["no"], i["no"], sb["no"]) for p in a["paras"] if not p.get("deleted") for i in p["items"] if i["no"] for sb in i.get("subs", []) if sb["no"]]
        return (f"(Art.mk (nat_lit {a['code']}) {'false' if a['deleted'] else 'true'} {_emit_list_n(ps)} {_emit_list_p2(its)} "
                f"{_emit_list_n(dps)} {_emit_list_p3(mks)})")

    def _emit_list_art(xs):
        if not xs:
            return "nilA"
        if len(xs) <= _LEAN_LIST_LEAF:
            acc = "nilA"
            for a in reversed(xs):
                acc = f"(cA\n    {art_lit(a)}\n    {acc})"
            return acc
        mid = len(xs) // 2
        return f"(appA\n    {_emit_list_art(xs[:mid])}\n    {_emit_list_art(xs[mid:])})"

    def tree_lit(xs):
        if not xs:
            return "ATree.leaf"
        m = len(xs) // 2
        return f"(ATree.node\n    {tree_lit(xs[:m])}\n    {art_lit(xs[m])}\n    {tree_lit(xs[m + 1:])})"

    needed = {l["id"] for l in laws if not l.get("context")} | {r["dst"] for r in refs if r.get("status") == "ok"} \
        | {f["dst"] for f in faults if f.get("dst")}
    law_buckets = defaultdict(list)
    for l in laws:
        if l["id"] in needed:
            law_buckets[law_bucket_of[l["id"]]].append(l)

    keep_law_files = set()
    for b in sorted(law_buckets):
        bname = f"B{b:02d}"
        keep_law_files.add(f"{bname}.lean")
        lines = [
            "import KLawC.Core.Refs\nset_option linter.all false\nset_option maxRecDepth 100000\n",
            "namespace KLawC.Laws\nopen KLawC\n",
        ]
        for l in law_buckets[b]:
            I = lean_ident(l["id"])
            by_code = defaultdict(list)
            for a in l["articles"]:
                by_code[a["code"]].append(a)
            primary, dups = [], []
            for code in sorted(by_code):
                # 트리에는 번호마다 하나 (살아 있고 항이 많은 사본). 나머지는 dups: 명세는 둘 다 본다.
                cs = sorted(by_code[code], key=lambda a: (a["deleted"], -len(a["paras"])))
                primary.append(cs[0]); dups += cs[1:]
            ax_pairs = [(x["kind"], x["code"]) for x in l.get("annexes", [])]
            lines.append(f"/-- 「{lean_doc(l['name'])}」 ({lean_doc(l['kind'])}, 시행 {l['effective']}, 원문 sha256 {l['sha256'][:16]}) -/")
            lines.append(
                f"noncomputable def {I} : Law := Law.mk (nat_lit {numeric[l['id']]})\n  {tree_lit(primary)}\n  {_emit_list_art(dups)}\n  "
                f"{_emit_list_p2(ax_pairs)}\n"
            )
        lines.append("end KLawC.Laws\n")
        write_if_changed(os.path.join(laws_dir, f"{bname}.lean"), "\n".join(lines))
        mods.append(f"KLawC.Laws.{bname}")
    _prune_stale_lean(laws_dir, keep_law_files)

    by_src = defaultdict(list)
    for r in refs:
        if r.get("status") == "ok":
            by_src[r["src"]].append(r)
    fault_by_src = defaultdict(list)
    for f in faults:
        if f["grade"] == "A" or f.get("kernel"):
            fault_by_src[f["law"]].append(f)

    ref_buckets = defaultdict(list)
    for l in laws:
        rs, fs = by_src.get(l["id"], []), fault_by_src.get(l["id"], [])
        if rs or fs:
            ref_buckets[numeric[l["id"]] % REF_BUCKETS].append((l, rs, fs))

    keep_ref_files = set()
    for rb in sorted(ref_buckets):
        rname = f"R{rb:02d}"
        keep_ref_files.add(f"{rname}.lean")
        dep_law_ids = set()
        for l, rs, fs in ref_buckets[rb]:
            dep_law_ids.add(l["id"])
            dep_law_ids.update(r["dst"] for r in rs)
            dep_law_ids.update(f["dst"] for f in fs if f.get("dst"))
        dep_buckets = sorted({law_bucket_of[d] for d in dep_law_ids if d in law_bucket_of})
        lines = ["import KLawC.Core.Refs"] + [f"import KLawC.Laws.B{db:02d}" for db in dep_buckets] + [
            "set_option linter.all false",
            "set_option maxRecDepth 100000",
            "\n/-! 인용과 구조 결함 검증 버킷. 생성됨: 손으로 고치지 말 것. -/",
            "namespace KLawC.Refs\nopen KLawC KLawC.Laws\n",
        ]
        for l, rs, fs in ref_buckets[rb]:
            I = lean_ident(l["id"])
            if rs:
                by_dst = defaultdict(list)
                for r in rs:
                    by_dst[r["dst"]].append(r)
                for d, group in sorted(by_dst.items()):
                    D = lean_ident(d)
                    r5_expr = _emit_list_r5(group)
                    lines.append(f"/-- 「{lean_doc(l['name'])}」이 「{lean_doc(group[0]['dst_name'])}」를 가리키는 인용 {len(group)}개가 모두 "
                                 f"존재하고 시행 중인 조문(항·호)을 가리킨다. (Ref.ok_sound 로 전체 목록 명세가 따라 나온다) -/")
                    lines.append(f"theorem {I}_refs_ok_{D} : (mkRefs {I} {D} {r5_expr}).all Ref.ok = true := by decide +kernel\n")
            fault_seen = defaultdict(int)
            for f in fs:
                D = lean_ident(f["dst"]) if f.get("dst") else I
                q = lean_doc(f.get("quote", ""))
                doc = f"[{f['kind']}] {artlabel(f['art']) if f['art'] else '부칙'}: {lean_doc(f['msg'])}\n  원문: …{q}… -/"
                prop = None
                if f["kind"] in ("danglingArticle", "addendumDangling"):
                    prop = f"{D}.has {f['dst_art']} = false"
                elif f["kind"] == "deletedArticle":
                    prop = f"{D}.has {f['dst_art']} = true ∧ {D}.live {f['dst_art']} = false"
                elif f["kind"] in ("danglingPara",):
                    prop = f"{D}.has {f['dst_art']} = true ∧ {D}.hasPara {f['dst_art']} {f['dst_para']} = false"
                elif f["kind"] == "deletedPara":
                    prop = f"{D}.hasPara {f['dst_art']} {f['dst_para']} = true ∧ {D}.livePara {f['dst_art']} {f['dst_para']} = false"
                elif f["kind"] == "danglingItem":
                    if f["dst_para"]:
                        prop = f"{D}.livePara {f['dst_art']} {f['dst_para']} = true ∧ {D}.hasItem {f['dst_art']} {f['dst_para']} {f['dst_item']} = false"
                    else:
                        prop = f"{D}.has {f['dst_art']} = true ∧ {D}.hasItemAny {f['dst_art']} {f['dst_item']} = false"
                elif f["kind"] == "danglingMok":
                    if not f["dst_item"]:
                        if f["dst_para"]:
                            prop = f"{D}.livePara {f['dst_art']} {f['dst_para']} = true ∧ {D}.hasMok {f['dst_art']} {f['dst_para']} 0 {f['dst_mok']} = false"
                        else:
                            prop = f"{D}.live {f['dst_art']} = true ∧ {D}.hasMokAny {f['dst_art']} 0 {f['dst_mok']} = false"
                    elif f["dst_para"]:
                        prop = f"{D}.hasItem {f['dst_art']} {f['dst_para']} {f['dst_item']} = true ∧ {D}.hasMok {f['dst_art']} {f['dst_para']} {f['dst_item']} {f['dst_mok']} = false"
                    else:
                        prop = f"{D}.hasItemAny {f['dst_art']} {f['dst_item']} = true ∧ {D}.hasMokAny {f['dst_art']} {f['dst_item']} {f['dst_mok']} = false"
                elif f["kind"] == "danglingAnnex":
                    prop = f"{D}.hasAnnex {f['annex_kind']} {f['annex_code']} = false"
                elif f["kind"] == "duplicateArticle":
                    prop = f"{I}.count {f['art']} ≥ 2"
                if prop is None:
                    lines.append("/- " + doc + "\n")
                    continue
                lines.append("/-- " + doc)
                lines.append(f"theorem {I}_fault_{fault_key(f, fault_seen)} : {prop} := by decide +kernel\n")
        lines.append("end KLawC.Refs\n")
        write_if_changed(os.path.join(refs_dir, f"{rname}.lean"), "\n".join(lines))
        mods.append(f"KLawC.Refs.{rname}")
    _prune_stale_lean(refs_dir, keep_ref_files)
    # 달력에 없는 날짜(#142): 신호는 M 이지만 '달력에 없다'는 주장은 커널의 Calendar.Date.valid 로 닫는다
    dates = sorted({tuple(f["date"]) for f in faults if f["kind"] == "invalidDate"})
    dpath = os.path.join(lean, "KLawC", "Dates.lean")
    if dates:
        lines = ["import KLawC.Core.Calendar\nset_option linter.all false\n",
                 "/-! 원문에 나온, 달력에 없는 날짜. 생성됨: 손으로 고치지 말 것. 어느 조문인지는 faults.jsonl 의 invalidDate. -/",
                 "namespace KLawC.Dates\nopen KLawC.Calendar\n"]
        for y, m, d in dates:
            lines.append(f"theorem invalid_{y}_{m}_{d} : Date.valid {y} {m} {d} = false := by decide\n")
        lines.append("end KLawC.Dates\n")
        write_if_changed(dpath, "\n".join(lines))
        mods.append("KLawC.Dates")
    elif os.path.exists(dpath):
        os.remove(dpath)
    # 시행일·유효기간(#221): 어긋난다는 주장을 Period.lean 의 정의로 커널이 계산해 닫는다
    # 날짜를 그대로 적은 조항("2025년 1월 1일부터", "공포한 날부터")의 어긋남은 계산이 없어 정리를 만들지 않는다
    # 조항별 효력 기한(#214): 기한이 달력에 있고 기준일보다 앞선다는 것, 개정 표지가 부칙 공포일보다 늦지 않다는 것을 닫는다
    pfs = [f for f in faults if f["kind"] in ("validityExpired", "provisionExpired") or (f["kind"] == "effectiveDate" and f["form"] == "elapsed")]
    ppath = os.path.join(lean, "KLawC", "Periods.lean")
    if pfs:
        day = lambda t: f"⟨{t[0]}, {t[1]}, {t[2]}⟩"
        lines = ["import KLawC.Core.Period\nset_option linter.all false\n",
                 "/-! 부칙 시행일 조항·유효기간 조항의 날짜 계산(민법 제157조·제159조·제160조). 생성됨: 손으로 고치지 말 것.",
                 "    어느 법령인지는 faults.jsonl 의 effectiveDate·validityExpired·provisionExpired. -/",
                 "namespace KLawC.Periods\nopen KLawC.Period\n"]
        seen = Counter()
        for f in pfs:
            lines.append("/-- " + f["law_name"].replace("-/", "") + ": " + f["msg"].replace("-/", "") + " -/")
            if f["kind"] == "effectiveDate":
                prop = f"elapsedDay {day(f['prom'])} {f['n']} .{f['unit']} ≠ {day(f['eff'])}"
                if f.get("first_day_counted"):
                    prop += f" ∧ succ (expiry {day(f['prom'])} {f['n']} .{f['unit']}) = {day(f['eff'])}"
            elif f["kind"] == "provisionExpired":
                prop = f"Day.valid {day(f['expires'])} = true ∧ before {day(f['expires'])} {day(f['basis'])} = true"
                if f["mark"]:
                    prop += f" ∧ before {day(f['prom'])} {day(f['mark'])} = false"
            else:
                prop = (f"∀ z : Bool, before (lastDay {day(f['start'])} {f['n']} .{f['unit']} z) {day(f['basis'])} = true")
            lines.append(f"theorem p_{f['law']}_{fault_key(f, seen)} : {prop} := by decide +kernel\n")
        lines.append("end KLawC.Periods\n")
        write_if_changed(ppath, "\n".join(lines))
        mods.append("KLawC.Periods")
    elif os.path.exists(ppath):
        os.remove(ppath)
    return mods

# ---------------------------------------------------------------- main
SHARD_MODS = 400  # 샤드 하나가 묶는 생성 모듈 수
_KSEM_HERE = os.path.dirname(os.path.abspath(__file__))

def _compute_pipeline_versions():
    p_hash = hashlib.sha256(b"parse-cache-v1\0" + b"".join(
        open(os.path.join(_KSEM_HERE, fn), "rb").read() for fn in ("klawc.py", "kdocs.py", "ktrty.py", "kcase.py"))).hexdigest()[:16]
    h = hashlib.sha256(b"pipeline-v1\0")
    # 목록을 손으로 두면 빠진 파일(kcase·ktrty)만 고쳤을 때 증분이 "변경 없음"으로 멈춘다(#300). ksem/ 의 소스를 모두 넣는다.
    for fn in sorted(f for f in os.listdir(_KSEM_HERE) if f.endswith((".py", ".c"))):
        with open(os.path.join(_KSEM_HERE, fn), "rb") as f:
            h.update(fn.encode("utf-8") + b"\0" + f.read() + b"\0")
    for rel, txt_k in sorted(kernel_tree().items()):
        h.update(rel.encode("utf-8") + b"\0" + txt_k.encode("utf-8") + b"\0")
    return p_hash, h.hexdigest()[:16]

_PARSE_CACHE_VER, _PIPELINE_VER = _compute_pipeline_versions()

def _outputs_ready(out_dir, no_sem, no_lean):
    if not (os.path.exists(os.path.join(out_dir, "summary.json")) and os.path.exists(os.path.join(out_dir, "faults.jsonl"))):
        return False
    for fn in ("brackets.jsonl", "equiv.jsonl", "caps.jsonl", "surcharges.jsonl", "amend_impact.jsonl", "quorum.jsonl"):  # [4b tax]·[4c cap]·[4f surch]·[4f amend]·[4e quorum] 는 --no-sem 이어도 돈다
        if not os.path.exists(os.path.join(out_dir, fn)):
            return False
    if not no_sem:
        for fn in ("coverage.json", "conflicts.jsonl", "resolved.jsonl", "quantity_conflicts.jsonl",
                   "definition_conflicts.jsonl", "typing.jsonl", "fines.jsonl", "farkas_conflicts.jsonl",
                   "conflict_groups.jsonl"):
            if not os.path.exists(os.path.join(out_dir, fn)):
                return False
    if not no_lean and not os.path.exists(os.path.join(out_dir, "lean", "KLawC.lean")):
        return False
    return True

def _sha256_file(path):
    with open(path, "rb") as fh:
        return path, hashlib.sha256(fh.read()).hexdigest()

def _parse_xml_task(task):
    f, is_ctx, part, doc = task
    try:
        return f, parse_law_xml(f, is_ctx=is_ctx, part=part, doc=doc), None
    except Exception as e:
        return f, None, f"{f}: {e}"

# ── Rust 단계 (#180) ─────────────────────────────────────────────────────────
# KLAW_RUST=단계,단계,… (또는 all) 로 고른 단계를 rust/ 의 릴리스 빌드가 맡는다. 비어 있으면 모두 파이썬(기본).
# KLAW_RUST_XML=1 은 parse 의 옛 이름이고, 1 이 아닌 값은 klaw-xml 실행 파일 경로다.
# 켠 단계의 실행 파일이 없으면 조용히 파이썬으로 돌아가지 않고 멈춘다(어느 쪽으로 만든 결과인지 늘 분명하게).
# 새 단계를 옮기면 이 표에 (크레이트, 실행 파일) 을 더하고 그 단계 함수에서 b.rust 를 보면 된다.
_RUST_ROOT = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "rust")
RUST_STAGES = {
    "parse": [("klaw-xml", "klaw-xml")],
    "resolve": [("klaw-resolve", "klaw-resolve")],
    "check": [("klaw-check", "klaw-check")],
    "emit": [("klaw-emit", "klaw-emit")],
    "tables": [("klaw-tables", "klaw-tables"), ("klaw-num", "klaw-num")],  # ktax·kequiv·kmirror, kcap(klaw-num caps), kamend_impact(klaw-tables amend)
    "fines": [("klaw-num", "klaw-num")],  # norm_checks 의 kfine.check_fines (klaw-num fines)
    "norm_checks": [("klaw-norm", "klaw-norm"), ("klaw-emit", "klaw-emit")],  # 뒤의 것은 검사 Lean(emit_checks)
    "shards": [("klaw-emit", "klaw-emit")],
    "audit": [("klaw-audit", "klaw-audit")],  # kbuild.py full 의 all-source-xml-audit (source_audit.py)
    "sem_rec": [("klaw-rec", "klaw-rec")],  # 문장층 레코드 추출(law_records·_stats·샤드). 명사구 층은 libkiwi 가 있으면 klaw-knp, 없으면 kiwipiepy
    "sem_front": [("ksem-front", "ksem-front")],  # sem_law 의 문장 분석. 레코드 추출은 파이썬(또는 sem_rec)
    "sem": [("klaw-sem", "klaw-sem")],  # 문장층 단계 전체(sem_law·캐시·레코드·통계·준용 옮기기). 켜면 sem_front·sem_rec 대신
}
# all 에 들지 않는 단계. sem 은 klaw-sem 을 두 번 부르고 명사구 표(kiwipiepy)를 그 사이에 따로 만들어,
# law+admrul 표본(jobs 2)에서 파이썬과 비슷하다(sem_front 를 쓴 all 이 더 빠름)
RUST_OPT_IN = {"sem"}

def _find_rust_bin(crate, exe):
    """워크스페이스(rust/target/release)와 크레이트별(rust/<crate>/target/release)에서 실행 파일을 찾는다."""
    name = exe + (".exe" if os.name == "nt" else "")
    for path in (
        os.path.join(_RUST_ROOT, "target", "release", name),
        os.path.join(_RUST_ROOT, crate, "target", "release", name),
    ):
        if os.path.isfile(path) and (os.name == "nt" or os.access(path, os.X_OK)):
            return path
    return None

def rust_stages():
    """{단계: {실행 파일 이름: 경로}}. 환경변수 KLAW_RUST, KLAW_RUST_XML 을 읽는다.
    KLAW_RUST 가 환경변수에 없으면(기본) rust/target/release 에 all 단계 실행 파일이 모두 있을 때 Rust(all)를 쓴다.
    KLAW_RUST="" / "0" / "none" 이면 순수 파이썬을 쓴다. 명시적으로 켠 단계의 실행 파일이 없으면 멈춘다."""
    x = os.environ.get("KLAW_RUST_XML", "").strip()
    if "KLAW_RUST" not in os.environ:
        if x in ("", "0"):
            auto = {}
            ok = True
            for st in (k for k in RUST_STAGES if k not in RUST_OPT_IN):
                auto[st] = {}
                for crate, exe in RUST_STAGES[st]:
                    p = _find_rust_bin(crate, exe)
                    if not p:
                        ok = False
                        break
                    auto[st][exe] = p
                if not ok:
                    break
            if ok:
                return auto
        v = ""
    else:
        v = os.environ.get("KLAW_RUST", "").strip()
    if v.lower() in ("0", "none"):
        v = ""
    names = [t.strip() for t in v.split(",") if t.strip()]
    if "all" in names:
        names = [t for t in RUST_STAGES if t not in RUST_OPT_IN] + [t for t in names if t in RUST_OPT_IN]
    bad = [t for t in names if t not in RUST_STAGES]
    if bad:
        sys.exit(f"KLAW_RUST={v}: 모르는 단계 {', '.join(bad)} (쓸 수 있는 것: {', '.join(RUST_STAGES)}, all, 0)")
    out = {}
    for st in names:
        out[st] = {}
        for crate, exe in RUST_STAGES[st]:
            path = _find_rust_bin(crate, exe)
            if not path:
                expected = os.path.join(_RUST_ROOT, "target", "release", exe + (".exe" if os.name == "nt" else ""))
                sys.exit(f"KLAW_RUST={v}: {st} 단계의 실행 파일이 없습니다 ({expected}). rust/ 에서 cargo build --release 를 먼저 하세요")
            out[st][exe] = path
    if x not in ("", "0"):
        path = _find_rust_bin("klaw-xml", "klaw-xml") if x == "1" else x
        if not path or not (os.path.isfile(path) and (os.name == "nt" or os.access(path, os.X_OK))):
            sys.exit(f"KLAW_RUST_XML={x}: 실행 파일이 없습니다 ({path or x}). rust/ 에서 cargo build --release 를 먼저 하세요")
        out["parse"] = {"klaw-xml": path}
    return out

def _rust_xml_bin():
    """parse 단계를 Rust 가 맡으면 klaw-xml 경로, 아니면 None (옛 이름, rust_stages 를 본다)."""
    return rust_stages().get("parse", {}).get("klaw-xml")

def _rust_dir(b):
    """Rust 단계 사이에 주고받는 파일을 둘 임시 디렉터리(OUT 안, 빌드가 끝나면 지운다)."""
    if b.rust_tmp is None:
        import tempfile
        os.makedirs(b.out, exist_ok=True)
        b.rust_tmp = tempfile.mkdtemp(prefix=".rust-", dir=b.out)
    return b.rust_tmp

def _rust_run(cmd, **kw):
    """실행 파일을 돌리고 표준 출력을 돌려준다. 실패하면 표준 오류를 붙여 멈춘다(파이썬으로 돌아가지 않음)."""
    import subprocess
    r = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, **kw)
    if r.returncode != 0:
        raise RuntimeError(f"{os.path.basename(cmd[0])} 실패 (rc {r.returncode}): {' '.join(cmd[1:])}\n{r.stderr[-4000:]}")
    return r.stdout

def _rust_jobs(b):
    return str(b.jobs or os.cpu_count() or 1)

def _write_jsonl(path, rows):
    with open(path, "w", encoding="utf-8", newline="\n") as fo:
        for r in rows:
            fo.write(json.dumps(r, ensure_ascii=False) + "\n")
    return path

def _rust_laws_jsonl(b):
    """b.laws 를 한 줄에 법령 하나로 쓴다(한 번만). parse 뒤로 b.laws 는 바뀌지 않으므로 resolve 와 emit 이 함께 쓴다."""
    if b.rust_laws is None:
        b.rust_laws = _write_jsonl(os.path.join(_rust_dir(b), "laws.jsonl"), b.laws)
    return b.rust_laws


def _parse_xml_rust(bin_path, tasks, jobs, tmp_dir):
    """tasks(_parse_xml_task 와 같은 (파일, 문맥 여부, part))를 Rust 파서로 읽어 (파일, 법령, 오류)를 차례로 낸다.
    출력은 파이썬 parse_law_xml 과 같은 dict 다(rust/klaw-xml/compare.py 로 대조). 두 가지만 파이썬 쪽에서 맞춘다:
    - Rust 가 오류를 낸 파일은 파이썬으로 다시 읽는다. 오류 문구가 bad 목록에 그대로 남기 때문이다.
    - JSON 에는 튜플이 없으므로 fine_text.paras 의 (번호, 본문) 짝을 튜플로 되돌린다."""
    import subprocess, tempfile
    groups = {}
    for f, is_ctx, part, doc in tasks:
        if doc and not is_ctx:
            yield _parse_xml_task((f, is_ctx, part, doc))
        else:
            groups.setdefault((bool(is_ctx), part, doc), []).append(f)
    for (is_ctx, part, doc), files in groups.items():
        with tempfile.NamedTemporaryFile("w", encoding="utf-8", suffix=".lst", dir=tmp_dir, delete=False) as lf:
            lf.write("".join(f + "\n" for f in files))
        try:
            cmd = [bin_path, "parse", "--jobs", str(jobs or os.cpu_count() or 1), "--list", lf.name]
            if is_ctx:
                cmd.append("--ctx")
            if part:
                cmd += ["--part", f"{part[0]}/{part[1]}"]
            with subprocess.Popen(cmd, stdout=subprocess.PIPE) as pr:
                n = 0
                for line in pr.stdout:
                    row = json.loads(line)
                    f, l, err = row["file"], row["law"], row["err"]
                    if f != files[n]:
                        raise RuntimeError(f"klaw-xml 출력 순서가 입력과 다릅니다: {f} != {files[n]}")
                    n += 1
                    if err is not None or l is None:
                        yield _parse_xml_task((f, is_ctx, part, doc))
                        continue
                    for a in l["articles"]:
                        ft = a.get("fine_text")
                        if ft:
                            ft["paras"] = [tuple(x) for x in ft["paras"]]
                    if "add_signals" in l:  # 파이썬 파서는 튜플로 둔다(#142)
                        l["add_signals"] = [tuple(x) for x in l["add_signals"]]
                    yield f, l, None
            if pr.returncode != 0 or n != len(files):
                raise RuntimeError(f"klaw-xml 이 실패했습니다 (rc {pr.returncode}, {n}/{len(files)}개)")
        finally:
            os.unlink(lf.name)


def dump_jsonl(path, rows, strip=()):
    """rows 를 받은 순서 그대로 한 줄에 하나씩 쓴다. 정렬하지 않는다: conflict_groups.jsonl 의 n번째 줄 = pair_group n (#55)."""
    with open(path, "w", encoding="utf-8", newline="\n") as fo:
        for r in rows:
            fo.write(json.dumps({k: v for k, v in r.items() if k not in strip}, ensure_ascii=False) + "\n")

# ── 빌드 단계 (#82) ──────────────────────────────────────────────────────────
# 한 번의 빌드는 Build 하나에 입력과 단계 사이 산출물을 모으고, 단계 함수를 차례로 부른다.
# 단계는 STAGES 순서대로 돌고, True 를 돌려주는 단계에서 멈춘다(증분 빌드의 "변경 없음").
# 전체·부분·증분 빌드는 같은 단계를 다른 입력(파일 목록, 인자)으로 부르는 것이다.

def _ymd(v):
    """--date 값을 YYYYMMDD로 맞춘다. 구분자(-, .)는 지우고, 여덟 자리가 아니면 거부한다."""
    d = _NON_DIGIT_RX.sub("", v)
    if v and len(d) != 8:
        raise argparse.ArgumentTypeError(f"날짜는 YYYYMMDD 여덟 자리여야 합니다: {v!r}")
    return d

def make_parser():
    ap = argparse.ArgumentParser()
    ap.add_argument("cmd", choices=["all"])
    ap.add_argument("--raw", required=True, help="body/*.xml 이 있는 디렉터리들 (쉼표로 여러 개)")
    ap.add_argument("--out", required=True)
    ap.add_argument("--parse-cache", metavar="PATH",
                    help="AST 파싱 캐시 파일 (기본: OUT/_parse_cache.pkl). 조각 빌드들이 한 파일을 함께 쓰면 앞 조각이 읽은 법령을 다시 파싱하지 않는다")
    ap.add_argument("--files-sha", metavar="PATH",
                    help="원문 파일 → sha256 대조표(state.json 또는 JSON 사전). 같은 빌드의 앞 조각이 방금 계산한 해시를 다시 읽지 않고 쓴다")
    ap.add_argument("--no-lean", action="store_true")
    ap.add_argument("--no-sem", action="store_true", help="문장층(5~7단계) 생략")
    ap.add_argument("--jobs", type=int, default=0)
    ap.add_argument("--context", default="", help="문맥 전용 법령 디렉터리 (인용 대상으로만 쓰고 검사하지 않음)")
    ap.add_argument("--incremental", action="store_true", help="이전 실행의 state.json 과 견줘 바뀐 법령과 그것을 인용하는 법령을 알리고, 바뀐 것이 없으면 건너뛴다")
    ap.add_argument("--part", default="", help="N/K: 법령 가족 해시로 K 조각 중 N 번째만 검사 (자치법규처럼 큰 코퍼스용)")
    ap.add_argument("--detc", default="", help="헌재결정례 XML 디렉터리들 (쉼표)")
    ap.add_argument("--trty", default="", help="조약 XML 디렉터리들 (쉼표). 코퍼스 밖 조약 인용을 조약 원문의 조에 잇는다 (#188)")
    ap.add_argument("--trty-norms", action="store_true",
                    help="--trty 의 조약 조문을 문장 문법으로 형식화만 한다(검사 없음, #190). treaty_norms.jsonl")
    ap.add_argument("--cases", default="", help="판례·법령해석례·행정심판례 XML 디렉터리들 (쉼표). 인용 대조층 (#188)")
    ap.add_argument("--doc", default="", choices=("",) + kdocs.KINDS,
                    help="--raw 가 법령이 아닌 원문일 때 그 유형 (#258). licbyl 은 --raw 에 법령 XML 을 준다(별표 본문이 거기 있다)")
    ap.add_argument("--norms-from", default="", help="--doc 과 함께: 법령 빌드의 출력 디렉터리들 (쉼표). 그 규범과도 맞댄다")
    ap.add_argument("--ordinance-delegations", default="", help="법령 빌드가 낸 ordinance_delegations.jsonl 경로들 (쉼표). 자치법규 법률유보 대조(#249)")
    ap.add_argument("--date", default="", type=_ymd, help="스냅샷 날짜 YYYYMMDD (헌법불합치 시한 비교용, 기본: --raw 경로의 날짜 폴더)")
    return ap

def _xml_files(dirs):
    files = []
    for d in dirs.split(","):
        if d:
            files += sorted(glob.glob(os.path.join(d, "**", "*.xml"), recursive=True))
    return files

def _sha256_many(paths, jobs):
    if len(paths) >= 32:
        with ThreadPoolExecutor(max_workers=min(jobs or (os.cpu_count() or 4), 16)) as ex:
            return dict(ex.map(_sha256_file, paths))
    return dict(_sha256_file(f) for f in paths)

_PATH_DATE_RX = re.compile(r"(\d{4})-?(\d{2})-?(\d{2})")  # kbuild.snap_date 와 같은 규칙: 이름 안 어디든

_FAULT_KEY_FIELDS = ("kind", "art", "para", "item", "dst", "dst_art", "dst_para", "dst_item", "dst_mok", "annex_kind", "annex_code")

def fault_key(f, seen):
    """구조 결함 정리 이름 꼬리: 결함 내용(종류, 출처 조·항·호, 대상 법령·조·항·호·목, 별표)의 해시 8자리.
    목록 순번을 쓰지 않으므로 다른 결함이 늘거나 줄어도 이름이 그대로다. 같은 내용이 겹치면 그 안에서만 _2, _3 (#138)"""
    h = hashlib.sha256(json.dumps([f.get(k) for k in _FAULT_KEY_FIELDS], ensure_ascii=False).encode()).hexdigest()[:8]
    seen[h] += 1
    return h if seen[h] == 1 else f"{h}_{seen[h]}"

def path_date(dirs):
    """--raw 경로(쉼표 목록)를 앞에서부터 보며, 디렉터리 이름 가운데 아래에서 위로 처음 나오는 날짜 YYYYMMDD. 없으면 ""."""
    for d in (dirs or "").split(","):
        if not d:
            continue
        for part in reversed(os.path.normpath(d).split(os.sep)):
            m = _PATH_DATE_RX.search(part)
            if m:
                return "".join(m.groups())
    return ""

class Build:
    """빌드 한 번의 입력과 단계 사이 산출물.

    입력: 인자 a(make_parser), 검사할 원문 files, 문맥 전용 ctx_files, 헌재결정례 detc_files.
    files·ctx_files 를 직접 주면 --raw·--context 디렉터리를 훑지 않는다(부분 빌드용). 이때도 args_sig 에는
    a.raw·a.context 문자열이 들어가므로, 같은 OUT 에 다른 목록을 줄 때는 호출자가 문자열도 다르게 준다.
    """

    def __init__(self, a, files=None, ctx_files=None):
        self.a = a
        self.out = a.out
        self.parse_cache_path = (os.path.abspath(a.parse_cache) if getattr(a, "parse_cache", None)
                                 else os.path.join(a.out, "_parse_cache.pkl"))
        pc_dir = os.path.dirname(self.parse_cache_path)
        if pc_dir:
            os.makedirs(pc_dir, exist_ok=True)
        self.jobs = a.jobs or None
        self.files = _xml_files(a.raw) if files is None else list(files)
        self.part = tuple(int(x) for x in a.part.split("/")) if a.part else None
        self.ctx_files = _xml_files(a.context) if ctx_files is None else list(ctx_files)
        self.detc_dirs = [d for d in a.detc.split(",") if d]
        self.detc_files = _xml_files(a.detc)
        self.case_dirs = [d for d in getattr(a, "cases", "").split(",") if d]
        self.case_files = _xml_files(a.cases) if self.case_dirs else []
        self.trty_dirs = [d for d in getattr(a, "trty", "").split(",") if d]
        self.trty_files = _xml_files(a.trty) if self.trty_dirs else []
        self.doc = getattr(a, "doc", "")
        self.doc_stats = Counter()
        self.norms_from = [d for d in getattr(a, "norms_from", "").split(",") if d]
        self.ord_deleg_from = [p for p in getattr(a, "ordinance_delegations", "").split(",") if p]
        if self.doc and set(self.files) & set(self.ctx_files):
            sys.exit("--doc 에서는 --raw 와 --context 가 같은 경로일 수 없습니다 (심볼릭 링크로 다른 경로를 주세요)")
        for d in self.norms_from:
            if not os.path.exists(os.path.join(d, "state.json")):
                sys.exit(f"--norms-from {d}: 끝난 빌드가 아닙니다 (state.json 없음)")
        self.eff_date = a.date
        if self.detc_dirs and not self.eff_date:
            # 실행한 날이 아니라 스냅샷 경로의 날짜를 쓴다. 같은 입력이면 다른 날 돌려도 같은 결과가 나와야 한다 (#138)
            self.eff_date = path_date(a.raw)
            if not self.eff_date:
                sys.exit("--detc 를 쓰려면 --date YYYYMMDD 가 필요합니다 (--raw 경로에서 스냅샷 날짜를 찾지 못함)")
        self.state_path = os.path.join(a.out, "state.json")
        self.all_files = self.files + self.ctx_files
        self.hash_files = self.all_files + self.detc_files + self.case_files + self.trty_files
        # 마지막 칸은 명사구 층(kiwipiepy)이 켜졌는지. 환경만 바뀌어도 결과가 달라지므로 증분 판정에 넣는다 (#84).
        import knp as _knp
        self.np_layer = None if a.no_sem else bool(_knp.available())
        self.args_sig = [_PIPELINE_VER, a.raw, a.part, a.context, a.date, self.eff_date, a.detc, bool(a.no_lean), bool(a.no_sem),
                         self.np_layer] + ([a.cases] if self.case_dirs else []) + (["trty:" + a.trty + (":norms" if getattr(a, "trty_norms", False) else "")] if self.trty_dirs else []) + (
            ["doc:" + self.doc] + [_sha256_file(os.path.join(d, "state.json"))[1] for d in self.norms_from] if self.doc else []) + (
            ["ord_deleg:" + ",".join(_sha256_file(p)[1] for p in self.ord_deleg_from if os.path.exists(p))] if self.ord_deleg_from else [])  # 끝에만 붙여 kbuild 의 sig 칸 번호를 지킨다
        self.outputs_ok = None   # stage_prepare 에서 채운다
        self.cur_fsha_pre = None  # 원문 파일 → sha256 (미리 계산한 것)
        self.laws, self.bad, self.dup, self.files_sha256, self.nfuture = [], [], [], {}, 0
        self.refs = self.deleg = self.junyong = None
        self.cur_state = None
        self.faults = self.ok = None
        self.rep = self.typing = None  # stage_sem 이 채운다
        self.mods = []
        self.timings = []  # [(단계 이름, 초)]
        self.rust = rust_stages()  # Rust 가 맡을 단계 (#180, 기본은 비어 있음 = 모두 파이썬)
        self.rust_tmp = self.rust_laws = None
        self.rust_resolve = None  # klaw-resolve 의 출력 디렉터리(refs·deleg·annex 를 check 가 그대로 읽는다)
        self.junyong_idx = None   # junyong[i] 가 refs 의 몇 번째 dict 인가
        self.rust_refs_checked = None  # klaw-check 가 고친 뒤의 refs 파일
        self.rust_penalty = None  # klaw-sem 이 낸 (penalty_targets 행 파일, 집계 파일)

    def path(self, name):
        return os.path.join(self.out, name)

def stage_prepare(b):
    """출력 디렉터리를 만들고, 이전 출력이 다 있는지 본다."""
    os.makedirs(b.out, exist_ok=True)
    b.outputs_ok = _outputs_ready(b.out, b.a.no_sem, b.a.no_lean)
    if b.np_layer is False:
        import knp as _knp
        print(f"[주의] 명사구 층 꺼짐: kiwipiepy=={_knp.KIWI_VERSION} 를 불러오지 못했습니다 "
              f"(python3 -I 는 사용자 사이트 패키지를 보지 않습니다). 결과가 명사구 층이 켜진 빌드와 다릅니다.", file=sys.stderr)

def stage_fast_unchanged(b):
    """초고속 증분 무변경 경로: XML 전체 파싱과 resolve 전에 원문 sha256 만 병렬 비교하여
    바뀐 파일이 0개이고 인자·코드·출력이 모두 유효하면 멈춘다."""
    if not (b.a.incremental and os.path.exists(b.state_path) and b.outputs_ok):
        return
    try:
        with open(b.state_path, "rb") as sf:
            prev_fast = _loads(sf.read())
        prev_fsha = prev_fast.get("files_sha256")
        if prev_fsha and prev_fast.get("args_sig") == b.args_sig:
            b.cur_fsha_pre = _sha256_many(b.hash_files, b.a.jobs)
            if b.cur_fsha_pre == prev_fsha:
                json.dump({"changed": [], "dirty": []}, open(b.path("incremental.json"), "w", encoding="utf-8", newline="\n"), ensure_ascii=False)
                print(f"[incremental] 바뀐 법령 0, 다시 볼 법령(그것을 인용하는 법령 포함) 0 / {len(prev_fast.get('sha256', {}))}")
                print("[incremental] 변경 없음: 이전 결과를 그대로 둔다")
                return True
    except Exception:
        b.cur_fsha_pre = None

def _load_files_sha(path, wanted):
    """--files-sha 대조표에서 이번 빌드의 원문 파일 해시만 고른다. state.json(files_sha256) 과 {경로: sha256} 을 모두 받는다."""
    try:
        with open(path, encoding="utf-8") as f:
            data = json.load(f)
        if isinstance(data, dict) and isinstance(data.get("files_sha256"), dict):
            data = data["files_sha256"]
        if not isinstance(data, dict):
            return None
        out = {f: h for f, h in data.items() if f in wanted and isinstance(h, str) and len(h) == 64}
        return out or None
    except Exception:
        return None

def _load_parse_cache(path):
    try:
        if os.path.exists(path):
            with open(path, "rb") as pf:
                pver, pdata = pickle.load(pf)
            if pver == _PARSE_CACHE_VER and isinstance(pdata, dict):
                return pdata
    except Exception:
        pass
    return {}

def _save_parse_cache(path, pcache):
    try:
        tmp_pc = f"{path}.{os.getpid()}.tmp"
        with open(tmp_pc, "wb") as pf:
            pickle.dump((_PARSE_CACHE_VER, pcache), pf, protocol=pickle.HIGHEST_PROTOCOL)
        os.replace(tmp_pc, path)
    except Exception:
        pass

def stage_parse(b):
    """[1 parse] 원문 XML → 법령 AST. SHA-256 기반 영구 AST 파싱 캐시: 원문 바이트 해시가 일치하는 법령은
    XML 재파싱을 건너뛴다 (mtime 충돌 위험 0)."""
    a, part = b.a, b.part
    pcache = _load_parse_cache(b.parse_cache_path)
    if pcache and b.cur_fsha_pre is None and getattr(a, "files_sha", None):
        b.cur_fsha_pre = _load_files_sha(a.files_sha, set(b.all_files))
        if b.cur_fsha_pre:
            print(f"[1 parse] 원문 해시 재사용 {len(b.cur_fsha_pre)}/{len(b.all_files)} (--files-sha)", flush=True)
    if pcache and b.cur_fsha_pre is None:
        try:
            b.cur_fsha_pre = _sha256_many(b.all_files, a.jobs)
        except Exception:
            b.cur_fsha_pre = None

    ctx_set = set(b.ctx_files)
    cached_by_file = {}
    used_fshas = set()
    miss_tasks = []
    n_hit = 0
    pcache_dirty = False
    for f in b.all_files:
        is_ctx = f in ctx_set
        f_sha = b.cur_fsha_pre.get(f) if b.cur_fsha_pre else None
        hit_law = None
        # 골격 전용 캐시 (#328): 문맥 요청만 골격을 재사용하고, 전체 요청은 항상 새로 읽는다.
        # 골격은 보기(view)에 상관없이 같은 값이라 열쇠는 원문 sha 하나면 충분하다.
        if is_ctx and f_sha and f_sha in pcache:
            _lid_c, _lname_c, skel_c = pcache[f_sha]
            hit_law = {**skel_c, "file": os.path.basename(f)}
        if hit_law is not None:
            n_hit += 1
            if f_sha in used_fshas:
                hit_law = copy.deepcopy(hit_law)
            used_fshas.add(f_sha)
            cached_by_file[f] = hit_law
        else:
            miss_tasks.append((f, is_ctx, part, b.doc))

    miss_results = {}
    rust_bin = b.rust.get("parse", {}).get("klaw-xml") if miss_tasks else None
    if rust_bin:
        os.makedirs(b.out, exist_ok=True)
        for f, l, err in _parse_xml_rust(rust_bin, miss_tasks, a.jobs, b.out):
            miss_results[f] = (l, err)
        print(f"[1 parse] Rust 파서(klaw-xml)로 {len(miss_tasks)}개 읽음")
    elif len(miss_tasks) >= 32 and (a.jobs == 0 or a.jobs > 1):
        n_workers = min(a.jobs or (os.cpu_count() or 4), len(miss_tasks))
        with Pool(n_workers) as pool:
            for f, l, err in pool.imap(_parse_xml_task, miss_tasks, chunksize=32):
                miss_results[f] = (l, err)
    else:
        for t in miss_tasks:
            f, l, err = _parse_xml_task(t)
            miss_results[f] = (l, err)

    laws, bad, dup, seen_ids = b.laws, b.bad, b.dup, {}  # bad: 실제 해석 실패, dup: 같은 법령ID 라 건너뛴 파일 (#8)
    for f in b.all_files:
        if f in cached_by_file:
            l, err = cached_by_file[f], None
        else:
            l, err = miss_results[f]
            if err is None and l is not None and l.get("id"):
                # 골격 전용 저장 (#328): 문맥 파싱은 이미 골격이고, 전체 파싱은 context_view 로 골격을
                # 만들어 낸다 (문맥을 다시 파싱하는 것보다 싸다). 전체 AST 는 저장하지 않는다:
                # 조각들이 함께 쓰는 캐시가 1/7 크기로 머물고 로드 시간도 비례해 줄어든다.
                # --doc(별표) 빌드의 전체 레코드는 저장하지 않는다 — 골격 열쇠로 다시 불러 쓰는 곳이 없다.
                if l.get("context") or not b.doc:
                    sha_l = l["sha256"]
                    if sha_l not in pcache:  # 앞 조각이 같은 원문의 골격을 이미 넣었으면 값이 같다
                        pcache[sha_l] = (l["id"], l["name"], l if l.get("context") else context_view(l))
                        pcache_dirty = True
        if err is not None:
            bad.append(err)
            continue
        if l is not None:
            b.files_sha256[f] = l["sha256"]
        if l and l["id"] and l["id"] in seen_ids:
            dup.append(f"{f}: 법령ID {l['id']} 중복 (먼저 읽은 {seen_ids[l['id']]} 를 쓴다)")
        elif l and l["id"]:
            seen_ids[l["id"]] = f
            laws.append(l)
        else:
            bad.append(f)

    live = set(b.files_sha256.values()) | used_fshas  # 이번 원문에 없는 판은 지운다: 안 지우면 재빌드마다 커진다(#300)
    stale = [k for k in pcache if k not in live]
    for k in stale:
        del pcache[k]
    if pcache_dirty or stale:
        _save_parse_cache(b.parse_cache_path, pcache)
    if getattr(a, "parse_cache", None):
        print(f"[1 parse] 파싱 캐시 적중 {n_hit}/{len(b.all_files)} (새로 파싱 {len(miss_tasks)})", flush=True)

    for df in b.detc_files + b.case_files + b.trty_files:
        if b.cur_fsha_pre and df in b.cur_fsha_pre:
            b.files_sha256[df] = b.cur_fsha_pre[df]
        elif os.path.exists(df):
            b.files_sha256[df] = _sha256_file(df)[1]

    if a.date:  # 기준일보다 뒤에 시행되는 조는 문장층 검사에서 뺀다 (지금 시행 중인 조와 짝지어 충돌로 읽지 않게)
        for l in laws:
            for art in l["articles"]:
                eff = _NON_DIGIT_RX.sub("", art.get("effective", "") or "")
                if len(eff) == 8 and eff > a.date:
                    art["future"] = True; b.nfuture += 1
        mark_expired(laws, a.date)  # 부칙이 정한 효력 기한이 지난 조항: 규범 레코드에 표지를 달아 충돌 짝에서 뺀다 (#214)
    for l in laws:
        if l.get("doc"):
            b.doc_stats.update({"docs": 1, "docs_read": bool(l["articles"]), **l["doc_stats"]})
    nctx = sum(1 for l in laws if l.get("context"))
    print(f"[1 parse] {len(laws) - nctx}개 {kdocs.NAME.get(b.doc, '법령')} + 문맥 전용 {nctx}개, 해석 실패 {len(bad)}, 법령ID 중복으로 건너뜀 {len(dup)}")

def _resolve_rust(b):
    """klaw-resolve 로 resolve(b.laws) 와 같은 (refs, deleg, junyong) 을 얻는다.
    파이썬에서 junyong 의 원소는 refs 의 원소와 같은 dict 객체라서 check 가 refs 를 고치면 junyong 에도 보인다.
    그래서 junyong 줄은 내용이 같은 refs 의 (처음) 객체로 바꿔 넣는다. 내용이 같은 두 인용은 check 가 똑같이 고친다."""
    d = os.path.join(_rust_dir(b), "resolve")
    _rust_run([b.rust["resolve"]["klaw-resolve"], "--jobs", _rust_jobs(b), "--annex", "--out", d, _rust_laws_jsonl(b)])
    with open(os.path.join(d, "junyong.jsonl"), encoding="utf-8") as fh:
        jlines = fh.read().splitlines()
    want, by_line, refs = set(jlines), {}, []
    with open(os.path.join(d, "refs.jsonl"), encoding="utf-8") as fh:
        for i, ln in enumerate(fh):
            r = json.loads(ln)
            refs.append(r)
            ln = ln.rstrip("\n")
            if ln in want and ln not in by_line:
                by_line[ln] = i
    missing = [ln for ln in jlines if ln not in by_line]
    if missing:
        raise RuntimeError(f"klaw-resolve: refs 에 없는 준용 {len(missing)}개: {missing[0][:200]}")
    b.junyong_idx = [by_line[ln] for ln in jlines]
    junyong = [refs[i] for i in b.junyong_idx]
    b.rust_resolve = d
    with open(os.path.join(d, "deleg.jsonl"), encoding="utf-8") as fh:
        deleg = [json.loads(ln) for ln in fh]
    print(f"[2 resolve] Rust 링커(klaw-resolve)로 법령 {len(b.laws)}개 풀음")
    return refs, deleg, junyong

def stage_resolve(b):
    """[2 resolve] 인용 링커. 다음 실행이 증분 판정에 쓸 state(원문 해시, 인용 간선)도 여기서 만든다."""
    if "resolve" in b.rust and not b.doc:
        b.refs, b.deleg, b.junyong = _resolve_rust(b)
    else:
        b.refs, b.deleg, b.junyong = resolve(b.laws, b.jobs)
    refs = b.refs
    print(f"[2 resolve] 인용 {len(refs)}개 (코퍼스 밖 {sum(1 for r in refs if r['dst'] is None)}), 위임 문구 {len(b.deleg)}, 준용 {len(b.junyong)}")
    b.cur_state = {"sha256": {l["id"]: l["sha256"] for l in b.laws},
                   "files_sha256": b.files_sha256 if not (b.bad or b.dup) else None,  # 예전과 같이 중복도 증분 생략 조건
                   "args_sig": b.args_sig,
                   "edges": sorted({(r["src"], r["dst"]) for r in refs if r.get("dst") and r["src"] != r["dst"]})}

def stage_incremental(b):
    """[incremental] 이전 state 와 견줘 바뀐 법령과 그것을 (추이적으로) 인용하는 법령을 적는다.
    법령·원문 파일·인자·출력이 모두 그대로면 멈춘다."""
    if not (b.a.incremental and os.path.exists(b.state_path)):
        return
    try:
        with open(b.state_path, "rb") as sf:
            prev = _loads(sf.read())
        prev["sha256"], prev["edges"]
    except Exception as e:  # 깨진 state.json 은 없는 것으로 보고 전체를 다시 본다(#300)
        print(f"[incremental] state.json 을 읽지 못해 전체를 다시 본다: {type(e).__name__}")
        return
    cur = b.cur_state
    changed = {lid for lid, h in cur["sha256"].items() if prev["sha256"].get(lid) != h} | (set(prev["sha256"]) - set(cur["sha256"]))
    dirty = analysis.remembered_set({tuple(e) for e in prev["edges"]} | {tuple(e) for e in cur["edges"]})(changed)
    json.dump({"changed": sorted(changed), "dirty": sorted(dirty)}, open(b.path("incremental.json"), "w", encoding="utf-8", newline="\n"), ensure_ascii=False)
    print(f"[incremental] 바뀐 법령 {len(changed)}, 다시 볼 법령(그것을 인용하는 법령 포함) {len(dirty)} / {len(cur['sha256'])}")
    if (not changed and prev.get("args_sig") == b.args_sig and b.outputs_ok
            and cur["files_sha256"] is not None
            and prev.get("files_sha256") == cur["files_sha256"]):
        print("[incremental] 변경 없음: 이전 결과를 그대로 둔다")
        return True

def _check_rust(b):
    """klaw-check 로 check(+ detc_check). 결함은 OUT/faults.jsonl 에 바로 쓰고, check 가 고친 인용을 다시 읽어
    b.refs 로 삼는다(junyong 은 같은 dict 객체가 되게 refs 안의 자리로 다시 잇는다). b.ok 는 만들지 않고 건수만 돌려준다.
    알려진 차이: 준용 순환(junyongCycle)의 차례와 law·art 는 파이썬이 set 차례(PYTHONHASHSEED)를 따르므로 실행마다 다르다(#206)."""
    d = _rust_dir(b)
    if b.rust_resolve and os.path.isdir(b.rust_resolve):
        refs_p, deleg_p, annex_p = (os.path.join(b.rust_resolve, n) for n in ("refs.jsonl", "deleg.jsonl", "annex.jsonl"))
        jidx = b.junyong_idx
    else:
        refs_p = _write_jsonl(os.path.join(d, "refs.jsonl"), b.refs)
        deleg_p = _write_jsonl(os.path.join(d, "deleg.jsonl"), b.deleg)
        annex_p = _write_jsonl(os.path.join(d, "annex.jsonl"), annex_refs(b.laws))
        pos = {id(r): i for i, r in enumerate(b.refs)}
        jidx = [pos[id(j)] for j in b.junyong]
    jidx_p = os.path.join(d, "junyong_idx.txt")
    with open(jidx_p, "w") as fo:
        fo.write("".join(f"{i}\n" for i in jidx))
    refs2_p, stats_p = os.path.join(d, "refs.checked.jsonl"), os.path.join(d, "check_stats.json")
    cmd = [b.rust["check"]["klaw-check"], "check", "--laws", _rust_laws_jsonl(b), "--laws-plain", "--refs", refs_p, "--deleg", deleg_p,
           "--junyong-idx", jidx_p, "--annex", annex_p, "--faults-out", b.path("faults.jsonl"), "--refs-out", refs2_p,
           "--stats-out", stats_p, "--jobs", _rust_jobs(b)]
    if b.a.date:
        cmd += ["--date", b.a.date]
    if b.detc_dirs:
        cmd += ["--detc", ",".join(b.detc_dirs), "--snapshot", b.eff_date]
    _rust_run(cmd)
    with open(stats_p, encoding="utf-8") as fh:
        st = json.load(fh)
    b.refs = []
    with open(refs2_p, encoding="utf-8") as fh:
        for ln in fh:
            b.refs.append(json.loads(ln))
    b.junyong = [b.refs[i] for i in jidx]
    b.rust_refs_checked = refs2_p  # emit 이 그대로 읽는다
    with open(b.path("faults.jsonl"), encoding="utf-8") as fh:
        b.faults = [json.loads(ln) for ln in fh]
    print(f"[3 check] Rust(klaw-check)로 인용 {st['refs']}개 검사")
    if b.detc_dirs:
        print(f"[3b detc] 헌재결정례 {st['detc_seen']}건 대조, 위헌·불합치 조문 현존 신호 {st['detc_faults']}")
    return st["refs_ok"]

def stage_check(b):
    """[3 check] 구조 검사(+ [3b detc] 헌재결정례 대조). faults.jsonl, summary.json 을 쓴다."""
    laws = b.laws
    if "check" in b.rust and not b.doc:
        n_ok = _check_rust(b)
        faults = b.faults
    else:
        b.faults, b.ok = check(laws, b.refs, b.deleg, b.junyong, annex_refs(laws), b.a.date, b.doc_stats)
        faults = b.faults
        if b.doc:
            print(f"[3 check] {kdocs.NAME[b.doc]}: " + ", ".join(f"{k} {v}" for k, v in sorted(b.doc_stats.items())))
        if b.detc_dirs:
            dfs, nd = detc_check(b.detc_dirs, laws, b.eff_date)
            faults += dfs
            print(f"[3b detc] 헌재결정례 {nd}건 대조, 위헌·불합치 조문 현존 신호 {len(dfs)}")
        n_ok = len(b.ok)
    extra_faults = False
    trty_stats = None
    if b.trty_dirs:
        import ktrty
        treaties = ktrty.load_treaties(b.trty_dirs)
        trows, tfs, trty_stats = ktrty.treaty_check(treaties, b.refs, laws)
        faults += tfs
        if tfs:
            extra_faults = True
        os.makedirs(b.out, exist_ok=True)
        with open(b.path("treaty_cites.jsonl"), "w", encoding="utf-8", newline="\n") as fo:
            for r in trows:
                fo.write(json.dumps(r, ensure_ascii=False) + "\n")
        print(f"[3e trty] 조약 {trty_stats.get('treaties', 0)}건(조 구조 {trty_stats.get('treaties_with_articles', 0)}), "
              f"조약 인용 {trty_stats.get('cites', 0)}, 조까지 이음 {trty_stats.get('live', 0)}, 신호 {len(tfs)}")
        if getattr(b.a, "trty_norms", False):
            nrows, trty_stats["norms"] = ktrty.treaty_norms(treaties)
            with open(b.path("treaty_norms.jsonl"), "w", encoding="utf-8", newline="\n") as fo:
                for r in nrows:
                    fo.write(json.dumps(r, ensure_ascii=False, default=list) + "\n")
            ns = trty_stats["norms"]
            print(f"[3e trty] 조약 {ns['treaties']}건의 문장·항목 {ns['units']}개 중 {ns['parsed']}개를 IR 로 "
                  f"({ns['coverage'] * 100:.2f}%), 검사는 하지 않음(#190)")
    case_stats = None
    if b.case_dirs:
        import kcase
        crows, cfs, case_stats = kcase.case_check(b.case_dirs, laws)
        faults += cfs
        if cfs:
            extra_faults = True
        os.makedirs(b.out, exist_ok=True)
        with open(b.path("case_cites.jsonl"), "w", encoding="utf-8", newline="\n") as fo:
            for r in crows:
                fo.write(json.dumps(r, ensure_ascii=False) + "\n")
        name = {"prec": "판례", "expc": "법령해석례", "decc": "행정심판례"}
        print("[3d cases] " + ", ".join(
            f"{name[k]} {v.get('docs', 0)}건(인용 {v.get('cites', 0)}, 이음 {v.get('linked', 0)}, 신호 {v.get('signal', 0)})"
            for k, v in case_stats.items()))
    cnt = defaultdict(int)
    for f in faults:
        cnt[(f["grade"], f["kind"])] += 1
    print(f"[3 check] 유효 인용 {n_ok}, 진단 {len(faults)}: " + ", ".join(f"{g}/{k} {n}" for (g, k), n in sorted(cnt.items())))
    os.makedirs(b.out, exist_ok=True)
    if "check" not in b.rust or b.doc or extra_faults:  # Rust 가 이미 썼더라도 추가 신호가 있으면 다시 쓴다
        with open(b.path("faults.jsonl"), "w", encoding="utf-8", newline="\n") as fo:
            for f in faults:
                fo.write(json.dumps(f, ensure_ascii=False) + "\n")
    dump_jsonl(b.path("expiry.jsonl"), [{"law": l["id"], "law_name": l["name"], "linked": ok, **x}
                                        for l in laws if not l.get("context") and l.get("expiry")
                                        for ok, xs in ((True, l["expiry"]["targets"]), (False, l["expiry"]["skipped"])) for x in xs])
    bad, dup = b.bad, b.dup
    json.dump({"laws": len(laws), "parse_failed": bad[:200], "parse_failed_count": len(bad),
               "duplicate_skipped": dup[:200], "duplicate_skipped_count": len(dup), "refs": len(b.refs),
               "future_articles_skipped": b.nfuture,
               **({} if b.doc else {"expiry": expiry_summary(laws)}),  # 법령 아닌 원문은 부칙을 읽지 않는다: 0 으로 적으면 본 것처럼 읽힌다
               "law_articles": {l["id"]: len(l["articles"]) for l in laws if not l.get("context")},
               "roundtrip_checked": sum(l.get("roundtrip_checked", 0) for l in laws),
               "roundtrip_ok": sum(l.get("roundtrip_ok", 0) for l in laws),
               **({"doc": b.doc, "doc_stats": dict(b.doc_stats)} if b.doc else {}),
               "refs_ok": n_ok, "faults": {f"{g}/{k}": n for (g, k), n in cnt.items()},
               **({"cases": case_stats} if case_stats is not None else {}),
               **({"treaties": trty_stats} if trty_stats is not None else {})},
              open(b.path("summary.json"), "w", encoding="utf-8", newline="\n"), ensure_ascii=False, indent=1)

def stage_emit(b):
    """[4 emit] 구조 Lean 모듈 (Laws/, Refs/)."""
    if b.a.no_lean:
        return
    if "emit" in b.rust:
        # 입력: parse 뒤의 법령(resolve 와 같은 파일), check 가 고친 뒤의 인용, stage_check 가 쓴 faults.jsonl
        d = _rust_dir(b)
        refs_p = b.rust_refs_checked or _write_jsonl(os.path.join(d, "refs.emit.jsonl"), b.refs)
        b.mods = json.loads(_rust_run([b.rust["emit"]["klaw-emit"], "--laws", _rust_laws_jsonl(b), "--refs", refs_p,
                                       "--faults", b.path("faults.jsonl"), "--out", b.out, "--kernel", LEAN_SRC,
                                       "--jobs", _rust_jobs(b)]))
        print("[4 emit] Rust(klaw-emit)로 구조 Lean 을 씀")
    else:
        b.mods = emit(b.laws, b.refs, b.faults, b.out)
    print(f"[4 emit] 구조 Lean 모듈 {len(b.mods)}개")

def stage_tables(b):
    """[4b tax] 누진 구간표, [4c equiv] 세율표 함수 동치, [4d cap] 위임 한도, [4f surch] 과징금 산정 사슬(#224),
    [4e mirror] 대응, [4f amend] 개정 영향, [4e quorum] 특칙·원칙 비율 요건, [4f hours] 근로시간 상한·연장 허용, 위임 근거 대조(#205), [4f limit] 공소시효 표와 법정형(#210)."""
    if b.doc:  # 법률 ↔ 시행령 표 대조는 법령 빌드의 일이다. 출력 파일만 비워 둔다(증분 판정 _outputs_ready)
        for fn in ("brackets.jsonl", "equiv.jsonl", "caps.jsonl", "surcharges.jsonl", "amend_impact.jsonl", "quorum.jsonl", "hours.jsonl", "limitation.jsonl"):
            dump_jsonl(b.path(fn), [])
        return
    import ktax, kequiv, kcap, kmirror, kamend_impact, kquorum, kdeleg, ksurch, khours, klimit
    laws, wif = b.laws, (None if b.a.no_lean else write_if_changed)
    if "tables" in b.rust:
        return _tables_rust(b, kcap, kdeleg, ksurch, kquorum, khours, klimit, wif)
    tabs, tmods, tst = ktax.run(laws, b.out, wif)
    b.mods += tmods
    eqs, emods = kequiv.run(tabs, b.out, wif)
    b.mods += emods
    print(f"[4c equiv] 명시 세율표 {len(eqs)}쌍: 동치 {sum(e['status'] == 'ok' for e in eqs)}, "
          f"반례 {sum(e['status'] == 'counterexample' for e in eqs)}, 보류 {sum(e['status'] == 'hold' for e in eqs)}")
    cps, cwhy, cmods = kcap.run(laws, b.out, wif)
    b.mods += cmods
    print(f"[4c cap] 한도를 둔 위임 {len(cps)}쌍 대조, 한도 위반 {sum(not c['ok'] for c in cps)}"
          + (" (짝짓지 못함: " + ", ".join(f"{k} {v}" for k, v in sorted(cwhy.items())) + ")" if cwhy else ""))
    drs, dwhy, dmods = kdeleg.run(laws, b.out, wif, b.a.date)
    b.mods += dmods
    print(kdeleg.summary(drs, dwhy))
    sch, sst, smods = ksurch.run(laws, b.out, wif)
    b.mods += smods
    print(ksurch.summary_line(sch, sst))
    lst, lmods = klimit.run(laws, b.out, wif)
    b.mods += lmods
    print(klimit.summary(lst))
    mis, mst, mmods = kmirror.run(laws, b.out, wif)
    b.mods += mmods
    print(f"[4d mirror] 국세 대응 조문 {mst['paired']}개 · 값 {mst['items']}개 대조, 어긋남 {mst['unmatched']}"
          f" ({mst['articlesFlagged']}개 조문, 일몰 지남 {mst['sunsetPassed']}, 대응 없음 {mst['noCounterpart']})")
    ais, ast, amods = kamend_impact.run(laws, b.out, wif)
    b.mods += amods
    ac = ast["classifications"]
    print(f"[4f amend] 숫자 개정 {len(ais)}건: " + ", ".join(f"{k} {ac[k]}" for k in sorted(ac)))
    qps, qwhy, qmods = kquorum.run(laws, b.out, wif)
    b.mods += qmods
    qrel = Counter(p["relation"] for p in qps)
    print(f"[4e quorum] 특칙·원칙 비율 요건 {len(qps)}짝 대조: " + ", ".join(f"{k} {qrel[k]}" for k in ("same", "wider", "narrower", "apart"))
          + (" (읽지 못함: " + ", ".join(f"{k} {v}" for k, v in sorted(qwhy.items()) if k != "outOfScope") + f"; 범위 밖 {qwhy['outOfScope']})" if qwhy else ""))
    _, hps, hmods, hst = khours.run(laws, b.out, wif, b.a.date or path_date(b.a.raw), b.all_files)
    b.mods += hmods
    print(khours.summary_line(hst))
    tg = Counter(f"{f['grade']}/{f['kind']}" for t in tabs for f in t["faults"])
    print(f"[4b tax] 누진 구간표 {tst['tables']}개 중 {tst['read']}개 형식화 ({tst['rows']}행, 못 읽은 행 {tst['row_failed']}), "
          f"결함 {tst['faults']}" + (": " + ", ".join(f"{k} {v}" for k, v in sorted(tg.items())) if tg else ""))

def _fines(b, S, kfine):
    """kfine.check_fines(b.laws, S.level_of, units) 또는 KLAW_RUST 에 fines 가 있으면 klaw-num fines 의 줄(키 순서까지 같음)."""
    if "fines" not in b.rust:
        return kfine.check_fines(b.laws, S.level_of, units)
    out = _rust_run([b.rust["fines"]["klaw-num"], "fines", "--laws", _rust_laws_jsonl(b), "--jobs", _rust_jobs(b)])
    print(f"[7 fine] Rust(klaw-num)로 과태료 금액을 읽음")
    return [json.loads(x) for x in out.splitlines() if x.strip()]

def _tables_rust(b, kcap, kdeleg, ksurch, kquorum, khours, klimit, wif):
    """stage_tables 를 klaw-tables(ktax·kequiv·kmirror, amend 로 kamend_impact)와 klaw-num caps(kcap), kdeleg·ksurch·klimit·kquorum·khours 으로. b.mods 차례(tmods, emods, cmods, dmods, smods, lmods, mmods,
    amods, qmods)와 출력 줄이 같다."""
    cmd = [b.rust["tables"]["klaw-tables"], "run", "--laws", _rust_laws_jsonl(b), "--out", b.out, "--jobs", _rust_jobs(b)]
    if b.a.no_lean:
        cmd.append("--no-lean")
    s = json.loads(_rust_run(cmd))
    print("[4b tax] Rust(klaw-tables)로 누진 구간표·세율표 동치·국세 대응을 봄")
    b.mods += s["tmods"]
    b.mods += s["emods"]
    e = s["equiv"]
    print(f"[4c equiv] 명시 세율표 {e['pairs']}쌍: 동치 {e['ok']}, 반례 {e['counterexample']}, 보류 {e['hold']}")
    ccmd = [b.rust["tables"]["klaw-num"], "caps", "--laws", _rust_laws_jsonl(b), "--out", b.out, "--jobs", _rust_jobs(b)]
    if wif is None:
        ccmd.append("--no-lean")
    c = json.loads(_rust_run(ccmd))
    with open(os.path.join(b.out, "caps.jsonl"), encoding="utf-8") as fh:
        cps = [json.loads(x) for x in fh]
    cwhy, cmods = c["why"], c["mods"]
    b.mods += cmods
    print(f"[4c cap] 한도를 둔 위임 {len(cps)}쌍 대조, 한도 위반 {sum(not c['ok'] for c in cps)}"
          + (" (짝짓지 못함: " + ", ".join(f"{k} {v}" for k, v in sorted(cwhy.items())) + ")" if cwhy else ""))
    drs, dwhy, dmods = kdeleg.run(b.laws, b.out, wif, b.a.date)
    b.mods += dmods
    print(kdeleg.summary(drs, dwhy))
    scmd = [b.rust["tables"]["klaw-tables"], "surch", "--laws", _rust_laws_jsonl(b), "--out", b.out, "--jobs", _rust_jobs(b)]
    if wif is None:
        scmd.append("--no-lean")
    sm = json.loads(_rust_run(scmd))
    b.mods += sm["mods"]
    print(sm["line"])
    lcmd = [b.rust["tables"]["klaw-tables"], "limit", "--laws", _rust_laws_jsonl(b), "--out", b.out, "--jobs", _rust_jobs(b)]
    if wif is None:
        lcmd.append("--no-lean")
    lm = json.loads(_rust_run(lcmd))
    b.mods += lm["mods"]
    print(lm["line"])
    b.mods += s["mmods"]
    mst = Counter(s["mirror"])
    print(f"[4d mirror] 국세 대응 조문 {mst['paired']}개 · 값 {mst['items']}개 대조, 어긋남 {mst['unmatched']}"
          f" ({mst['articlesFlagged']}개 조문, 일몰 지남 {mst['sunsetPassed']}, 대응 없음 {mst['noCounterpart']})")
    # 개정 영향(kamend_impact.run): amend_impact.jsonl·AmendImpact.lean 을 쓰고 항목 수(ais)·통계(ast)·amods 를 돌려준다
    acmd = [b.rust["tables"]["klaw-tables"], "amend", "--laws", _rust_laws_jsonl(b), "--out", b.out, "--jobs", _rust_jobs(b)]
    if wif is None:
        acmd.append("--no-lean")
    am = json.loads(_rust_run(acmd))
    ast, amods = am["ast"], am["amods"]
    b.mods += amods
    ac = ast["classifications"]
    print(f"[4f amend] 숫자 개정 {am['ais']}건: " + ", ".join(f"{k} {ac[k]}" for k in sorted(ac)))
    qps, qwhy, qmods = kquorum.run(b.laws, b.out, wif)
    b.mods += qmods
    qrel = Counter(p["relation"] for p in qps)
    print(f"[4e quorum] 특칙·원칙 비율 요건 {len(qps)}짝 대조: " + ", ".join(f"{k} {qrel[k]}" for k in ("same", "wider", "narrower", "apart"))
          + (" (읽지 못함: " + ", ".join(f"{k} {v}" for k, v in sorted(qwhy.items()) if k != "outOfScope") + f"; 범위 밖 {qwhy['outOfScope']})" if qwhy else ""))
    hf_p = os.path.join(b.out, ".hours_files.tmp")
    with open(hf_p, "w", encoding="utf-8") as hfo:
        for f in b.all_files:
            hfo.write(f + "\n")
    try:
        hcmd = [b.rust["tables"]["klaw-tables"], "hours", "--laws", _rust_laws_jsonl(b), "--out", b.out,
                "--date", b.a.date or path_date(b.a.raw), "--files-list", hf_p, "--jobs", _rust_jobs(b)]
        if wif is None:
            hcmd.append("--no-lean")
        hm = json.loads(_rust_run(hcmd))
    finally:
        if os.path.exists(hf_p):
            os.remove(hf_p)
    b.mods += hm["mods"]
    print(hm["line"])
    tst, tg = s["tax"], s["tax_grades"]
    print(f"[4b tax] 누진 구간표 {tst['tables']}개 중 {tst['read']}개 형식화 ({tst['rows']}행, 못 읽은 행 {tst['row_failed']}), "
          f"결함 {tst['faults']}" + (": " + ", ".join(f"{k} {v}" for k, v in tg) if tg else ""))

def _sem_rust(b, S):
    """stage_sem 전체를 klaw-sem 으로(#180, 켜려면 KLAW_RUST 에 sem). libkiwi 를 쓸 수 있으면(ksemcheck.rust_knp) klaw-sem 이
    명사구 층을 그 자리에서 분석해 한 번만 돌고, 레코드 캐시는 klaw-sem 이, _knp_cache.pkl 은 knp_cache_add 가 쓴다. 그렇지 않고 명사구 층이 켜져 있으면 두 번 돈다:
    첫 번째(--knp-collect)는 law_records 가 knp.analyze 를 부를 주어 글(run_sem 과 준용 치환 뒤)을 모으고 sem 캐시를 채우며,
    파이썬(kiwipiepy)이 그 글만 분석해 표를 만든 뒤 두 번째가 표를 받아 최종 출력을 쓴다(sem 캐시를 읽으므로 빠름).
    법령별 레코드 캐시(sem/_rec)와 색인은 klaw-sem 이, 명사구 캐시(_knp_cache.pkl)는 파이썬이 파이썬 run_sem 과 같은 내용으로 쓴다.
    돌려줌: (coverage, 캐시 재사용 수, 준용 이동 수, 법령 오류 수)."""
    d = os.path.join(_rust_dir(b), "klaw-sem")
    os.makedirs(d, exist_ok=True)
    refs_p = b.rust_refs_checked or _write_jsonl(os.path.join(d, "refs.jsonl"), b.refs)
    jun_p = _write_jsonl(os.path.join(d, "junyong.jsonl"), b.junyong)
    common = ["--version", S.VERSION, "--json", "orjson" if S._orjson is not None else "std", "--jobs", _rust_jobs(b)]
    ord_paths = getattr(b, "ord_deleg_paths", None) or []
    od_arg = ["--ord-deleg", ",".join(ord_paths)] if ord_paths else []
    base = [b.rust["sem"]["klaw-sem"], "run", "--laws", _rust_laws_jsonl(b), "--out", b.out, "--refs", refs_p, "--junyong", jun_p] + common + od_arg
    cov, typ, r1, r2, chp = (os.path.join(d, n) for n in ("coverage.json", "typing.jsonl", "report1.json", "report2.json", "chains.json"))
    rec_bin = _find_rust_bin("klaw-rec", "klaw-rec")
    if not rec_bin:
        sys.exit("KLAW_RUST: sem 단계에는 klaw-rec 도 필요합니다. rust/ 에서 cargo build --release 를 먼저 하세요")
    pen, pen_st = os.path.join(d, "penalty_targets.jsonl"), os.path.join(d, "penalty_stats.json")
    import knp as _knp
    kiwi_args, why = S.rust_knp() if _knp.available() else (None, None)
    if _knp.available():
        S.knp_note(kiwi_args, why)
    # 법령별 레코드 캐시(sem/_rec/<법령>.pkl, 색인 _rec_index.pkl, #180)는 klaw-sem 이 파이썬 run_sem 과 같은 꼴로 쓴다(--rec-ver)
    rec_ver = ["--rec-ver", S.rec_ver_json()]
    if kiwi_args:
        # 명사구 층을 klaw-sem 이 libkiwi(klaw-knp)로 그 자리에서 분석하므로 한 번만 돈다(글 모으기·표가 없다).
        # 다시 분석한 법령에서 부른 글의 템플릿(--knp-templates)을 _knp_cache.pkl 에 더한다.
        tp = os.path.join(d, "knp_tpl.jsonl")
        _rust_run(base + kiwi_args + rec_ver + ["--knp-templates", tp, "--report", r1, "--chains-out", chp, "--coverage", cov,
                                                "--typing", typ, "--penalty", pen, "--penalty-stats", pen_st])
        S.knp_cache_add(b.out, tp)
        b.rust_penalty = (pen, pen_st)
        with open(r1, encoding="utf-8") as fh:
            rep1 = json.load(fh)
        with open(cov, encoding="utf-8") as fh:
            b.rep = json.load(fh)
        with open(typ, encoding="utf-8") as fh:
            b.typing = [json.loads(x) for x in fh]
        print(f"[5 sem] Rust 문장층(klaw-sem)으로 법령 {rep1['laws']}개")
        return b.rep, rep1["cached"], rep1["junyong_moved"], rep1["errors"]
    # 첫 번째: sem 캐시를 채우고(캐시 재사용 수는 이 실행의 것), 위임 사슬과 명사구 층이 부를 주어 글을 모은다
    cp, todo_p = os.path.join(d, "knp.collect.jsonl"), os.path.join(d, "rec_todo.json")
    _rust_run(base + rec_ver + ["--rec-todo-out", todo_p, "--knp-collect", cp, "--report", r1, "--chains-out", chp])
    with open(cp, encoding="utf-8") as fh:
        texts = [json.loads(x) for x in fh]
    # 명사구 캐시(_knp_cache.pkl)와 명사구 표 (klaw-rec 를 씀). 레코드 캐시는 두 번째 실행이 쓴다
    kp = S.sem_caches_rust([l for l in b.laws if not l.get("context")], b.out, chp, b.rust["sem"]["klaw-sem"], rec_bin,
                           common + od_arg, texts, os.path.join(d, "caches"), b.jobs, todo_path=todo_p, ord_deleg_paths=ord_paths)
    # 두 번째: 표를 받아 최종 출력(sem 캐시를 읽으므로 문장 분석을 다시 하지 않음. volatile 법령만 다시)
    _rust_run(base + rec_ver + ["--rec-todo", todo_p] + (["--knp", kp] if kp else []) + ["--coverage", cov, "--typing", typ, "--report", r2,
                                                      "--penalty", pen, "--penalty-stats", pen_st])
    b.rust_penalty = (pen, pen_st)
    with open(r1, encoding="utf-8") as fh:
        rep1 = json.load(fh)
    with open(r2, encoding="utf-8") as fh:
        rep2 = json.load(fh)
    with open(cov, encoding="utf-8") as fh:
        b.rep = json.load(fh)
    with open(typ, encoding="utf-8") as fh:
        b.typing = [json.loads(x) for x in fh]
    print(f"[5 sem] Rust 문장층(klaw-sem)으로 법령 {rep1['laws']}개 (명사구 층이 부를 글 {len(texts)})")
    return b.rep, rep1["cached"], rep2["junyong_moved"], rep2["errors"]

def stage_sem(b):
    """[5 sem] 문장층 IR (+ [5b junyong] 준용 규범을 호출 지점으로). 결과는 b.rep 와 OUT/sem/ 캐시."""
    if b.a.no_sem:
        return
    import ksemcheck as S, time
    t0 = time.time()
    laws = b.laws
    ord_out = os.path.join(b.out, "ordinance_delegations.jsonl")
    S.write_ordinance_delegations(laws, ord_out)
    b.ord_deleg_paths = [p for p in [ord_out] + list(b.ord_deleg_from) if p and os.path.exists(p)]
    ord_deleg = S.load_ordinance_delegation_names(b.ord_deleg_paths)
    if "sem" in b.rust:
        rep, cached, npj, nerr = _sem_rust(b, S)
        print(f"[5b junyong] 치환을 갖춘 준용 {npj}건의 규범을 호출 지점으로 옮김")
        if b.norms_from:
            next_ = S.import_norms(b.norms_from, b.out)
            print(f"[5c norms] 법령 빌드에서 같은 비교 열쇠의 규범 {next_['norm']}개, 수치 {next_['qty']}개, 정의 {next_['def']}개를 함께 봄")
        _print_sem(b, rep, cached, nerr, t0)
        return
    chains = S.delegation_chains(laws, b.refs)
    front = b.rust.get("sem_front", {}).get("ksem-front")
    rec = b.rust.get("sem_rec", {}).get("klaw-rec")
    total, errs, cached, b.typing = S.run_sem([l for l in laws if not l.get("context")], b.out, b.jobs, chains,
                                              front=front, front_dir=os.path.join(_rust_dir(b), "sem") if (front or rec) else None,
                                              rec=rec, ord_deleg=ord_deleg, ord_deleg_paths=b.ord_deleg_paths)
    npj = S.propagate_junyong(laws, b.junyong, b.out, chains)
    print(f"[5b junyong] 치환을 갖춘 준용 {npj}건의 규범을 호출 지점으로 옮김")
    if b.norms_from:
        next_ = S.import_norms(b.norms_from, b.out)
        print(f"[5c norms] 법령 빌드에서 같은 비교 열쇠의 규범 {next_['norm']}개, 수치 {next_['qty']}개, 정의 {next_['def']}개를 함께 봄")
    b.rep = S.coverage(total, errs)
    b.sem_errors = errs
    _print_sem(b, b.rep, cached, len(errs), t0)

def _print_sem(b, rep, cached, nerr, t0):
    import time
    print(f"[5 sem] 문장·항목 {rep['units']}개 중 {rep['parsed']}개를 IR 로 ({rep['coverage']*100:.2f}%), "
          f"모호 {rep['ambiguous']}개, 캐시 재사용 법령 {cached}, 법령 오류 {nerr}  ({time.time()-t0:.0f}초)")
    if b.np_layer is False:
        print("        명사구 층 꺼짐 (kiwipiepy 없음, coverage.json np_layer=false)")
    for u, c in rep["by_unit"].items():
        print(f"        {u:8s} {c['ok']:>9} / {c['ok']+c['fail']:<9} {c['rate']*100:6.2f}%")
    print("        실패 사유: " + ", ".join(f"{k} {v}" for k, v in rep["fail_reason"].items()))

# ---------------------------------------------------------------- 벌칙이 인용한 조·항의 양상 (#141, M)
_PEN_MODS = ("PENALTY", "SANCTION")
_PEN_VIOL_RX = re.compile(r"⟦R(\d+)⟧(?:의\s*규정)?(?:을|를)\s*위반")
_PEN_ART_RX = re.compile(r"^제(\d+)조(?:의(\d+))?(?:제(\d+)항)?$")
_PEN_PARA_RX = re.compile(r"^제(\d+)항$")
# 행위를 정하지 않는 양상. DECL(서술형 "…를 보고한다"), PERM, ESTABLISH, APPLY(준용으로 의무를 끌어옴) 등은 넣지 않는다:
# 하나라도 있으면 후보로 내지 않는다(정밀도 우선)
_NONDUTY_MODS = frozenset(("DEF", "DELEG", "DELEG_PERM", "PURPOSE", "ENUM", "EFFECTIVE", "NOAPPLY", "DEEM", "PRESUME"))
_LEAN_MOD = {"OBL": "some .obl", "PROH": "some .proh", "PERM": "some .perm", "NOPOWER": "some .nopower"}


def penalty_targets(sem_dir, laws):
    """벌칙·과태료 문장이 '⟦Rk⟧를 위반한 자'로 가리키는 같은 법의 제N조(제M항)의 모든 단위·모든 읽기에 의무·금지가 없으면 후보.
    대상 단위 하나라도 형식화 실패면 보류. 다른 법령·'같은 법' 인용은 범위 밖으로 센다. 돌려주는 것: (후보 행, 집계)"""
    out, st = [], Counter()
    for l in laws:
        if l.get("context"):
            continue
        fp = os.path.join(sem_dir, f"{l['id']}.jsonl")
        if not os.path.exists(fp):
            continue
        recs = []
        with open(fp, encoding="utf-8") as fh:
            for line in fh:
                r = json.loads(line)
                if not r.get("_meta"):
                    recs.append(r)
        for r in recs:
            if r.get("mod") not in _PEN_MODS or not r.get("ok"):
                continue
            idxs = set()
            for rd in r.get("ir") or ():
                for fld in [rd.get("subj") or ""] + [c if isinstance(c, str) else json.dumps(c, ensure_ascii=False) for c in rd.get("conds") or ()]:
                    idxs.update(int(m.group(1)) for m in _PEN_VIOL_RX.finditer(fld))
            for k in sorted(idxs):
                refs = r.get("refs") or []
                if k >= len(refs):
                    continue
                lab = "".join(refs[k].split())
                st["penalty_refs"] += 1
                m = _PEN_ART_RX.match(lab)
                if m:
                    ta, tp = artnum(m.group(1), m.group(2) or ""), int(m.group(3) or 0)
                elif _PEN_PARA_RX.match(lab):
                    ta, tp = r["art"], int(_PEN_PARA_RX.match(lab).group(1))
                else:
                    st["out_of_scope"] += 1
                    continue
                tg = [x for x in recs if x["art"] == ta and (not tp or x["para"] == tp)]
                if not tg:
                    st["no_target"] += 1
                    continue
                if not all(x.get("ok") for x in tg):
                    st["held_failed"] += 1
                    continue
                mods = sorted({x["mod"] for x in tg if x.get("mod")} | {rd["mod"] for x in tg for rd in x.get("ir") or () if rd.get("mod")})
                if not mods:
                    st["held_failed"] += 1  # 양상을 하나도 읽지 못했다
                    continue
                if not set(mods) <= _NONDUTY_MODS:
                    st["has_duty_or_other"] += 1
                    continue
                st["candidates"] += 1
                label = artlabel(ta) + (f"제{tp}항" if tp else "")
                out.append({"grade": "M", "kind": "penaltyTargetNoDuty", "law": l["id"], "law_name": l["name"],
                            "art": r["art"], "para": r["para"], "item": r["item"], "target_art": ta, "target_para": tp,
                            "target_units": len(tg), "target_mods": mods, "quote": r.get("text", "")[:160],
                            "msg": f"벌칙 조문이 인용한 {label}의 IR에 의무·금지 양상이 없다 (양상: {', '.join(mods)})"})
    return out, dict(st)


def emit_penalty_targets(rows, out, wif):
    """후보마다 대상 단위 양상을 Core/Deontic 의 Mod 로 옮긴 목록에 의무·금지가 없음을 decide 로 닫는다.
    양상 → Mod 대응(의무·금지·허용·불허 밖은 none)은 커널 밖의 추출이다."""
    path = os.path.join(out, "lean", "KLawC", "PenaltyTargets.lean")
    if not rows:
        if os.path.exists(path):
            os.remove(path)
        return []
    lines = ["import KLawC.Core.Deontic\nset_option linter.all false\n",
             "/-! 벌칙이 인용한 조·항의 양상 목록. 생성됨: 손으로 고치지 말 것. 어느 조문인지는 penalty_targets.jsonl. -/",
             "namespace KLawC.PenaltyTargets\nopen KLawC.Deontic\n",
             "def noDuty (ms : List (Option Mod)) : Bool := ms.all (fun m => m != some .obl && m != some .proh)\n"]
    for i, r in enumerate(rows):
        ms = ", ".join(_LEAN_MOD.get(m, "none") for m in r["target_mods"])
        lines.append(f"/-- 「{lean_doc(r['law_name'])}」 {artlabel(r['art'])}: {lean_doc(r['msg'])} -/")
        lines.append(f"theorem target_{i} : noDuty ([{ms}] : List (Option Mod)) = true := by decide\n")
    lines.append("end KLawC.PenaltyTargets\n")
    wif(path, "\n".join(lines))
    return ["KLawC.PenaltyTargets"]


def stage_norm_checks(b):
    """[7 fine]·[7 check] 규범 IR 검사, 해소, 검사용 Lean, *.jsonl 과 coverage.json.
    stage_sem 이 같은 Build 에서 먼저 돌아야 한다 (#83 리뷰: 골라 돌릴 때 sem 을 빼면 분명한 오류로 멈춘다)."""
    if b.a.no_sem:
        return
    if b.rep is None:
        raise RuntimeError("norm_checks 단계는 sem 단계 뒤에만 돌 수 있다 (같은 Build 에서 sem 을 먼저 돌리세요)")
    if "norm_checks" in b.rust:
        return _norm_checks_rust(b)
    import ksemcheck as S, time, kfine
    t0 = time.time()
    conflicts, res_pairs, certs, qconf, dconf, fconf, st = S.run_checks(b.out, b.jobs)
    if b.doc:
        conflicts, res_pairs = S.drop_repeats(conflicts), S.drop_repeats(res_pairs)
    typing = b.typing
    # 과태료 상한과 벌칙 대상은 법령 본문·별표에서 이미 본다(법령 빌드). 판례에 적힌 금액은 옛 판의 것이다 (#258)
    fines = [] if b.doc else _fines(b, S, kfine)
    pens, pst = ([], Counter()) if b.doc else penalty_targets(os.path.join(b.out, "sem"), b.laws)
    print(f"[7 penalty] 벌칙이 인용한 같은 법 조·항 {pst.get('penalty_refs', 0)}개, 의무·금지 양상 없음 {len(pens)}"
          f" (형식화 실패로 보류 {pst.get('held_failed', 0)}, 다른 법령 등 범위 밖 {pst.get('out_of_scope', 0)}, 대상 없음 {pst.get('no_target', 0)})")
    print(f"[7 fine] 과태료 금액 {len(fines)}개 대조, 상한 초과 {sum(1 for f in fines if f['amount'] > f['cap'])}")
    cg = Counter((c["grade"], c["kind"], c["scope"]) for c in conflicts)
    print(f"[7 check] 규범 충돌 후보 {len(conflicts)} (상한 초과로 개수만 센 쌍 {st['capped_pairs']}), "
          f"기본 논리·배타 조건으로 해소 {len(res_pairs)}, 수치 불일치 {len(qconf)}, 정의 불일치 {len(dconf)}, "
          f"법률유보 후보 {len(typing)}, 기한 모순 {len(fconf)}  ({time.time()-t0:.0f}초)")
    for (g, k, sc), v in sorted(cg.items()):
        print(f"        {g} {k} {sc}: {v}")
    cgroups = S.group_conflicts(conflicts)
    print(f"        조문 쌍 그룹 {len(cgroups)}개" + (" (큰 순: " + ", ".join(
        S.pair_label(G) for G in sorted(cgroups, key=lambda G: -G["members"])[:3]) + ")" if cgroups else ""))
    print("        그룹 크기 분포: " + ", ".join(f"≥{k}: {v}" for k, v in sorted(st["group_size"].items())))
    if not b.a.no_lean:
        b.mods += emit_penalty_targets(pens, b.out, write_if_changed)
        ms, nc, nskip = S.emit_checks(conflicts, certs, qconf, typing, b.out, write_if_changed, res_pairs, fines, fconf)
        b.mods += ms
        print(f"        무모순 인증서 {nc}개 (원자가 많아 건너뜀 {nskip})")
    def dump(name, rows, strip=()):
        dump_jsonl(b.path(name), rows, strip)
    dump("conflicts.jsonl", conflicts, ("a_full", "b_full"))
    dump("conflict_groups.jsonl", cgroups)  # 반환 순서 그대로 쓴다: n번째 줄 = pair_group n. 여기서 정렬하지 않는다
    dump("resolved.jsonl", res_pairs, ("a_full", "b_full", "g_full", "s_full"))
    dump("quantity_conflicts.jsonl", qconf)
    dump("definition_conflicts.jsonl", dconf)
    dump("typing.jsonl", typing)
    dump("fines.jsonl", fines)
    dump("farkas_conflicts.jsonl", fconf)
    dump("penalty_targets.jsonl", pens)
    rep = b.rep
    rep.update({"conflicts": {f"{g}/{k}/{sc}": v for (g, k, sc), v in cg.items()}, "resolved": len(res_pairs),
                "quantity_conflicts": len(qconf), "definition_conflicts": len(dconf), "typing_candidates": len(typing), "penalty_targets": pst,
                "group_size": {str(k): v for k, v in st["group_size"].items()}, "capped_pairs": st["capped_pairs"],
                # conflicts.jsonl 의 pair_group 과 conflict_groups.jsonl 이 같은 판인지 실행 단위로 남긴다 (#55 리뷰)
                "conflict_group_schema": S.GROUP_SCHEMA})
    json.dump(rep, open(b.path("coverage.json"), "w", encoding="utf-8", newline="\n"), ensure_ascii=False, indent=1, default=list)

def _norm_checks_rust(b):
    """stage_norm_checks 를 klaw-norm(run_checks + group_conflicts)과 klaw-emit checks(emit_checks)로.
    충돌·해소 쌍 목록은 파이썬 메모리에 올리지 않는다: 건수와 집계는 check_stats.json, 큰 그룹 셋은 conflict_groups.jsonl
    에서 읽는다. 파이썬 emit_checks 는 받은 dict 에 lean·cover 를 넣고, 그 뒤에 *.jsonl 을 쓰므로 그 키가 파일에 남는다.
    그래서 klaw-emit 이 낸 고침(--mutations)을 같은 순서로 파일 줄에 넣는다. typing 은 문장층, fines 는 _fines(kfine 또는 klaw-num)가 만든다."""
    import ksemcheck as S, time, kfine
    t0 = time.time()
    d = _rust_dir(b)
    nd = os.path.join(d, "norm")
    cmd = [b.rust["norm_checks"]["klaw-norm"], "check", "--shards", b.path("shards"), "--out", nd, "--jobs", _rust_jobs(b)]
    if not b.a.no_lean:
        cmd.append("--full")
    _rust_run(cmd)
    with open(os.path.join(nd, "check_stats.json"), encoding="utf-8") as fh:
        st = json.load(fh)
    typing = b.typing
    fines = _fines(b, S, kfine)
    if b.rust_penalty:  # klaw-sem 이 sem 단계에서 낸 penalty_targets (sem 폴더는 그 뒤 바뀌지 않는다)
        with open(b.rust_penalty[0], encoding="utf-8") as fh:
            pens = [json.loads(x) for x in fh]
        with open(b.rust_penalty[1], encoding="utf-8") as fh:
            pst = json.load(fh)
    else:
        pens, pst = penalty_targets(os.path.join(b.out, "sem"), b.laws)
    print(f"[7 penalty] 벌칙이 인용한 같은 법 조·항 {pst.get('penalty_refs', 0)}개, 의무·금지 양상 없음 {len(pens)}"
          f" (형식화 실패로 보류 {pst.get('held_failed', 0)}, 다른 법령 등 범위 밖 {pst.get('out_of_scope', 0)}, 대상 없음 {pst.get('no_target', 0)})")
    print(f"[7 fine] 과태료 금액 {len(fines)}개 대조, 상한 초과 {sum(1 for f in fines if f['amount'] > f['cap'])}")
    dump_jsonl(b.path("penalty_targets.jsonl"), pens)  # 파이썬은 끝에 쓰지만 내용은 같다. klaw-emit penalty 가 이 파일을 읽는다
    cg = {tuple(k.split("/")): v for k, v in st["conflict_counts"].items()}
    print(f"[7 check] 규범 충돌 후보 {st['conflicts']} (상한 초과로 개수만 센 쌍 {st['capped_pairs']}), "
          f"기본 논리·배타 조건으로 해소 {st['resolved']}, 수치 불일치 {st['quantity_conflicts']}, 정의 불일치 {st['definition_conflicts']}, "
          f"법률유보 후보 {len(typing)}, 기한 모순 {st['farkas_conflicts']}  ({time.time()-t0:.0f}초)")
    for (g, k, sc), v in sorted(cg.items()):
        print(f"        {g} {k} {sc}: {v}")
    top = []  # sorted(cgroups, key=-members)[:3] 과 같다(안정 정렬: 같은 건수면 앞의 것)
    with open(os.path.join(nd, "conflict_groups.jsonl"), encoding="utf-8") as fh:
        for i, ln in enumerate(fh):
            G = json.loads(ln)
            top = sorted(top + [(-G["members"], i, G)], key=lambda t: t[:2])[:3]
    print(f"        조문 쌍 그룹 {st['conflict_groups']}개" + (" (큰 순: " + ", ".join(
        S.pair_label(G) for _, _, G in top) + ")" if st["conflict_groups"] else ""))
    gsz = {int(k): v for k, v in st["group_size"].items()}
    print("        그룹 크기 분포: " + ", ".join(f"≥{k}: {v}" for k, v in sorted(gsz.items())))
    muts = {}
    if not b.a.no_lean:
        b.mods += json.loads(_rust_run([b.rust["norm_checks"]["klaw-emit"], "penalty", "--rows", b.path("penalty_targets.jsonl"),
                                        "--out", b.out]))
        ed = os.path.join(d, "emit_checks_in")
        os.makedirs(ed, exist_ok=True)
        for name, src in (("conflicts", "conflicts.full.jsonl"), ("certs", "certs.jsonl"), ("qconf", "quantity_conflicts.jsonl"),
                          ("res_pairs", "resolved.full.jsonl"), ("farkas", "farkas_conflicts.jsonl")):
            os.symlink(os.path.join(nd, src), os.path.join(ed, name + ".jsonl"))
        _write_jsonl(os.path.join(ed, "typing.jsonl"), typing)
        _write_jsonl(os.path.join(ed, "fines.jsonl"), fines)
        mut = os.path.join(d, "mutations.jsonl")
        res = json.loads(_rust_run([b.rust["norm_checks"]["klaw-emit"], "checks", "--in", ed, "--out", b.out, "--mutations", mut,
                                    "--jobs", _rust_jobs(b)]))
        b.mods += res["mods"]
        print(f"        무모순 인증서 {res['certs_ok']}개 (원자가 많아 건너뜀 {res['certs_skipped']})")
        print("        [7 check] Rust(klaw-norm, klaw-emit checks)로 검사하고 검사 Lean 을 씀")
        with open(mut, encoding="utf-8") as fh:
            for ln in fh:
                name, i, kv = json.loads(ln)
                muts.setdefault(name, {}).setdefault(i, {}).update(kv)  # 차례로 update 한 것과 키 자리·값이 같다
    else:
        print("        [7 check] Rust(klaw-norm)로 검사")
    for name, rows in (("typing", typing), ("fines", fines)):
        for i, kv in muts.get(name, {}).items():
            rows[i].update(kv)
    for name, fn in (("conflicts", "conflicts.jsonl"), ("res_pairs", "resolved.jsonl"), ("qconf", "quantity_conflicts.jsonl"),
                     ("farkas", "farkas_conflicts.jsonl"), (None, "definition_conflicts.jsonl"), (None, "conflict_groups.jsonl")):
        m = muts.get(name)
        if not m:
            os.replace(os.path.join(nd, fn), b.path(fn))
            continue
        with open(os.path.join(nd, fn), encoding="utf-8") as fi, open(b.path(fn), "w", encoding="utf-8") as fo:
            for i, ln in enumerate(fi):
                kv = m.get(i)
                if kv:
                    r = json.loads(ln)
                    r.update(kv)
                    ln = json.dumps(r, ensure_ascii=False) + "\n"
                fo.write(ln)
    dump_jsonl(b.path("typing.jsonl"), typing)
    dump_jsonl(b.path("fines.jsonl"), fines)
    rep = b.rep
    rep.update({"conflicts": st["conflict_counts"], "resolved": st["resolved"],
                "quantity_conflicts": st["quantity_conflicts"], "definition_conflicts": st["definition_conflicts"],
                "typing_candidates": len(typing), "penalty_targets": pst, "group_size": st["group_size"], "capped_pairs": st["capped_pairs"],
                "conflict_group_schema": S.GROUP_SCHEMA})
    json.dump(rep, open(b.path("coverage.json"), "w", encoding="utf-8", newline="\n"), ensure_ascii=False, indent=1, default=list)
    if st.get("qual_order_ambiguous"):
        print(f"        [주의] 한정어 순서가 갈리는 해소 쌍 {st['qual_order_ambiguous']}개 (Rust klaw-norm 은 처음 나온 순서, 파이썬은 집합 순서: #202)")

def stage_shards(b):
    """[emit] 샤드: 생성 모듈을 SHARD_MODS 개씩 묶는다. 샤드마다 공리 감사를 따로 돌리므로 한 모듈이 환경 전체를
    불러오지 않고, lake 가 샤드를 병렬로 빌드한다. 감사 대상은 그 샤드가 (추이적으로) 불러온 KLawC 선언 전부다."""
    if b.a.no_lean:
        return
    mods = b.mods
    if "shards" in b.rust:
        mp = _write_jsonl(os.path.join(_rust_dir(b), "mods.json"), [mods])
        shards = json.loads(_rust_run([b.rust["shards"]["klaw-emit"], "shards", "--mods", mp, "--out", b.out]))
        print("[emit] Rust(klaw-emit shards)로 샤드를 씀")
        print(f"[emit] Lean 모듈 {len(mods)}개, 샤드 {len(shards)}개 → {os.path.join(b.out, 'lean')}  (lake build 로 커널 검사, 바뀐 모듈만 다시 빌드)")
        return
    core = [m for m in mods if m in ("KLawC.Core", "KLawC.Theories")]
    rest = [m for m in mods if m not in core]
    shards = []
    keep_shards = set()
    shards_dir = os.path.join(b.out, "lean", "KLawC", "Shards")
    for i in range(0, max(len(rest), 1), SHARD_MODS):
        name = f"S{i // SHARD_MODS:03d}"
        keep_shards.add(f"{name}.lean")
        body = ["import KLawC.AuditCmd"] + [f"import {m}" for m in core + rest[i: i + SHARD_MODS]] + ["", "#audit_axioms"]
        write_if_changed(os.path.join(shards_dir, f"{name}.lean"), "\n".join(body) + "\n")
        shards.append(f"KLawC.Shards.{name}")
    _prune_stale_lean(shards_dir, keep_shards)
    write_if_changed(os.path.join(b.out, "lean", "KLawC.lean"), "\n".join(f"import {m}" for m in core + shards) + "\n")
    print(f"[emit] Lean 모듈 {len(mods)}개, 샤드 {len(shards)}개 → {os.path.join(b.out, 'lean')}  (lake build 로 커널 검사, 바뀐 모듈만 다시 빌드)")

def stage_state(b):
    """다음 증분 실행이 견줄 state.json 을 쓴다. 모든 단계가 끝난 뒤에만 쓴다."""
    if getattr(b, "sem_errors", None):  # 실패한 법령이 있으면 다음 증분이 "변경 없음"으로 건너뛰지 않게 남기지 않는다(#299)
        return
    tmp_st = f"{b.state_path}.{os.getpid()}.tmp"  # 쓰다 죽어도 반쪽 state.json 이 남지 않게(#300)
    with open(tmp_st, "w", encoding="utf-8", newline="\n") as sf:
        json.dump(b.cur_state, sf, ensure_ascii=False)
    os.replace(tmp_st, b.state_path)

STAGES = [
    ("prepare", stage_prepare),
    ("fast_unchanged", stage_fast_unchanged),
    ("parse", stage_parse),
    ("resolve", stage_resolve),
    ("incremental", stage_incremental),
    ("check", stage_check),
    ("emit", stage_emit),
    ("tables", stage_tables),
    ("sem", stage_sem),
    ("norm_checks", stage_norm_checks),
    ("shards", stage_shards),
    ("state", stage_state),
]

def run_build(b, stages=STAGES):
    """단계를 차례로 돌린다. 단계마다 걸린 시간과 메모리(kmem.snapshot)를 b.timings 에 적고 OUT/build_stages.json 에 남긴다.
    파일은 단계가 끝날 때마다 다시 쓴다. OOM 으로 죽어도(SIGKILL 은 finally 를 거치지 않는다) 마지막으로 끝난 단계까지 남고,
    "running" 이 죽기 직전에 돌던 단계다 (#178, #180).
    True 를 돌려준 단계에서 멈추고 그 단계 이름을 돌려준다(끝까지 돌면 None)."""
    import time
    stopped = current = None
    mem = {}  # 단계 이름 → 그 단계가 끝난 뒤 kmem.snapshot()

    def save(running=None):
        if not os.path.isdir(b.out):
            return
        p = b.path("build_stages.json")
        rows = [{"name": n, "seconds": s, "mem": mem.get(n)} for n, s in b.timings]
        st = {"stages": rows, "stopped_at": stopped,
              "completed": stopped is not None or len(b.timings) == len(stages),
              "running": running, "cgroup_limit": kmem.cgroup_limit()}
        with open(p + ".tmp", "w", encoding="utf-8", newline="\n") as f:
            json.dump(st, f, ensure_ascii=False, indent=1)
        os.replace(p + ".tmp", p)

    try:
        for name, fn in stages:
            current = name
            save(running=name)
            t0 = time.time()
            with kmem.Sampler() as smp:
                stop = fn(b)
            b.timings.append((name, round(time.time() - t0, 3)))
            mem[name] = {**kmem.snapshot(), **smp.peak}
            current = None
            if stop:
                stopped = name
                break
    finally:
        if getattr(b, "rust_tmp", None):
            import shutil
            shutil.rmtree(b.rust_tmp, ignore_errors=True)
            b.rust_tmp = b.rust_laws = None
        save(running=current)  # 예외로 끝나면 그 단계 이름이 남는다
    return stopped

def main(argv=None):
    b = Build(make_parser().parse_args(argv))
    run_build(b)
    errs = getattr(b, "sem_errors", None)
    if errs:  # 법령 하나의 문장층 실패는 분모에서 빠져 커버리지가 그대로 보이므로, 끝까지 돌린 뒤 실패로 끝낸다(#299)
        print(f"[5 sem] 문장층에서 실패한 법령 {len(errs)}개 (coverage.json law_errors): "
              + ", ".join(f"{k} {v}" for k, v in sorted(errs.items())[:5]), file=sys.stderr)
        sys.exit(3)

if __name__ == "__main__":
    main()

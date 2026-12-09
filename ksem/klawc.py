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
import argparse, glob, json, os, re, sys, hashlib
import xml.etree.ElementTree as ET
from collections import defaultdict, Counter

CIRCLED = {c: i + 1 for i, c in enumerate("①②③④⑤⑥⑦⑧⑨⑩⑪⑫⑬⑭⑮⑯⑰⑱⑲⑳㉑㉒㉓㉔㉕㉖㉗㉘㉙㉚㉛㉜㉝㉞㉟㊱㊲㊳㊴㊵㊶㊷㊸㊹㊺㊻㊼㊽㊾㊿")}
GANADA = "가나다라마바사아자차카타파하"

def norm(s):
    return re.sub(r"\s+", "", s or "")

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

def item_no(ho):
    """호 번호. 원문 XML은 '제1호의2'를 <호번호>1.</호번호><호가지번호>2</호가지번호> 로 따로 준다."""
    m = re.match(r"(\d+)(?:의(\d+))?", txt(ho, "호번호"))
    if not m:
        return 0
    br = m.group(2) or txt(ho, "호가지번호")
    return artnum(m.group(1), br if br != "0" else "")

def artlabel(code):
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

def first(el, tags):
    for t in tags:
        x = el.find(".//" + t) if el is not None else None
        if x is not None and (x.text or "").strip():
            return x.text.strip()
    return ""

def para_from_text(no, text):
    parts = ITEM_SPLIT.split(text)
    head, items = parts[0], []
    for p in parts[1:]:
        m = re.match(r"\s*(\d+)(?:의(\d+))?\.", p)
        items.append({"no": artnum(m.group(1), m.group(2) or "") if m else 0, "text": p.strip(), "subs": []})
    return {"no": no, "text": head.strip(), "items": items, "deleted": bool(DELETED.search(re.sub(r"^[①-㊿]\s*", "", head)))}

def articles_from_text(full):
    """구조 태그가 없는 본문(행정규칙 등): 원문 텍스트에서 조·항·호를 다시 세운다."""
    arts = []
    for chunk in ART_SPLIT.split(full):
        body = chunk.strip()
        m = re.match(r"제\s*(\d+)\s*조(?:\s*의\s*(\d+))?\s*(?:\(([^)]*)\))?", body)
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

def skeleton(law):
    """문맥 전용 법령: 인용 대상 확인에 필요한 번호 구조만 남긴다."""
    law["context"] = True
    law["addendum"] = ""
    for a in law["articles"]:
        a["text"] = ""
        for p in a["paras"]:
            p["text"] = ""
            for it in p["items"]:
                it["text"] = ""
                it["subs"] = [{"no": s["no"], "text": ""} for s in it.get("subs", [])]
    return law

def parse_law_xml(path):
    raw = open(path, "rb").read()
    root = ET.fromstring(raw)
    info = None
    for t in INFO_TAGS:
        info = root.find(".//" + t)
        if info is not None:
            break
    if info is None:
        info = root
    law = {
        "file": os.path.basename(path),
        "sha256": hashlib.sha256(raw).hexdigest(),
        "id": first(info, ID_TAGS) or first(root, ID_TAGS) or os.path.splitext(os.path.basename(path))[0],
        "name": first(info, NAME_TAGS) or first(root, NAME_TAGS),
        "kind": first(info, KIND_TAGS) or first(root, KIND_TAGS),
        "effective": first(info, EFF_TAGS) or first(root, EFF_TAGS),
        "org": first(info, ("지자체기관명",)) or first(root, ("지자체기관명",)) or "",
        "articles": [],
    }
    jm = root.find("조문")
    units_ = list(root.iter("조문단위")) or (list(jm.iter("조")) if jm is not None else list(root.iter("조")))  # 부칙 안의 조는 본문이 아니다
    structured = [u for u in units_ if u.find("조문번호") is not None]
    if structured:
        for u in structured:
            if txt(u, "조문여부") not in ("조문", "", "Y"):
                continue  # 장·절 제목(전문). 자치법규는 Y/N
            no = txt(u, "조문번호")
            if re.fullmatch(r"\d{6}", no) and not txt(u, "조문가지번호"):
                code = artnum(str(int(no[:4])), str(int(no[4:])) if int(no[4:]) else "")  # 자치법규: 000102 = 제1조의2
            else:
                code = artnum(no, txt(u, "조문가지번호"))
            body = txt(u, "조문내용") or txt(u, "조내용")
            if not body.strip() and u.find("항") is None and u.find("호") is None:
                continue  # 내용 없는 빈 조 (자치법규 원문에 장 제목 자리로 들어간 것)
            if u.find("항") is None and u.find("호") is None and body:
                fa = articles_from_text(body)  # 자치법규: 항·호가 조내용 텍스트 안에만 있다
                if fa:
                    art = {"code": code, "title": txt(u, "조제목") or fa[0]["title"], "text": fa[0]["text"],
                           "deleted": fa[0]["deleted"], "paras": fa[0]["paras"]}
                    law["articles"].append(art)
                    continue
            art = {"code": code, "title": txt(u, "조문제목") or txt(u, "조제목"), "text": body,
                   "deleted": bool(DELETED.search(body)), "paras": []}
            for h in u.findall("항"):
                hn = txt(h, "항번호")
                para = {"no": CIRCLED.get(hn[:1], len(art["paras"]) + 1) if hn else len(art["paras"]) + 1,
                        "text": txt(h, "항내용"), "items": []}
                para["deleted"] = bool(DELETED.search(re.sub(r"^[①-㊿]\s*", "", para["text"])))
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
        law["structure"] = "xml"
    else:
        texts = [(x.text or "") for x in root.iter() if x.tag in ("조문내용", "조내용", "본문") and x.text]
        law["articles"] = articles_from_text("\n".join(texts))
        law["structure"] = "text"
    # 부칙: 가장 최근 것만 (옛 부칙은 옛 조문 번호를 가리킨다)
    adds = []
    for u in root.iter("부칙단위"):
        d = re.sub(r"\D", "", txt(u, "부칙공포일자"))
        body = "\n".join((x.text or "") for x in u.iter("부칙내용") if x.text)
        if body:
            adds.append((d, body))
    law["addendum"] = max(adds)[1] if adds else ""
    law["addendum_date"] = max(adds)[0] if adds else ""
    return law

# ---------------------------------------------------------------- 2. resolve
CITE = re.compile(
    r"(?:「(?P<law>[^」]{1,80})」\s*(?:\([^)]{0,40}\)\s*)?(?:중\s*)?|(?P<rel>같은\s?법\s?시행(?:령|규칙)|같은\s?법|(?<![가-힣])이\s?(?:법|영|규칙|조례)|같은\s?영|같은\s?규칙|(?<![가-힣])(?:법|영|규칙|조례))\s*(?:중\s*)?)?"
    r"제(?P<a>\d+)조(?:의(?P<ab>\d+))?(?:\([^()]{1,40}\))?(?:\s*제(?P<p>\d+)항)?(?:\s*제(?P<i>\d+)호(?:의(?P<ib>\d+))?)?(?:\s*(?P<m>[가나다라마바사아자차카타파하])목)?")
DELEG = re.compile(r"(대통령령|총리령|[가-힣]+부령|부령|조례|규칙)(?:으로|로)\s*정(?:한다|하는|할|하여|하되)")
JUNYONG = re.compile(r"준용")
# 준용의 목적어일 때만 준용 간선이다: "제X조를 준용한다". "제X조에 따라 준용되는", 괄호 속 인용은 아니다
JUNYONG_OBJ = re.compile(r"^(?:\s|제\d+조(?:의\d+)?|제\d+항|제\d+호(?:의\d+)?|제\d+목|부터|까지|및|또는|와|과|ㆍ|·|,|각\s*호|의|규정|전단|후단|본문|단서|중|\([^()]*\)|「[^」]*」|같은\s*법|이\s*법)*(?:을|를)?\s*(?:각각\s*)?준용한다")
def in_paren(text, pos):
    return text.count("(", 0, pos) > text.count(")", 0, pos)
LAWNAME_RX = re.compile(r"「([^」]{1,80})」")
BARE_LAW = re.compile(r"((?:[가-힣ㆍ·]+\s?){1,8}?)\s*$")
QUOTED = re.compile(r'"[^"\n]{1,200}?"|“[^“”]{1,200}?”|‘[^‘’]{1,200}?’')

AMEND_NOTE = re.compile(r"\[[^\]]{0,80}(?:종전|본조신설|이동|전문개정|제목개정)[^\]]{0,80}\]|<[^>]{0,60}(?:개정|신설|이동)[^>]{0,60}>")

def mask_quotes(text):
    """인용부호 안 문구("제88조 내지 제93조"는 …로 본다)는 인용이 아니라 바꿔 읽을 문자열이다.
    개정 표지([종전 제18조는 제20조로 이동], <개정 2020.1.1>)도 인용이 아니다."""
    text = AMEND_NOTE.sub(lambda m: " " * len(m.group(0)), text)
    return QUOTED.sub(lambda m: m.group(0)[0] + " " * (len(m.group(0)) - 2) + m.group(0)[-1], text)

def alt_laws(text, pos, named, own):
    """「」 없이 쓴 조문 인용의 다른 읽기: 같은 문장 앞쪽에 이름이 나온 다른 법령들 (가까운 것부터).
    기본 읽기(자기 법)가 없는 조문을 가리킬 때만 쓴다 — 해석되는 읽기를 고르는 모호성 해소."""
    out = []
    for p0, nm in reversed(named):
        if p0 < pos and nm != own and nm not in out:
            out.append(nm)
    for mm in re.finditer(r"([가-힣ㆍ·]{2,}(?:법|법률|령|규칙))\s*제\d+조", text[:pos]):
        nm = mm.group(1)
        if nm != own and nm not in out:
            out.append(nm)
    return out[:4]

def bare_law_before(byname, text, pos, alias=None):
    """「」 없이 쓴 법령명: '민사소송법 제122조'. 앞쪽 단어들의 가장 긴 접미사가 알려진 법령명이면 그 법."""
    words = [w.strip("ㆍ·") for w in re.findall(r"[가-힣ㆍ·]+", text[max(0, pos - 60): pos])]
    if words and words[-1] == "중":
        words = words[:-1]
    for k in range(min(8, len(words)), 0, -1):
        cand = "".join(words[-k:])
        if cand in byname and re.search(r"(?:법|법률|령|규칙|규정|조례)$", cand):
            return cand
        if alias and cand in alias:
            return alias[cand]
    return None
HEADING = re.compile(r"^\s*제\d+조(?:의\d+)?(?:\([^)]*\))?")

def units(law):
    """(조코드, 항번호, 호번호, 텍스트) — 인용을 찾을 단위."""
    for a in law["articles"]:
        yield a["code"], 0, 0, HEADING.sub("", a["text"], count=1)
        for p in a["paras"]:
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

REL_TOK = re.compile(r"제\d+(?:항|호)(?:의\d+)?|[가나다라마바사아자차카타파하]목|\s*\([^)]{0,80}\)|\(|전단|후단|본문|단서|각\s?호\s?외의\s?부분|각\s?(?:호|목|항)|의\s?규정")
ALIAS_DEF = re.compile(r"「([^」]{1,80})」\s*(?:\([^)]{0,30}\)\s*)?\(\s*이하\s*[\"“]([^\"”]{1,20})[\"”]\s*(?:이)?라\s?한다")
ADDENDA_BEFORE = re.compile(r"부칙\s*(?:\([^)]{0,40}\)\s*)?$")
LIST_GAP = re.compile(r"^\s*(?:(?:및|또는|·|ㆍ|,|부터|까지|에서|내지|와|과|이나|나|그리고)\s*){0,3}$")
REL_PI = re.compile(r"(?P<same>(?:같은|이|동)\s?(?:조|항)\s*)?(?:제(?P<p>\d+)항(?:\s*제(?P<i>\d+)호(?:의(?P<ib>\d+))?)?|(?<![\d항])제(?P<i2>\d+)호(?:의(?P<ib2>\d+))?)(?!\s*(?:의\s*\d+\s*)?(?:서식|증|표))")
# '별지 제3호서식', '법률 제12345호', '고시 제2020-1호' 같은 문서 번호는 조문 인용이 아니다
NOT_REL_BEFORE = re.compile(r"(?:같은\s?표|비고|전조|전항|전호|별표\s*\d+(?:의\d+)?|부칙|별지|별표|서식|법률|령|규칙|고시|훈령|예규|조례|공고|지침|규정|결정|사건|등록|허가|면허|번호)\s*$")

def resolve(laws):
    byname = {norm(l["name"]): l for l in laws}
    refs, deleg, junyong = [], [], []
    def mkref(l, code, pno, ino, text, m0, m1, target, art, para, item):
        if item // 1000 > 300 or para > 100 or art // 1000 > 2000:
            return {}  # 품목번호·공포번호 같은 큰 수는 조문 번호가 아니다
        ref = {"src": l["id"], "src_name": l["name"], "src_art": code, "src_para": pno, "src_item": ino,
               "dst_name": target, "dst_art": art, "dst_para": para, "dst_item": item,
               "quote": text[max(0, m0 - 30): m1 + 30]}
        if target == norm(l["name"]):
            ref["dst"] = l["id"]  # 자기 법령: 이름이 같은 다른 지자체 법규와 섞이지 않게 ID로
        else:
            dl = byname.get(target)
            ref["dst"] = dl["id"] if dl else None
        refs.append(ref)
        return ref
    for l in laws:
        par = parent_names(l["name"])
        own = norm(l["name"])
        alias = {}
        for _c, _p, _i, _t in units(l):
            for am in ALIAS_DEF.finditer(_t):
                alias[norm(am.group(2))] = norm(am.group(1))
        own_items = {(a["code"], p["no"]): bool(p["items"]) for a in l["articles"] for p in a["paras"]}
        last_explicit = None  # 조 안에서 이어진다: "같은 법" 은 가장 최근에 이름이 나온 법
        last_code = None
        for code, pno, ino, text0 in units(l):
            if code != last_code:
                last_explicit, last_code = None, code
            text = mask_quotes(text0)
            if re.search(r"다음과\s*같이\s*개정한다|일부개정|전부개정", text):
                text = " " * len(text)  # 다른 법규를 고치는 개정문: 그 안의 조문 번호는 고쳐지는 법규의 것
            spans = []
            prev_end, prev_target = None, None
            named = [(mm.start(), norm(mm.group(1))) for mm in LAWNAME_RX.finditer(text)]
            for m in CITE.finditer(text):
                defaulted = False
                lawname, rel = m.group("law"), m.group("rel")
                before = [nm for p0, nm in named if p0 < m.start()]
                if before:
                    last_explicit = before[-1]  # 「법령명」만 나오고 조 없이 끝나도 '같은 법'의 선행사가 된다
                if ADDENDA_BEFORE.search(text[max(0, m.start() - 50): m.start()]) or re.search(r"일부개정법률\s*$|개정법률\s*$", text[max(0, m.start() - 20): m.start()]):
                    spans.append((m.start(), m.end(), None, 0, 0)); prev_end = None
                    continue  # 다른 개정법률 부칙의 조문: 이 코퍼스의 조문이 아니다
                bare = None if (lawname or rel) else bare_law_before(byname, text, m.start(), alias)
                if lawname:
                    target = norm(lawname); last_explicit = target
                elif bare:
                    target = bare; last_explicit = target
                elif rel:
                    r = norm(rel)
                    if r in ("이법", "이영", "이규칙", "이조례"):
                        target = own
                    elif r.startswith("같은법시행"):
                        if last_explicit is None:
                            spans.append((m.start(), m.end(), None, 0, 0)); prev_end = None
                            continue
                        target = last_explicit + r[len("같은법"):]
                    elif r.startswith("같은"):
                        if last_explicit is None:
                            spans.append((m.start(), m.end(), None, 0, 0)); prev_end = None
                            continue  # 선행사를 못 찾은 '같은 법': 보류 (자기 법으로 추측하지 않는다)
                        target = last_explicit
                    else:  # 법, 영, 규칙
                        target = par.get(r)
                        if target is not None and (target not in byname or (r == "법" and not re.search(r"(?:법|법률)$", target))):
                            target = None  # 직제 시행규칙의 '법'처럼 모법 이름을 이름만으로 알 수 없으면 보류
                        if target is None:
                            prev_end, prev_target = m.end(), None  # 이어지는 목록도 같은 (모르는) 법을 가리킨다
                            spans.append((m.start(), m.end(), None, 0, 0))
                            continue  # 모법이 없는 문맥의 "법 제N조": 판단 보류
                        last_explicit = target
                elif re.search(r"(?:^|[^가-힣])(?!이법$)[가-힣ㆍ·]{2,}(?:법|법률|령|규칙|규정)\s*$", text[max(0, m.start() - 30): m.start()]):
                    spans.append((m.start(), m.end(), None, 0, 0)); prev_end, prev_target = m.end(), None
                    continue  # 코퍼스에 없는 법령명(폐지법 등) 바로 뒤: 외부 인용으로 보류
                elif prev_end is not None and LIST_GAP.match(REL_TOK.sub("", text[prev_end: m.start()])):
                    target = prev_target  # "「민법」 제2조 및 제3조": 목록은 앞 인용의 법을 잇는다
                    if target is None:
                        spans.append((m.start(), m.end(), None, 0, 0)); prev_end = m.end()
                        continue
                else:
                    target = own
                    defaulted = True
                ref = mkref(l, code, pno, ino, text, m.start(), m.end(), target, artnum(m.group("a"), m.group("ab") or ""),
                            int(m.group("p")) if m.group("p") else 0,
                            artnum(m.group("i"), m.group("ib") or "") if m.group("i") else 0)
                if not ref:
                    spans.append((m.start(), m.end(), None, 0, 0)); prev_end = None
                    continue
                if defaulted:
                    ref["alts"] = alt_laws(text, m.start(), named, own)
                spans.append((m.start(), m.end(), target, ref["dst_art"], ref["dst_para"]))
                prev_end, prev_target = m.end(), target
                if ref["dst"] and not in_paren(text, m.start()) and JUNYONG_OBJ.match(text[m.end():m.end() + 300]):
                    junyong.append(ref)
            # 상대 인용: 같은 조의 "제2항", 같은 항의 "제3호" (조 번호 없이)
            masked = list(text)
            for a0, a1, *_ in spans:
                for k in range(a0, a1):
                    masked[k] = " "
            masked = "".join(masked)
            anchors = list(spans)  # (시작, 끝, 법, 조, 항): 앞선 인용. 목록·범위는 바로 앞 인용의 법·조·항을 잇는다
            for m in REL_PI.finditer(masked):
                if NOT_REL_BEFORE.search(masked[max(0, m.start() - 8): m.start()]):
                    continue
                prev = None
                for an in anchors:
                    if an[1] <= m.start() and (prev is None or an[1] > prev[1]):
                        prev = an
                chained = prev is not None and LIST_GAP.match(masked[prev[1]: m.start()])
                tgt, art = own, code
                same = (m.group("same") or "").replace(" ", "")
                if same.startswith("이"):
                    chained = False  # "이 조 제6항": 언제나 지금 조
                if same and same[0] in "같동" and prev is not None:
                    tgt, art = prev[2], prev[3]  # "같은 조/항": 바로 앞에 인용한 조(·항)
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
                        para = pno  # "이 항 제3호"
                    elif chained or (same and prev is not None):
                        para = prev[4]
                    elif same:
                        para = pno
                    else:
                        para = pno if own_items.get((code, pno)) else 0  # 호가 없는 항 안의 맨 "제N호"는 가리키는 곳이 불분명 → 보류
                    if not para:
                        anchors.append((m.start(), m.end(), tgt, art, 0))
                        continue  # 항 없는 조의 호: 커널의 (항, 호) 주소로 표현 안 됨 → 보류
                if tgt is None:
                    anchors.append((m.start(), m.end(), None, 0, para)); continue
                r = mkref(l, code, pno, ino, text, m.start(), m.end(), tgt, art, para, item)
                if r:
                    r["relative"] = True
                anchors.append((m.start(), m.end(), tgt, art, para))
            for m in DELEG.finditer(text0):
                deleg.append({"law": l["id"], "law_name": l["name"], "art": code, "para": pno, "to": m.group(1),
                              "quote": text[max(0, m.start() - 40): m.end() + 10]})
    return refs, deleg, junyong

# ---------------------------------------------------------------- 3. check
def ref_resolves(idx, dst, r):
    arts = idx.get(dst, {}).get(r["dst_art"])
    if not arts or all(a["deleted"] for a in arts):
        return False
    if r["dst_para"]:
        ps = [p for a in arts for p in a["paras"] if p["no"] == r["dst_para"]]
        if not ps or all(p.get("deleted") for p in ps):
            return False
        if r["dst_item"] and not any(i["no"] == r["dst_item"] for p in ps for i in p["items"]):
            return False
    return True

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

def check(laws, refs, deleg, junyong):
    idx = index(laws)
    byid = {l["id"]: l for l in laws}
    faults, ok = [], []
    # 중복 조문번호
    for l in laws:
        if l.get("context"):
            continue
        for code, arr in idx[l["id"]].items():
            if len(arr) > 1 and code:
                faults.append({"grade": "A", "kind": "duplicateArticle", "law": l["id"], "law_name": l["name"],
                               "art": code, "msg": f"{artlabel(code)}가 {len(arr)}번 나온다"})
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
        if r["dst_para"]:
            ps = [p for a in arts for p in a["paras"] if p["no"] == r["dst_para"]]
            if not ps:
                r["status"] = "fault"; faults.append({"grade": "A", "kind": "danglingPara", **base,
                    "msg": f"{artlabel(r['dst_art'])}에는 제{r['dst_para']}항이 없다 (항 {max(len(a['paras']) for a in arts)}개)"}); continue
            if all(p.get("deleted") for p in ps):
                r["status"] = "fault"; faults.append({"grade": "A", "kind": "deletedPara", **base,
                    "msg": f"{artlabel(r['dst_art'])} 제{r['dst_para']}항은 삭제되었다"}); continue
            if r["dst_item"] and not any(i["no"] == r["dst_item"] for p in ps for i in p["items"]):
                r["status"] = "fault"; faults.append({"grade": "A", "kind": "danglingItem", **base,
                    "msg": f"{artlabel(r['dst_art'])} 제{r['dst_para']}항에는 {itemlabel(r['dst_item'])}가 없다"}); continue
        r["status"] = "ok"; ok.append(r)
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
        dates = defaultdict(set)
        for sent in re.split(r"(?<=다)\.\s*|시행하고,|시행하며,", add):
            dm = ADD_EFF.search(sent)  # 시행일 문장만: "…의 개정규정은 2027년 1월 1일부터 시행" (적용례·특례의 날짜는 아니다)
            for m in ADD_AMEND.finditer(sent):
                for am in re.finditer(r"제(\d+)조(?:의(\d+))?(?:제(\d+)항)?", m.group(1)):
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
    g = defaultdict(set)
    paras_of = defaultdict(set)
    for r in junyong:
        a = (r["src"], r["src_art"], r["src_para"])
        b = (r["dst"], r["dst_art"], r["dst_para"])
        g[a].add(b)
        paras_of[(r["src"], r["src_art"])].add(r["src_para"])
    for (lid, art), ps in paras_of.items():
        for p_ in ps:
            if p_:
                g[(lid, art, 0)].add((lid, art, p_))
    def plabel(x):
        return f"{artlabel(x[1])}" + (f"제{x[2]}항" if x[2] else "")
    for scc in tarjan(g):
        real = [x for x in scc if x[2] or len(scc) == 1]
        if len(scc) > 1 or (scc[0] in g.get(scc[0], ())):
            faults.append({"grade": "M", "kind": "junyongCycle", "law": scc[0][0], "art": scc[0][1],
                           "law_name": byid.get(scc[0][0], {}).get("name", ""),
                           "msg": "준용 순환: " + " → ".join(f"{byid.get(x[0],{}).get('name','?')} {plabel(x)}" for x in scc)})
    return faults, ok

# ---------------------------------------------------------------- 헌재결정례 대조
DETC_RULING = [("위헌", re.compile(r"헌법에\s*위반된다")), ("헌법불합치", re.compile(r"헌법에\s*합치되지\s*아니한다"))]
DETC_DEADLINE = re.compile(r"(\d{4})\.\s*(\d{1,2})\.\s*(\d{1,2})\.\s*(?:을|를)?\s*(?:시한으로|까지)")

def detc_check(dirs, laws, snapshot):
    """헌재결정례 XML 을 읽어 (법령, 조) 별 위헌·헌법불합치를 뽑고, 그 조가 현행 원문에 아직 살아 있는지 본다.
    원문이 결정 뒤 개정됐을 수 있어 확정이 아니라 M 신호다. 불합치는 개선입법 시한이 지났는지도 본다."""
    byname = {norm(l["name"]): l for l in laws}
    idx = index(laws)
    out, seen = [], 0
    for d in dirs:
        for f in sorted(glob.glob(os.path.join(d, "**", "*.xml"), recursive=True)):
            try:
                root = ET.fromstring(open(f, "rb").read())
            except Exception:
                continue
            seen += 1
            fields = defaultdict(str)
            for el in root.iter():
                if el.text and el.text.strip():
                    fields[el.tag] += el.text.strip() + "\n"
            ruling_text = fields.get("주문") or fields.get("결정요지") or fields.get("판시사항") or ""
            if not ruling_text:
                m = re.search(r"주\s*문(.{0,600})", fields.get("전문", ""), re.S)
                ruling_text = m.group(1) if m else ""
            kind = next((k for k, rx in DETC_RULING if rx.search(ruling_text)), None)
            if not kind:
                continue
            target = fields.get("심판대상조문", "") or ruling_text
            case = (fields.get("사건번호", "") or os.path.basename(f)).strip()
            dl = DETC_DEADLINE.search(ruling_text)
            deadline = f"{dl.group(1)}{int(dl.group(2)):02d}{int(dl.group(3)):02d}" if dl else ""
            last_law = None
            for m in CITE.finditer(target):
                if m.group("law"):
                    last_law = norm(m.group("law"))
                if not last_law or last_law not in byname:
                    continue
                l = byname[last_law]
                code = artnum(m.group("a"), m.group("ab") or "")
                arts = idx[l["id"]].get(code)
                if not arts or all(a["deleted"] for a in arts):
                    continue
                if kind == "위헌":
                    msg = f"헌재 {case} 위헌결정 대상 {artlabel(code)}가 현행 원문에 아직 있다 (결정 뒤 개정 여부 확인 필요)"
                elif deadline and deadline < snapshot:
                    msg = f"헌재 {case} 헌법불합치, 개선입법 시한 {deadline} 경과, {artlabel(code)}가 현행 원문에 있다"
                else:
                    continue
                out.append({"grade": "M", "kind": "unconstitutionalInForce", "law": l["id"], "law_name": l["name"],
                            "art": code, "case": case, "ruling": kind, "deadline": deadline, "msg": msg})
    return out, seen

def tarjan(g):
    sys.setrecursionlimit(100000)
    index, low, st, on, out, c = {}, {}, [], set(), [], [0]
    def sc(v):
        index[v] = low[v] = c[0]; c[0] += 1; st.append(v); on.add(v)
        for w in g.get(v, ()):
            if w not in index:
                sc(w); low[v] = min(low[v], low[w])
            elif w in on:
                low[v] = min(low[v], index[w])
        if low[v] == index[v]:
            comp = []
            while True:
                w = st.pop(); on.discard(w); comp.append(w)
                if w == v: break
            out.append(comp)
    for v in list(g):
        if v not in index:
            sc(v)
    return out

# ---------------------------------------------------------------- 4. emit Lean
KERNEL = r'''/-!
# 구조 커널 (손으로 씀). 조문 번호는 자연수: 제3조의2 = 3002.
조문은 번호로 정렬된 균형 이진 탐색 트리에 담는다. 인용 확인은 O(log A).
명세(Ref.spec)는 전체 목록 검사이고, 빠른 검사(Ref.ok)가 명세를 함의한다는 것을 Ref.ok_sound 로 증명한다.
-/
namespace KLawC
structure Art where
  code : Nat
  live : Bool
  paras : List Nat
  items : List (Nat × Nat)
  deriving Repr, DecidableEq

/-- 조문 번호로 정렬된 이진 탐색 트리. 찾기는 O(log A). -/
inductive ATree where
  | leaf
  | node (l : ATree) (a : Art) (r : ATree)
  deriving Repr

def ATree.find? : ATree → Nat → Option Art
  | .leaf, _ => none
  | .node l a r, c => if c < a.code then l.find? c else if a.code < c then r.find? c else some a

def ATree.toList : ATree → List Art
  | .leaf => []
  | .node l a r => l.toList ++ a :: r.toList

structure Law where
  id : Nat
  tree : ATree
  /-- 트리에 못 넣은 같은 번호의 나머지 사본 -/
  dups : List Art := []

def Law.arts (l : Law) : List Art := l.tree.toList ++ l.dups
def Law.has (l : Law) (a : Nat) : Bool := l.arts.any (·.code == a)
def Law.live (l : Law) (a : Nat) : Bool := l.arts.any (fun x => x.code == a && x.live)
def Law.hasPara (l : Law) (a p : Nat) : Bool := l.arts.any (fun x => x.code == a && x.paras.contains p)
def Law.hasItem (l : Law) (a p i : Nat) : Bool := l.arts.any (fun x => x.code == a && x.items.contains (p, i))
def Law.count (l : Law) (a : Nat) : Nat := (l.arts.filter (·.code == a)).length

structure Ref where
  src : Law
  srcArt : Nat
  dst : Law
  art : Nat
  para : Nat := 0
  item : Nat := 0

/-- 명세: 목록 전체를 본다 (느림). -/
def Ref.spec (r : Ref) : Bool :=
  r.src.has r.srcArt && r.dst.live r.art &&
  (r.para == 0 || r.dst.hasPara r.art r.para) &&
  (r.item == 0 || r.para == 0 || r.dst.hasItem r.art r.para r.item)

def artOk (x : Art) (r : Ref) : Bool :=
  x.live && (r.para == 0 || x.paras.contains r.para) && (r.item == 0 || r.para == 0 || x.items.contains (r.para, r.item))

/-- 빠른 길: 트리에서 찾은 사본 하나로 확인. 실패하면 명세로 (커널은 앞이 true 면 뒤를 계산하지 않는다). -/
def Ref.ok (r : Ref) : Bool :=
  (match r.src.tree.find? r.srcArt, r.dst.tree.find? r.art with
   | some s, some x => s.code == r.srcArt && x.code == r.art && artOk x r
   | _, _ => false) || r.spec

theorem ATree.find_mem : ∀ (t : ATree) (c : Nat) (x : Art), t.find? c = some x → x ∈ t.toList := by
  intro t; induction t with
  | leaf => intro c x h; simp [ATree.find?] at h
  | node l a r ihl ihr =>
    intro c x h
    simp only [ATree.find?] at h
    split at h
    · simp [ATree.toList, ihl c x h]
    · split at h
      · simp [ATree.toList, ihr c x h]
      · simp at h; subst h; simp [ATree.toList]

theorem ATree.find_code : ∀ (t : ATree) (c : Nat) (x : Art), t.find? c = some x → x.code = c := by
  intro t; induction t with
  | leaf => intro c x h; simp [ATree.find?] at h
  | node l a r ihl ihr =>
    intro c x h
    simp only [ATree.find?] at h
    split at h
    · exact ihl c x h
    · split at h
      · exact ihr c x h
      · simp at h; subst h; omega

/-- 빠른 길은 명세를 함의한다 (건전성): 트리 탐색으로 확인한 인용은 전체 목록 명세로도 참이다. -/
theorem Ref.ok_sound (r : Ref) (h : r.ok = true) : r.spec = true := by
  unfold Ref.ok at h
  rcases Bool.or_eq_true_iff.mp h with h | h
  · split at h
    · rename_i s x hs hx
      have ms := ATree.find_mem _ _ _ hs
      have mx := ATree.find_mem _ _ _ hx
      have cs := ATree.find_code _ _ _ hs
      have cx := ATree.find_code _ _ _ hx
      simp only [artOk, Bool.and_eq_true] at h
      obtain ⟨⟨_, _⟩, ⟨hl, hp⟩, hi⟩ := h
      have hasS : r.src.has r.srcArt = true := by
        simp only [Law.has, Law.arts, List.any_eq_true, List.mem_append]
        exact ⟨s, Or.inl ms, by simp [cs]⟩
      have liveX : r.dst.live r.art = true := by
        simp only [Law.live, Law.arts, List.any_eq_true, List.mem_append]
        exact ⟨x, Or.inl mx, by simp [cx, hl]⟩
      have paraX : (r.para == 0 || r.dst.hasPara r.art r.para) = true := by
        cases e : (r.para == 0)
        · rw [e] at hp
          simp only [Bool.false_or] at hp ⊢
          simp only [Law.hasPara, Law.arts, List.any_eq_true, List.mem_append]
          exact ⟨x, Or.inl mx, by simp only [cx, beq_self_eq_true, Bool.true_and]; exact hp⟩
        · rfl
      have itemX : (r.item == 0 || r.para == 0 || r.dst.hasItem r.art r.para r.item) = true := by
        cases e : (r.item == 0 || r.para == 0)
        · rw [e] at hi
          simp only [Bool.false_or] at hi ⊢
          simp only [Law.hasItem, Law.arts, List.any_eq_true, List.mem_append]
          exact ⟨x, Or.inl mx, by simp only [cx, beq_self_eq_true, Bool.true_and]; exact hi⟩
        · simp
      simp [Ref.spec, hasS, liveX, paraX, itemX]
    · simp at h
  · exact h

def mkRefs (src dst : Law) (xs : List (Nat × Nat × Nat × Nat)) : List Ref :=
  xs.map fun (s, a, p, i) => Ref.mk src s dst a p i

end KLawC
'''

def lean_ident(law_id):
    return "L" + re.sub(r"[^0-9A-Za-z_]", "_", str(law_id))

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
    with open(path + ".tmp", "w", encoding="utf-8") as f:
        f.write(text)
    os.replace(path + ".tmp", path)
    return True

def emit(laws, refs, faults, out):
    lean = os.path.join(out, "lean")
    os.makedirs(os.path.join(lean, "KLawC", "Laws"), exist_ok=True)
    os.makedirs(os.path.join(lean, "KLawC", "Refs"), exist_ok=True)
    open(os.path.join(lean, "lakefile.toml"), "w").write('name = "klawc"\ndefaultTargets = ["KLawC"]\n\n[[lean_lib]]\nname = "KLawC"\n')
    open(os.path.join(lean, "lean-toolchain"), "w").write("leanprover/lean4:v4.35.0\n")
    write_if_changed(os.path.join(lean, "KLawC", "Kernel.lean"), KERNEL)
    numeric = {l["id"]: int(l["id"]) if l["id"].isdigit() else int(hashlib.md5(l["id"].encode()).hexdigest()[:8], 16) for l in laws}
    mods = ["KLawC.Kernel"]
    def art_lit(a):
        ps = [p["no"] for p in a["paras"] if p["no"]]
        its = [(p["no"], i["no"]) for p in a["paras"] for i in p["items"] if p["no"]]
        return f"(Art.mk {a['code']} {'false' if a['deleted'] else 'true'} {ps} [{', '.join(f'({x}, {y})' for x, y in its)}])"
    def tree_lit(xs):
        if not xs:
            return "ATree.leaf"
        m = len(xs) // 2
        return f"(ATree.node {tree_lit(xs[:m])} {art_lit(xs[m])} {tree_lit(xs[m + 1:])})"
    needed = {l["id"] for l in laws if not l.get("context")} | {r["dst"] for r in refs if r.get("status") == "ok"} \
        | {f["dst"] for f in faults if f.get("dst")}
    for l in laws:
        if l["id"] not in needed:
            continue
        I = lean_ident(l["id"])
        by_code = defaultdict(list)
        for a in l["articles"]:
            by_code[a["code"]].append(a)
        primary, dups = [], []
        for code in sorted(by_code):
            # 트리에는 번호마다 하나 (살아 있고 항이 많은 사본). 나머지는 dups: 명세는 둘 다 본다.
            cs = sorted(by_code[code], key=lambda a: (a["deleted"], -len(a["paras"])))
            primary.append(cs[0]); dups += cs[1:]
        lines = ["import KLawC.Kernel\nset_option maxRecDepth 100000\n",
                 f"/-! 「{lean_doc(l['name'])}」 ({lean_doc(l['kind'])}, 시행 {l['effective']}, 원문 sha256 {l['sha256'][:16]}) -/",
                 "namespace KLawC.Laws\nopen KLawC\n",
                 f"def {I} : Law := Law.mk {numeric[l['id']]}\n  {tree_lit(primary)}\n  [{', '.join(art_lit(a) for a in dups)}]\n",
                 "end KLawC.Laws\n"]
        write_if_changed(os.path.join(lean, "KLawC", "Laws", f"{I}.lean"), "\n".join(lines))
        mods.append(f"KLawC.Laws.{I}")
    by_src = defaultdict(list)
    for r in refs:
        if r.get("status") == "ok":
            by_src[r["src"]].append(r)
    fault_by_src = defaultdict(list)
    for f in faults:
        if f["grade"] == "A":
            fault_by_src[f["law"]].append(f)
    for l in laws:
        rs, fs = by_src.get(l["id"], []), fault_by_src.get(l["id"], [])
        if not rs and not fs:
            continue
        I = lean_ident(l["id"])
        deps = sorted({r["dst"] for r in rs} | {f["dst"] for f in fs if f.get("dst")} | {l["id"]})
        lines = ["import KLawC.Kernel"] + [f"import KLawC.Laws.{lean_ident(d)}" for d in deps] + ["set_option maxRecDepth 100000"]
        lines += [f"\n/-! 「{lean_doc(l['name'])}」의 인용과 구조 결함. 생성됨: 손으로 고치지 말 것. -/", "namespace KLawC.Refs\nopen KLawC KLawC.Laws\n"]
        if rs:
            by_dst = defaultdict(list)
            for r in rs:
                by_dst[r["dst"]].append(r)
            for d, group in sorted(by_dst.items()):
                D = lean_ident(d)
                tup = ", ".join(f"({r['src_art']}, {r['dst_art']}, {r['dst_para']}, {r['dst_item']})" for r in group)
                lines.append(f"/-- 「{lean_doc(l['name'])}」이 「{lean_doc(group[0]['dst_name'])}」를 가리키는 인용 {len(group)}개가 모두 "
                             f"존재하고 시행 중인 조문(항·호)을 가리킨다. (Ref.ok_sound 로 전체 목록 명세가 따라 나온다) -/")
                lines.append(f"theorem {I}_refs_ok_{D} : (mkRefs {I} {D} [{tup}]).all Ref.ok = true := by decide +kernel\n")
        for k, f in enumerate(fs):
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
            elif f["kind"] == "danglingItem":
                prop = f"{D}.hasPara {f['dst_art']} {f['dst_para']} = true ∧ {D}.hasItem {f['dst_art']} {f['dst_para']} {f['dst_item']} = false"
            elif f["kind"] == "duplicateArticle":
                prop = f"{I}.count {f['art']} ≥ 2"
            if prop is None:
                lines.append("/- " + doc + "\n")  # deletedPara 등: 커널에 아직 술어가 없음 → 주석과 JSON 진단만 (doc 주석은 선언 앞에만 올 수 있다)
                continue
            lines.append("/-- " + doc)
            lines.append(f"theorem {I}_fault_{k} : {prop} := by decide +kernel\n")
        lines.append("end KLawC.Refs\n")
        write_if_changed(os.path.join(lean, "KLawC", "Refs", f"{I}.lean"), "\n".join(lines))
        mods.append(f"KLawC.Refs.{I}")
    return mods

# ---------------------------------------------------------------- main
def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("cmd", choices=["all"])
    ap.add_argument("--raw", required=True, help="body/*.xml 이 있는 디렉터리들 (쉼표로 여러 개)")
    ap.add_argument("--out", required=True)
    ap.add_argument("--no-lean", action="store_true")
    ap.add_argument("--no-sem", action="store_true", help="문장층(5~7단계) 생략")
    ap.add_argument("--jobs", type=int, default=0)
    ap.add_argument("--context", default="", help="문맥 전용 법령 디렉터리 (인용 대상으로만 쓰고 검사하지 않음)")
    ap.add_argument("--part", default="", help="N/K: 법령 가족 해시로 K 조각 중 N 번째만 검사 (자치법규처럼 큰 코퍼스용)")
    ap.add_argument("--detc", default="", help="헌재결정례 XML 디렉터리들 (쉼표)")
    ap.add_argument("--date", default="", help="스냅샷 날짜 YYYYMMDD (헌법불합치 시한 비교용, 기본: 오늘)")
    a = ap.parse_args()
    files = []
    for d in a.raw.split(","):
        files += sorted(glob.glob(os.path.join(d, "**", "*.xml"), recursive=True))
    laws, bad, seen_ids = [], [], {}
    part = tuple(int(x) for x in a.part.split("/")) if a.part else None
    ctx_files = []
    for d in a.context.split(","):
        if d:
            ctx_files += sorted(glob.glob(os.path.join(d, "**", "*.xml"), recursive=True))
    for f in files + ctx_files:
        try:
            l = parse_law_xml(f)
            if l and l["id"]:
                fam = re.sub(r"(?:시행규칙|시행령)$", "", norm(l["name"]))
                if f in ctx_files or (part and int(hashlib.md5(fam.encode()).hexdigest()[:8], 16) % part[1] != part[0]):
                    skeleton(l)  # 문맥 전용: 조·항·호 뼈대만 남기고 본문은 버린다 (메모리)
            if l and l["id"] and l["id"] in seen_ids:
                bad.append(f"{f}: 법령ID {l['id']} 중복 (먼저 읽은 {seen_ids[l['id']]} 를 쓴다)")
            elif l and l["id"]:
                seen_ids[l["id"]] = f
                laws.append(l)
            else:
                bad.append(f)
        except Exception as e:
            bad.append(f"{f}: {e}")
    nctx = sum(1 for l in laws if l.get("context"))
    print(f"[1 parse] {len(laws) - nctx}개 법령 + 문맥 전용 {nctx}개, 해석 실패 {len(bad)}")
    refs, deleg, junyong = resolve(laws)
    print(f"[2 resolve] 인용 {len(refs)}개 (코퍼스 밖 {sum(1 for r in refs if r['dst'] is None)}), 위임 문구 {len(deleg)}, 준용 {len(junyong)}")
    faults, ok = check(laws, refs, deleg, junyong)
    if a.detc:
        import datetime
        snap = a.date or datetime.date.today().strftime("%Y%m%d")
        dfs, nd = detc_check([d for d in a.detc.split(",") if d], laws, snap)
        faults += dfs
        print(f"[3b detc] 헌재결정례 {nd}건 대조, 위헌·불합치 조문 현존 신호 {len(dfs)}")
    cnt = defaultdict(int)
    for f in faults:
        cnt[(f["grade"], f["kind"])] += 1
    print(f"[3 check] 유효 인용 {len(ok)}, 진단 {len(faults)}: " + ", ".join(f"{g}/{k} {n}" for (g, k), n in sorted(cnt.items())))
    os.makedirs(a.out, exist_ok=True)
    with open(os.path.join(a.out, "faults.jsonl"), "w", encoding="utf-8") as fo:
        for f in faults:
            fo.write(json.dumps(f, ensure_ascii=False) + "\n")
    json.dump({"laws": len(laws), "parse_failed": bad[:200], "parse_failed_count": len(bad), "refs": len(refs),
               "refs_ok": len(ok), "faults": {f"{g}/{k}": n for (g, k), n in cnt.items()}},
              open(os.path.join(a.out, "summary.json"), "w", encoding="utf-8"), ensure_ascii=False, indent=1)
    mods = emit(laws, refs, faults, a.out) if not a.no_lean else []
    if not a.no_lean:
        print(f"[4 emit] 구조 Lean 모듈 {len(mods)}개")
    if not a.no_sem:
        import ksemcheck as S, time
        t0 = time.time()
        total, errs, cached, typing = S.run_sem([l for l in laws if not l.get("context")], a.out, a.jobs or None)
        rep = S.coverage(total, errs)
        print(f"[5 sem] 문장·항목 {rep['units']}개 중 {rep['parsed']}개를 IR 로 ({rep['coverage']*100:.2f}%), "
              f"모호 {rep['ambiguous']}개, 캐시 재사용 법령 {cached}, 법령 오류 {len(errs)}  ({time.time()-t0:.0f}초)")
        for u, c in rep["by_unit"].items():
            print(f"        {u:8s} {c['ok']:>9} / {c['ok']+c['fail']:<9} {c['rate']*100:6.2f}%")
        print("        실패 사유: " + ", ".join(f"{k} {v}" for k, v in rep["fail_reason"].items()))
        t0 = time.time()
        conflicts, res_pairs, certs, qconf, dconf, st = S.run_checks(a.out)
        cg = Counter((c["grade"], c["kind"], c["scope"]) for c in conflicts)
        print(f"[7 check] 규범 충돌 후보 {len(conflicts)} (상한 초과로 개수만 센 쌍 {st['capped_pairs']}), "
              f"기본 논리·배타 조건으로 해소 {len(res_pairs)}, 수치 불일치 {len(qconf)}, 정의 불일치 {len(dconf)}, "
              f"법률유보 후보 {len(typing)}  ({time.time()-t0:.0f}초)")
        for (g, k, sc), v in sorted(cg.items()):
            print(f"        {g} {k} {sc}: {v}")
        print("        그룹 크기 분포: " + ", ".join(f"≥{k}: {v}" for k, v in sorted(st["group_size"].items())))
        if not a.no_lean:
            ms, nc, nskip = S.emit_checks(conflicts, certs, qconf, typing, a.out, write_if_changed, res_pairs)
            mods += ms
            print(f"        무모순 인증서 {nc}개 (원자가 많아 건너뜀 {nskip})")
        def dump(name, rows, strip=()):
            with open(os.path.join(a.out, name), "w", encoding="utf-8") as fo:
                for r in rows:
                    fo.write(json.dumps({k: v for k, v in r.items() if k not in strip}, ensure_ascii=False) + "\n")
        dump("conflicts.jsonl", conflicts, ("a_full", "b_full"))
        dump("resolved.jsonl", res_pairs, ("a_full", "b_full"))
        dump("quantity_conflicts.jsonl", qconf)
        dump("definition_conflicts.jsonl", dconf)
        dump("typing.jsonl", typing)
        rep.update({"conflicts": {f"{g}/{k}/{sc}": v for (g, k, sc), v in cg.items()}, "resolved": len(res_pairs),
                    "quantity_conflicts": len(qconf), "definition_conflicts": len(dconf), "typing_candidates": len(typing),
                    "group_size": {str(k): v for k, v in st["group_size"].items()}, "capped_pairs": st["capped_pairs"]})
        json.dump(rep, open(os.path.join(a.out, "coverage.json"), "w", encoding="utf-8"), ensure_ascii=False, indent=1, default=list)
    if not a.no_lean:
        write_if_changed(os.path.join(a.out, "lean", "KLawC.lean"), "\n".join(f"import {m}" for m in mods) + "\n")
        print(f"[emit] Lean 모듈 {len(mods)}개 → {os.path.join(a.out, 'lean')}  (lake build 로 커널 검사, 바뀐 모듈만 다시 빌드)")

if __name__ == "__main__":
    main()

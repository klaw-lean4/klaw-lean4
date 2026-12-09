"""1단계 — 구조 수집기 (컴파일러의 '소스 로더').

API 원문 XML(법령 본문)을 조·항·호·목 단위의 정규화된 소스 단위로 펼친다.
문법 분석은 하지 않는다. 구조(트리)는 XML이 이미 주므로 여기서는 평탄화와 정리만 한다.

출력 단위(Unit):
  id        "법령ID:조번호[-가지]:항:호:목"  (예: 001234:2-2:1:3:가)
  law       법령 메타 (법령ID, 일련번호, 이름, 약칭, 법종, 시행일자)
  level     조 | 항 | 호 | 목
  text      정리된 본문 (머리 번호·개정 표지 제거)
  raw       원문 그대로
  article   조문 메타 (번호, 가지번호, 제목, 시행일자)
  deleted   삭제된 조문 여부
"""
import re
try:
    from lxml import etree as ET
except ImportError:
    import xml.etree.ElementTree as ET

CIRCLED = "①②③④⑤⑥⑦⑧⑨⑩⑪⑫⑬⑭⑮⑯⑰⑱⑲⑳㉑㉒㉓㉔㉕㉖㉗㉘㉙㉚㉛㉜㉝㉞㉟㊱㊲㊳㊴㊵㊶㊷㊸㊹㊺㊻㊼㊽㊾㊿"
_CIRCLED_MAP = {c: i + 1 for i, c in enumerate(CIRCLED)}

# <개정 2011.6.1>, [본조신설 2016.6.8], [전문개정 ...], [종전 제5조는 ...] 등 편집 표지
ANNOT = re.compile(r"<(?:개정|신설|삭제|본조신설|전문개정|타법개정|제목개정)[^<>]*>|\[[^\[\]]*(?:개정|신설|삭제|이동|종전|시행일|유효기간)[^\[\]]*\]")
WS = re.compile(r"\s+")
_HEAD_JO_RX = re.compile(r"^제\s?\d+\s?조(?:의\d+)*\s?(?:\([^)]*(?:\([^)]*\)[^)]*)*\))?\s*")
_HEAD_HANG_RX = re.compile(r"^[" + CIRCLED + r"]\s*")
_HEAD_HO_RX = re.compile(r"^\d+(?:의\d+)*\.\s*")
_HEAD_MOK_RX = re.compile(r"^[가-힣](?:의\d+)*\)?\.?\s*")
_LEAD_DIGITS_RX = re.compile(r"\d+")
_DEL_RX = re.compile(r"^삭제\b")


def clean(text):
    if not text:
        return ""
    t = ANNOT.sub("", text)
    return " ".join(t.split())


def clean_trunc(text, limit=4000):
    if not text:
        return ""
    if len(text) > limit * 4:
        cut = text.find(" ", limit * 3)
        if cut < 0:
            cut = text.find("\n", limit * 3)
        if cut > 0 and text.rfind("<", 0, cut) <= text.rfind(">", 0, cut) and text.rfind("[", 0, cut) <= text.rfind("]", 0, cut):
            c_pre = clean(text[:cut])
            if len(c_pre) >= limit:
                return c_pre[:limit]
    return clean(text)[:limit]


def strip_head(level, t):
    """항·호·목·조의 머리 번호를 떼어 낸다."""
    if level == "조":
        return _HEAD_JO_RX.sub("", t)
    if level == "항":
        return _HEAD_HANG_RX.sub("", t)
    if level == "호":
        return _HEAD_HO_RX.sub("", t)
    if level == "목":
        return _HEAD_MOK_RX.sub("", t)
    return t


def circled_to_int(s):
    s = (s or "").strip()
    if s:
        v = _CIRCLED_MAP.get(s[0])
        if v is not None:
            return v
    m = _LEAD_DIGITS_RX.match(s)
    return int(m.group()) if m else None


def num_label(s):
    """'3.' -> '3', '3의2.' -> '3-2', '가.' -> '가'"""
    s = (s or "").strip().rstrip(".").rstrip(")")
    return s.replace("의", "-")


def law_meta(root, serial):
    b = root.find("기본정보")
    g = lambda k: (b.findtext(k) or "").strip() if b is not None else ""
    return {
        "법령ID": g("법령ID"), "일련번호": serial, "이름": g("법령명_한글"), "약칭": g("법령명약칭"),
        "법종": g("법종구분"), "시행일자": g("시행일자"), "공포일자": g("공포일자"), "소관부처": g("소관부처"),
    }


def annex_index(root):
    """별표·서식 목록과 부칙 공포번호 목록 (링커가 존재 여부를 검사할 때 씀)."""
    ann = []
    b = root.find("별표")
    if b is not None:
        for u in b:
            no = (u.findtext("별표번호") or "").strip().lstrip("0") or "0"
            br = (u.findtext("별표가지번호") or "").strip().lstrip("0")
            kind = (u.findtext("별표구분") or "").strip()
            ann.append({"kind": kind, "no": no + (f"-{br}" if br else ""), "title": (u.findtext("별표제목") or "").strip()})
    adds = []
    b = root.find("부칙")
    if b is not None:
        for u in b:
            adds.append({"공포번호": (u.findtext("부칙공포번호") or "").strip().lstrip("0"),
                         "공포일자": (u.findtext("부칙공포일자") or "").strip(),
                         "text": clean_trunc(u.findtext("부칙내용") or "", 4000)})
    return ann, adds


def units_of(path, serial):
    with open(path, "rb") as fh:
        root = ET.fromstring(fh.read())
    law = law_meta(root, serial)
    law["별표"], law["부칙"] = annex_index(root)
    lid = law["법령ID"] or serial
    out = []
    jo_root = root.find("조문")
    if jo_root is None:
        return law, out
    for j in jo_root.findall("조문단위"):
        if (j.findtext("조문여부") or "").strip() != "조문":
            continue  # 장·절 제목(전문)
        no = (j.findtext("조문번호") or "").strip()
        br = (j.findtext("조문가지번호") or "").strip()
        jkey = no + (f"-{br}" if br and br != "0" else "")
        art = {"번호": no, "가지": br or None, "제목": (j.findtext("조문제목") or "").strip(),
               "시행일자": (j.findtext("조문시행일자") or "").strip()}
        raw = j.findtext("조문내용") or ""
        body = strip_head("조", clean(raw))
        deleted = bool(_DEL_RX.match(body))
        base = f"{lid}:{jkey}"
        out.append({"id": base, "law": lid, "level": "조", "text": body, "raw": raw,
                    "article": art, "deleted": deleted})
        hangs = j.findall("항")
        for hi, h in enumerate(hangs, 1):
            hn_txt = h.findtext("항번호")
            hn = circled_to_int(hn_txt) if hn_txt else None
            hid = f"{base}:{hn}" if hn else base  # 번호 없는 항 = 조 본문에 바로 달린 호
            if hn:
                hraw = h.findtext("항내용") or ""
                htxt = strip_head("항", clean(hraw))
                out.append({"id": hid, "law": lid, "level": "항", "text": htxt, "raw": hraw,
                            "article": art, "deleted": bool(_DEL_RX.match(htxt))})
            for ho in h.findall("호"):
                hon = num_label(ho.findtext("호번호"))
                hbr = (ho.findtext("호가지번호") or "").strip()
                if hbr and hbr != "0" and "-" not in hon:
                    hon = f"{hon}-{hbr}"  # '1.' + 호가지번호 2 = 제1호의2 (원문 XML은 가지 번호를 따로 준다)
                hoid = f"{hid}:{hon}" if hn else f"{base}:0:{hon}"
                horaw = ho.findtext("호내용") or ""
                hotxt = strip_head("호", clean(horaw))
                out.append({"id": hoid, "law": lid, "level": "호", "text": hotxt, "raw": horaw,
                            "article": art, "deleted": bool(_DEL_RX.match(hotxt))})
                for m in ho.findall("목"):
                    mn = num_label(m.findtext("목번호"))
                    mbr = (m.findtext("목가지번호") or "").strip()
                    if mbr and mbr != "0" and "-" not in mn:
                        mn = f"{mn}-{mbr}"
                    mraw = m.findtext("목내용") or ""
                    # 목내용 안에 여러 줄(세목)이 들어가는 경우가 있어 줄 단위 정리
                    mtxt = strip_head("목", clean(mraw))
                    out.append({"id": f"{hoid}:{mn}", "law": lid, "level": "목", "text": mtxt, "raw": mraw,
                                "article": art, "deleted": bool(_DEL_RX.match(mtxt))})
    # id 유일성 보장: 한 항에 호 목록이 둘 이상이거나 번호가 반복되면 '~2', '~3' 접미사
    seen = {}
    for u in out:
        k = u["id"]
        if k in seen:
            seen[k] += 1
            u["id"] = f"{k}~{seen[k]}"
            u["dup_of"] = k
        else:
            seen[k] = 1
    return law, out

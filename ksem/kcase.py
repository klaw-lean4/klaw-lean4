"""판례·법령해석례·행정심판례의 인용 대조층 (#188).

이 문서들은 규범이 아니라 법령을 적용하거나 해석한 문서다. 문장 문법으로 규범 IR 을 만들지 않고,
문서가 인용한 (법령, 조) 를 법령 코퍼스에 잇고, 원문만으로 정해지는 사실 하나만 신호로 낸다.

  caseCiteMissing (M): 문서 날짜가 현행 원문의 시행일 이후인데, 인용한 조가 현행 원문에 없거나 삭제돼 있다.
  문서 날짜에 시행 중이던 판이 곧 현행 판이므로 개정 이력 없이도 사실로 적을 수 있다. 문서 날짜가 현행 판보다
  앞이면 그때의 판을 모르므로 신호를 내지 않고 'version_unknown' 으로 센다. 문서의 결론(인용·기각 등)은 다루지 않는다.

입력 칸
  판례(PrecService, 판례정보일련번호): 참조조문. 법령명은 「」 없이 쓰인다 ("[1] 형법 제314조 제1항 / [2] …").
  법령해석례(ExpcService): 안건명·질의요지. 법령명은 「」 로 쓰인다.
  행정심판례(PrecService, 행정심판례일련번호): 재결요지·이유 본문의 「법령」 제N조.
"""
import glob
import os
import re
import xml.etree.ElementTree as ET
from collections import Counter, defaultdict

import klawc

KINDS = ("prec", "expc", "decc")
# 문서 유형별: (날짜 칸, 인용을 읽을 칸, 법령명이 「」 없이 쓰이는가)
SPEC = {
    "prec": ("선고일자", ("참조조문",), True),
    "expc": ("해석일자", ("안건명", "질의요지"), False),
    "decc": ("의결일자", ("재결요지", "이유"), False),
}
_TAG_RX = re.compile(r"<[^>]+>")
_DOT_RX = re.compile(r"[ㆍ·・‧]")
# 「」 없는 법령명: 조 번호 바로 앞(끝 고정)의 한글 낱말들(공백 포함)로 법·령·규칙 따위로 끝난다.
# 낱말은 '제1항' 같은 단위 번호로 시작하지 않는다. '구'(옛 판)와 '(… 개정되기 전의 것)' 은 따로 본다.
_TOKEN = r"(?!제\s*\d)[가-힣ㆍ·][가-힣ㆍ·0-9]*"
# 이름 끝은 낱말 안이든('…에관한법률') 띄어 쓴 낱말이든('…에 관한 법률') 법·법률·령·규칙·규정·조례
_NAME_END = r"(?:(?<=법률)|(?<=법)|(?<=령)|(?<=규칙)|(?<=규정)|(?<=조례))"
_BARE_TAIL_RX = re.compile(
    r"(?P<old>(?<![가-힣])구\s+)?(?P<law>" + _TOKEN + r"(?:\s+" + _TOKEN + r"){0,9}" + _NAME_END + r")"
    r"\s*(?P<paren>\([^()]{0,80}\)\s*)?$")
# 판례·심판례가 줄여 쓰는 이름 → 코퍼스 이름 (줄임말 일반은 다루지 않는다: 원문 이름 그대로만)
ALIAS = {"헌법": "대한민국헌법"}
_ART_RX = re.compile(r"제\s*(?P<a>\d+)\s*조(?:\s*의\s*(?P<ab>\d+))?")
_OLD_PAREN_RX = re.compile(r"(?:개정|폐지|제정)되기\s*전|전의\s*것")
# 낱말 앞에 붙는 꾸밈말. '[1] 형법' 의 번호, '및 같은 법' 의 접속어는 법령명이 아니다.
_LEAD_RX = re.compile(r"^(?:(?:및|또는|그리고|같은|동|이|구)\s+)+")


def name_key(name):
    """법령명 비교 키: 공백을 지우고 가운뎃점 글자를 하나로 (#179)."""
    return _DOT_RX.sub("·", klawc.norm(name or ""))


def _fields(path):
    root = ET.fromstring(open(path, "rb").read())
    out = defaultdict(str)
    for el in root.iter():
        if isinstance(el.tag, str) and el.text and el.text.strip():
            out[el.tag] += el.text.strip() + "\n"
    return root.tag, out


def kind_of(root_tag, fields):
    if root_tag == "ExpcService":
        return "expc"
    if "행정심판례일련번호" in fields:
        return "decc"
    if root_tag == "PrecService":
        return "prec"
    return None


def _clean(text):
    return _TAG_RX.sub(" ", text or "").replace("&lt;", "<").replace("&gt;", ">")


# 조 사이에 와도 법령명이 바뀌지 않는 말: 항·호·목 번호, 단서·본문·전단·후단, 접속어, 서식 표시
_KEEP_RX = re.compile(r"제\s*\d+\s*(?:항|호|목)(?:\s*의\s*\d+)?|[가-하]목|\[[^\]]*\]|및|또는|단서|본문|전단|후단|각\s*호|각\s*목|각|등|[^가-힣]")


def _depth_mask(seg):
    """괄호 안의 글자를 표시한다: 괄호 안의 '제N조'(예: '(… 부칙 제2조로 폐지)', '(현행 … 참조)')는 인용이 아니다."""
    out, d = [], 0
    for ch in seg:
        if ch == "(":
            d += 1
        out.append(d > 0)
        if ch == ")" and d:
            d -= 1
    return out


def extract_bare(text):
    """「」 없는 인용 목록 (판례 참조조문). 반환: [(법령명, 옛 판인가, 조 코드, 원문 조각, 앞 이름을 이어 읽었나)].
    '/'·'[n]' 로 나뉜 묶음 안에서는 앞 법령명을 이어 쓴다 ("형법 제31조 제1항, 제314조 제1항").
    '같은 법 시행령' 은 앞 법령명에 ' 시행령' 을 붙인다. 괄호 안의 조는 인용으로 보지 않는다.
    조 사이에 읽지 못한 낱말(새 법령명일 수 있음)이 있으면 앞 이름을 잇지 않는다. '부칙 제N조' 는 본칙 조가 아니라 뺀다."""
    out = []
    for seg in re.split(r"\s*/\s*|\[\d+\]", _clean(text)):
        law, old, pos = None, False, 0
        inpar = _depth_mask(seg)
        for m in _ART_RX.finditer(seg):
            if inpar[m.start()]:
                continue
            raw = seg[pos:m.start()]
            # 괄호 밖 마지막 쉼표 뒤만: 이름은 쉼표를 넘지 않는다
            cut = max((i for i, ch in enumerate(raw) if ch in ",;" and not inpar[pos + i]), default=-1)
            head = raw[cut + 1:]
            pos = m.end()
            if re.search(r"부칙\s*$", head):
                continue
            b = _BARE_TAIL_RX.search(head)
            carried = False
            if b:
                name = _LEAD_RX.sub("", b.group("law")).strip()
                rel = re.match(r"(?:같은|동)\s*법\s*(.*)$", b.group("law"))
                if rel and law:
                    name = (law.split(" 시행")[0] + (" " + rel.group(1).strip() if rel.group(1).strip() else "")).strip()
                if name and not re.fullmatch(r"(?:같은|동)\s*법.*", name):
                    law = name
                    old = bool(b.group("old")) or bool(b.group("paren") and _OLD_PAREN_RX.search(b.group("paren")))
                else:
                    law = None
            else:
                rest = _KEEP_RX.sub("", re.sub(r"\([^()]*\)", "", head))
                if rest:
                    law = None  # 읽지 못한 이름: 앞 이름으로 잇지 않는다
                carried = True
            if law:
                out.append((law, old, klawc.artnum(m.group("a"), m.group("ab") or ""), seg[max(0, m.start() - 40):m.end()], carried))
    return out


def extract_quoted(text):
    """「」 로 쓴 인용 목록 (해석례·심판례). '같은 법'·'동법' 은 바로 앞 「」 법령으로 잇는다.
    '이 법'·'법' 처럼 문서 밖에서는 가리키는 법령을 알 수 없는 것은 뺀다."""
    out, last = [], None
    t = _clean(text)
    for m in klawc.CITE.finditer(t):
        rel = False
        if m.group("law"):
            last = m.group("law").strip()
            law = last
        elif m.group("rel") and re.match(r"(?:같은|동)\s?법$", m.group("rel").strip()) and last:
            law, rel = last, True
        else:
            continue
        prev = t[max(0, m.start() - 60):m.start()]
        old = bool(re.search(r"(?<![가-힣])구\s*$", prev)) or bool(_OLD_PAREN_RX.search(t[m.start():m.start() + 120].split("제", 1)[0]))
        out.append((law, old, klawc.artnum(m.group("a"), m.group("ab") or ""), t[max(0, m.start() - 20):m.end()], rel))
    return out


def doc_date(s):
    """문서 날짜 YYYYMMDD. 단기(檀紀) 연도(예: 4288 = 1955)는 서기로 바꾼다. 날짜가 아니면 ''."""
    d = klawc.ymd(s)
    if d and int(d[:4]) > 3000:
        d = f"{int(d[:4]) - 2333:04d}{d[4:]}"
    return d


def case_check(dirs, laws):
    """dirs 의 판례·해석례·심판례 XML 을 읽어 인용을 잇는다. 반환: (rows, faults, stats)."""
    byname, dup = {}, set()
    for l in laws:
        k = name_key(l["name"])
        if k in byname and byname[k]["id"] != l["id"]:
            dup.add(k)  # 이름이 같은 법령이 둘 이상이면 잇지 않는다 (resolve 의 dup_names 와 같은 뜻)
        byname[k] = l
    idx = klawc.index(laws)
    rows, faults = [], []
    st = {k: Counter() for k in KINDS}
    for d in dirs:
        for f in sorted(glob.glob(os.path.join(d, "**", "*.xml"), recursive=True)):
            try:
                tag, fields = _fields(f)
            except Exception:
                continue
            kind = kind_of(tag, fields)
            if kind not in SPEC:
                continue
            date_tag, cite_tags, bare = SPEC[kind]
            s = st[kind]
            s["docs"] += 1
            doc_id = (fields.get("판례정보일련번호") or fields.get("법령해석례일련번호")
                      or fields.get("행정심판례일련번호") or os.path.basename(f)).strip()
            case_no = (fields.get("사건번호") or fields.get("안건번호") or "").strip()
            date = doc_date(fields.get(date_tag, ""))
            text = "\n".join(fields.get(t, "") for t in cite_tags)
            cites = extract_bare(text) if bare else extract_quoted(text)
            if cites:
                s["docs_with_cites"] += 1
            seen = set()
            for law_name, old, code, quote, rel in cites:
                key = (name_key(law_name), code, old)
                if key in seen:
                    continue
                seen.add(key)
                s["cites"] += 1
                k = name_key(ALIAS.get(law_name.strip(), law_name))
                row = {"kind": kind, "doc": doc_id, "case": case_no, "date": date, "law_name": law_name,
                       "art": code, "old": old, "quote": quote.strip(), **({"carried": True} if rel else {})}
                l = byname.get(k) if k not in dup else None
                if l is None:
                    row["link"] = "ambiguous" if k in dup else "unlinked"
                    s[row["link"]] += 1
                    rows.append(row)
                    continue
                row["law"] = l["id"]
                arts = idx[l["id"]].get(code, [])
                live = [a for a in arts if not a["deleted"]]
                row["link"] = "live" if live else ("deleted" if arts else "absent")
                s["linked"] += 1
                s["linked_" + row["link"]] += 1
                eff = klawc.ymd(l.get("effective", ""))
                if row["link"] != "live":
                    if rel and not bare:
                        s["missing_via_same_law"] += 1     # '같은 법' 이 가리키는 법령은 본문만으로 확정할 수 없다
                    elif old:
                        s["missing_old_version"] += 1      # '구 …법' 이나 '개정되기 전의 것': 옛 판을 인용했다
                    elif not date or not eff or date < eff:
                        s["missing_version_unknown"] += 1  # 문서 날짜에 시행 중이던 판을 현행 원문으로 알 수 없다
                    else:
                        what = "삭제돼 있다" if arts else "없다"
                        faults.append({
                            "grade": "M", "kind": "caseCiteMissing", "law": l["id"], "law_name": l["name"], "art": code,
                            "source": kind, "doc": doc_id, "case": case_no, "doc_date": date, "law_effective": eff,
                            "quote": row["quote"],
                            "msg": (f"{ {'prec': '판례', 'expc': '법령해석례', 'decc': '행정심판례'}[kind]} {case_no or doc_id}"
                                    f"({date})가 인용한 「{l['name']}」 {klawc.artlabel(code)}가, 그 날짜에 이미 시행 중이던 현행 원문"
                                    f"(시행 {eff})에 {what}" + (" (법령명은 앞 인용에서 이어 읽음)" if rel else "")),
                            "carried": rel,
                        })
                        s["signal"] += 1
                rows.append(row)
    return rows, faults, {k: dict(v) for k, v in st.items() if v}

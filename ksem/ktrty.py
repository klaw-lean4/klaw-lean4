"""조약 원문 대조층 (#188 단계 2).

조약(TrtyService)은 헌법 제6조 제1항에 따라 국내법과 같은 효력을 갖지만, 법령 코퍼스에는 없다. 그래서 법령이 인용한
「…협약」 제N조는 링커가 잇지 못하고 코퍼스 밖 인용으로 남는다. 이 층은 조약 원문의 [본문]을 조 단위로 나누고,
법령(·자치법규)의 코퍼스 밖 인용 가운데 조약 이름과 정확히 같은 것을 그 조약의 조에 잇는다.

  treatyCiteMissing (M): 법령이 인용한 조약의 조가 조약 원문 본문에 없다. 본문의 조가 제1조부터 끊김 없이 이어지고
  (부속서·의정서처럼 번호가 다시 시작하는 곳은 앞에서 자른다) 그 범위가 셋 이상일 때만 낸다. 본문이 첨부파일에만 있는
  조약, 조 구조가 없는 조약은 '조약 원문으로 확인 못함'으로 센다.

이름은 공백과 가운뎃점만 맞춰 정확히 같아야 잇는다. 줄임말·옛 이름(예: '세계문화유산및자연유산의보호에관한협약'과
'세계문화 및 자연유산의 보호에 관한 협약')은 고르지 않고 이음 실패로 센다(AGENTS.md 3).
"""
import glob
import os
import re
import xml.etree.ElementTree as ET
from collections import Counter

import klawc

_DOT_RX = re.compile(r"[\sㆍ·・‧]")
_BODY_RX = re.compile(r"\[본문\](.*?)(?:\[/본문\]|$)", re.S)
# 조 머리 후보: 줄 첫머리의 '제N조(의M)'. 머리인지는 _is_head 가 가른다.
_HEAD_RX = re.compile(r"^[ \t]*제\s*(\d+)\s*조(?:\s*의\s*(\d+))?(?P<rest>[^\n]*)$", re.M)


def _is_head(rest):
    """줄 첫머리 '제N조' 가 조 머리인가. 머리 뒤에는 제목이나 본문이 같은 줄에 올 수 있다('제1조 체약당사자는 …한다').
    본문 속 인용은 번호에 조사가 바로 붙거나('제2조의 규정은', '제3조에 따라') 이어 쓰는 말이 온다('제2조 내지 제5조')."""
    if re.match(r"[가-힣]", rest):
        return False
    return not re.match(r"\s*(?:내지|및|또는|부터|까지|[,ㆍ·~∼-]|제\s*\d)", rest)

_TREATY_RX = re.compile(r"(?:협약|협정|조약|의정서|규약|헌장|약정|합의서)(?:$|[^가-힣])")


def tkey(name):
    return _DOT_RX.sub("", name or "")


def _text(root, tag):
    return "".join(t for e in root.iter(tag) for t in [e.text or ""] if t.strip())


def parse_treaty(path):
    """조약 XML → {id, name, no, eff, arts: {조 코드: 본문}, contiguous, n}. 조약이 아니면 None."""
    root = ET.fromstring(open(path, "rb").read())
    if not root.tag.endswith("TrtyService"):
        return None
    body = _text(root, "조약내용").replace("&nbsp;", " ").replace("&middot;", "·")
    m = _BODY_RX.search(body)
    # [본문] 표시가 없는 조약은 공고문·조약번호 덩어리를 뺀 전체를 본문으로 본다
    text = m.group(1) if m else re.sub(r"\[(공고문|조약번호)\].*?\[/\1\]", "", body, flags=re.S)
    arts, order = {}, []
    if text.strip():
        heads, stop = [], len(text)
        for h in _HEAD_RX.finditer(text):
            if not _is_head(h.group("rest")):
                continue
            code = klawc.artnum(h.group(1), h.group(2) or "")
            if heads and code == 1000:
                stop = h.start()  # 마지막 조가 뒤에 붙은 부속서를 삼키지 않게 (#258)
                break  # 번호가 제1조로 다시 시작: 부속서·의정서·별첨. 앞의 본칙만 본다
            if heads and code <= heads[-1][1]:
                continue  # 거꾸로 가는 번호는 머리가 아니다(본문 속 인용이 줄 첫머리에 온 것)
            heads.append((h, code))
        for i, (h, code) in enumerate(heads):
            end = heads[i + 1][0].start() if i + 1 < len(heads) else stop
            arts[code] = text[h.end():end].strip()
            order.append(code)
    mains = [c // 1000 for c in order if c % 1000 == 0]
    contiguous = bool(mains) and mains == list(range(1, len(mains) + 1))
    rat = _text(root, "국회비준동의여부").strip().upper()
    if rat not in ("Y", "N"):
        rat = ""
    return {"id": _text(root, "조약일련번호").strip(), "name": _text(root, "조약명_한글").strip(),
            "no": _text(root, "조약번호").strip(), "eff": klawc.ymd(_text(root, "발효일자")),
            "ratified": rat,
            "arts": arts, "contiguous": contiguous and len(mains) >= 3, "n": len(mains)}


def load_treaties(dirs):
    out = []
    for d in dirs:
        for f in sorted(glob.glob(os.path.join(d, "**", "*.xml"), recursive=True)):
            try:
                t = parse_treaty(f)
            except Exception:
                continue
            if t and t["name"]:
                out.append(t)
    return out


def treaty_check(treaties, refs, laws):
    """refs 가운데 코퍼스 밖(dst 없음)이고 이름이 조약 꼴인 인용을 조약 원문에 잇는다. 반환: (rows, faults, stats)."""
    byname, dup = {}, set()
    for t in treaties:
        k = tkey(t["name"])
        if k in byname:
            dup.add(k)  # 같은 이름의 조약이 둘 이상(연도별 약정 등): 고르지 않는다
        byname[k] = t
    lawname = {l["id"]: l["name"] for l in laws}
    rows, faults, st = [], [], Counter()
    st["treaties"] = len(treaties)
    st["treaties_with_articles"] = sum(1 for t in treaties if t["arts"])
    st["treaties_contiguous"] = sum(1 for t in treaties if t["contiguous"])
    for r in refs:
        if r.get("dst") is not None:
            continue
        nm = r.get("dst_name") or ""
        if not nm or not _TREATY_RX.search(nm):
            continue
        st["cites"] += 1
        k = tkey(nm)
        row = {"src": r["src"], "src_name": r.get("src_name") or lawname.get(r["src"], ""), "src_art": r.get("src_art"),
               "treaty_name": nm, "art": r.get("dst_art") or 0, "quote": r.get("quote", "")}
        t = byname.get(k) if k not in dup else None
        if t is None:
            row["link"] = "ambiguous" if k in dup else "unlinked"
        else:
            row["treaty"], row["treaty_no"] = t["id"], t["no"]
            if not row["art"]:
                row["link"] = "treaty"          # 조 없이 조약만 인용
            elif row["art"] in t["arts"]:
                row["link"] = "live"
            elif not t["contiguous"]:
                row["link"] = "unverifiable"    # 본문이 첨부파일에만 있거나 조 구조가 없다
            else:
                row["link"] = "absent"
                faults.append({
                    "grade": "M", "kind": "treatyCiteMissing", "law": r["src"], "law_name": row["src_name"],
                    "art": r.get("src_art"), "treaty": t["id"], "treaty_name": t["name"], "treaty_no": t["no"],
                    "treaty_art": row["art"], "quote": row["quote"],
                    "msg": (f"{row['src_name']} {klawc.artlabel(r.get('src_art') or 0)}가 인용한 「{t['name']}」 "
                            f"{klawc.artlabel(row['art'])}가 조약 원문(조약 {t['no']}) 본문에 없다 "
                            f"(본문의 조는 제1조~제{t['n']}조)"),
                })
        st[row["link"]] += 1
        rows.append(row)
    return rows, faults, dict(st)


# ---------------------------------------------------------------- 조약 조문의 문장 문법 (#190, 형식화만)
# 조약 번역문의 번호 체계: '1.' 은 항, '가.' 는 호, '(1)'·'1)' 은 목에 대응시킨다. 줄 첫머리의 번호만 본다.
_P_RX = re.compile(r"^\s*(\d{1,2})\.\s+(?=\S)", re.M)
_I_RX = re.compile(r"^\s*([가-하])\.\s+(?=\S)", re.M)
_S_RX = re.compile(r"^\s*\(?(\d{1,2})\)\s+(?=\S)", re.M)


def _split(rx, text):
    """줄 첫머리 번호로 나눈다. 반환: (앞 글, [(번호, 글)]). 번호가 1(가)부터 차례로 늘 때만 나눈다."""
    ms = list(rx.finditer(text))
    want = (lambda k: str(k + 1)) if rx is not _I_RX else (lambda k: "가나다라마바사아자차카타파하"[k] if k < 14 else "")
    keep = []
    for m in ms:
        if m.group(1) == want(len(keep)):
            keep.append(m)
    if not keep:
        return text.strip(), []
    out = []
    for i, m in enumerate(keep):
        end = keep[i + 1].start() if i + 1 < len(keep) else len(text)
        out.append((m.group(1), text[m.end():end].strip()))
    return text[:keep[0].start()].strip(), out


def as_law(t):
    """조약 → sem_law 가 받는 법령 꼴. 조 제목 줄(괄호 제목)은 본문에서 뺀다.
    '1.' 이 없고 '가.' 만 있는 조는 조 본문 아래 항 하나(1)로 둔다(조 머리글 '이 협약의 목적상,' 이 그 항의 앞 글)."""
    def para(no, txt):
        head, its = _split(_I_RX, txt)
        items = []
        for ino, itxt in its:
            ihead, subs = _split(_S_RX, itxt)
            items.append({"no": ino, "text": ihead, "subs": [{"no": sn, "text": sx} for sn, sx in subs]})
        return {"no": int(no), "text": head, "items": items, "deleted": False}

    arts = []
    for code, body in sorted(t["arts"].items()):
        body = re.sub(r"^\s*\([^()\n]{0,60}\)\s*\n", "", body)
        lead, ps = _split(_P_RX, body)
        if ps:
            arts.append({"code": code, "text": lead, "deleted": False, "paras": [para(n, x) for n, x in ps]})
        elif _split(_I_RX, lead)[1]:
            arts.append({"code": code, "text": "", "deleted": False, "paras": [para(1, lead)]})
        else:
            arts.append({"code": code, "text": lead, "deleted": False, "paras": []})
    return {"id": "T" + t["id"], "name": t["name"], "kind": "조약", "articles": arts}


def treaty_norms(treaties):
    """조 구조가 읽히는 조약의 조문을 법령과 같은 문장 문법(ksemcheck.sem_law)에 넣는다. 형식화만 하고 검사는 하지 않는다:
    조약의 위계(Level)가 정해지지 않았기 때문이다(#190). 반환: (단위별 레코드, 집계)."""
    import ksemcheck as S
    rows, st, mods, fails = [], Counter(), Counter(), Counter()
    for t in treaties:
        if not t["contiguous"]:
            continue
        st["treaties"] += 1
        for r in S.sem_law(as_law(t)):
            ok = bool(r.get("ok"))
            st["ok" if ok else "fail"] += 1
            mod = (r.get("ir") or [{}])[0].get("mod", "?") if ok else None
            if ok:
                mods[mod] += 1
            else:
                fails[r.get("reason", "?")] += 1
            rows.append({"treaty": t["id"], "treaty_no": t["no"], "art": r["art"], "para": r["para"], "item": r["item"],
                         "mok": r["mok"], "unit": r["unit"], "ok": ok, "mod": mod, "reason": None if ok else r.get("reason"),
                         "text": r.get("text", ""), "ir": r.get("ir") if ok else None})
    n = st["ok"] + st["fail"]
    return rows, {"treaties": st["treaties"], "units": n, "parsed": st["ok"], "coverage": round(st["ok"] / n, 4) if n else 0,
                  "by_mod": dict(mods.most_common()), "fail_reason": dict(fails.most_common())}

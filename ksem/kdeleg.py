"""위임 근거 대조 (#205, 결정적, LLM 없음).

시행령·시행규칙은 위임받은 문구를 `법 제X조제Y항에서 "대통령령으로 정하는 W"란 …`처럼 상위 조항 위치와 함께
따옴표로 옮긴다. 그 문구가 인용한 상위 조항 원문에 있는지 본다.

판정 (Lean `KLawC.Deleg.Item.verdict` 와 같은 순서, 원문은 공백을 지우고 비교):
  exact     : 문구가 인용 조항(조·항·호와 그 아래 호·목) 원문 안에 그대로 있다
  misplaced : 인용 조항에는 없고 같은 상위 법령의 다른 조·항·호에 그대로 있다 (증인 위치를 적는다)
  drift     : 어디에도 그대로 없지만, 인용 조항에 같은 위계의 위임 표지가 있다
  noDeleg   : 문구도, 같은 위계의 위임 표지도 인용 조항 원문에 없다
drift 가운데 `…령이 정하는` ↔ `…령으로 정하는`, `…부령` 의 부처 이름만 다른 것은 표기 차이(spelling)로 따로 센다.

대조하지 못한 것은 사유별로 센다: 상위 법령을 찾지 못함, 상위 법령이 문맥 전용(본문 없음), 인용한 조·항이 없음,
인용한 조·항이 삭제됨(기존 구조 검사의 몫). 발견마다 Lean 모듈 `KLawC/Delegs.lean` 에 원문을 싣고
`decide +kernel` 로 판정을 확인한다. exact 는 발견이 아니므로 원문을 싣지 않는다.
"""
import json
import os
import re
from collections import Counter

RANK_WORD = r"(?:대통령령|총리령|[가-힣]*부령)"
DELEG = RANK_WORD + r"(?:으로|이)\s*정하는"
# 위치: 법|영 제X조[의N][제Y항][제Z호[의N]] [각 호 외의 부분] [본문|단서|전단|후단] 에서|에 따른 "…"
LOC = (r"(?<![가-힣」])(?P<which>법|영)\s*제(?P<a>\d+)조(?:의(?P<ab>\d+))?(?:\s*제(?P<p>\d+)항)?"
       r"(?:\s*제(?P<i>\d+)호(?:의(?P<ib>\d+))?)?"
       r"(?:\s*각\s*(?:호|목)\s*외의\s*부분)?(?:\s*(?:본문|단서|전단|후단))?")
PAT = re.compile(LOC + r"\s*(?:에서|에\s*따른)\s*[\"“]\s*(?P<q>" + DELEG + r"[^\"”]{0,80}?)\s*[\"”]")
_WS = re.compile(r"\s+")
# Lean `marks` 와 같은 표지 (공백 지운 원문에서 찾는다)
_SUFS = ("으로", "이", "(", "또는", "및", "ㆍ", "·", ",")
MARKS = {0: tuple("대통령령" + x for x in _SUFS), 1: tuple(h + x for h in ("부령", "총리령") for x in _SUFS)}
_ITEM_DEL = re.compile(r"^\s*\d+(?:의\d+)?\.\s*삭제\s*(?:<|〈|\[|$)")
_PAREN = re.compile(r"\([^()]*\)")
_SPELL = re.compile(r"(?:대통령령|총리령|[가-힣]*부령)(?:으로|이)정하는")


def ns(s):
    return _WS.sub("", s or "")


def rank_of(q):
    return 0 if q.startswith("대통령령") else 1


def spelling_key(s):
    """표기 차이를 지운 열쇠: 위임 표지를 위계 이름 하나로 바꾼다."""
    return _SPELL.sub(lambda m: "<대통령령>" if m.group(0).startswith("대통령령") else "<부령>", s)


def verdict(rank, phrase, cited, wit):
    """Lean Item.verdict 와 같은 판정."""
    if phrase in cited:
        return "exact"
    if phrase and phrase in wit:
        return "misplaced"
    if any(m in cited for m in MARKS[rank]):
        return "drift"
    return "noDeleg"


def _art_text(art, para=None, item=None):
    """인용 위치의 원문, 공백 지움. 조만: 조 머리와 그 아래 전부. 항: 항 본문과 그 아래 호·목.
    항과 호: 그 호와 아래 목. 항 없이 호: 조 머리(각 호 외의 부분)와 그 번호의 호."""
    out = [art.get("text", "")] if para is None else []
    for p in art["paras"]:
        if para is not None and p["no"] != para:
            continue
        if item is None:
            out.append(p["text"])
        for it in p["items"]:
            if item is not None and it["no"] != item:
                continue
            out.append(it["text"])
            out += [s["text"] for s in it["subs"]]
    return ns(" ".join(out))


def itemlabel(n):
    return f"제{n // 1000}호" + (f"의{n % 1000}" if n % 1000 else "")


def _units(law):
    """증인 위치 후보: (위치 문자열, 공백 지운 원문, 조 코드). 호 단위까지."""
    import klawc
    for a in law["articles"]:
        if a.get("deleted"):
            continue
        lab = klawc.artlabel(a["code"])
        yield lab, ns(a.get("text", "")), a["code"]
        for p in a["paras"]:
            if p.get("deleted"):
                continue
            pl = lab + (f"제{p['no']}항" if p["no"] and p["text"].strip() else "")
            yield pl, ns(p["text"]), a["code"]
            for it in p["items"]:
                yield pl + itemlabel(it["no"]), ns(it["text"] + " " + " ".join(s["text"] for s in it["subs"])), a["code"]


def _after(e, date):
    e = re.sub(r"\D", "", e or "")
    return bool(date) and len(e) == 8 and e > date


def scan(laws, date="", only=None):
    """법령들 → (대조 기록 목록, 대조하지 못한 사유 집계). only: 이 ID 의 하위 법령만 본다(시험용)."""
    import klawc
    by_name = {klawc.norm(l["name"]): l for l in laws}
    recs, why = [], Counter()
    for dec in laws:
        if dec.get("context") or (only is not None and dec["id"] not in only):
            continue
        parents = klawc.parent_names(dec["name"])
        parents.pop("조례", None)
        if not parents:
            continue
        for art_code, pno, ino, text in klawc.units(dec):
            for m in PAT.finditer(text):
                which, q = m.group("which"), m.group("q")
                pn = parents.get(which)
                parent = by_name.get(pn) if pn else None
                if parent is None:
                    why["parentMissing"] += 1
                    continue
                if parent.get("context"):
                    why["parentContext"] += 1
                    continue
                tcode = klawc.artnum(m.group("a"), m.group("ab") or "")
                para = int(m.group("p")) if m.group("p") else None
                item = klawc.artnum(m.group("i"), m.group("ib") or "") if m.group("i") else None
                arts = [a for a in parent["articles"] if a["code"] == tcode]
                if not arts:
                    why["articleMissing"] += 1
                    continue
                A = arts[0]
                if A.get("deleted"):
                    why["targetDeleted"] += 1
                    continue
                if para is not None:
                    ps = [p for p in A["paras"] if p["no"] == para]
                    if not ps:
                        why["paraMissing"] += 1
                        continue
                    if ps[0].get("deleted"):
                        why["targetDeleted"] += 1
                        continue
                if item is not None:
                    its = [it for p in A["paras"] if para is None or p["no"] == para for it in p["items"] if it["no"] == item]
                    if not its:
                        why["itemMissing"] += 1
                        continue
                    if all(_ITEM_DEL.match(it["text"]) for it in its):
                        why["targetDeleted"] += 1
                        continue
                cited = _art_text(A, para, item)
                phrase, rank = ns(q), rank_of(q)
                bare = _PAREN.sub("", cited)
                if phrase not in cited and phrase in bare:
                    cited = bare  # 하위 법령이 괄호 속('(이하 …라 한다)' 등)을 빼고 옮긴 경우: 괄호를 지운 원문을 싣는다
                wit_loc, wit = "", ""
                if phrase not in cited:
                    # 증인은 상위 법령 전체에서 그 문구가 한 위치에만 있을 때만 쓴다(흔한 문구는 위치를 가리키지 못한다)
                    # 같은 조 안에서 한 위치에만 있으면 그것을 먼저 쓴다(항·호 번호가 밀린 경우)
                    hits = [(loc, t, c) for loc, t, c in _units(parent) if phrase in t]
                    same = [h for h in hits if h[2] == tcode]
                    pick = same if len(same) == 1 else hits if len(hits) == 1 else []
                    if pick:
                        wit_loc, wit = pick[0][0], pick[0][1]
                v = verdict(rank, phrase, cited, wit)
                skew = _after(parent.get("effective"), date) or _after(A.get("effective"), date) \
                    or bool(A.get("future"))
                spelling = v == "drift" and spelling_key(phrase) in spelling_key(cited)
                grade = "" if v == "exact" or spelling else ("A" if v == "noDeleg" and not skew else "M")
                loc = klawc.artlabel(tcode) + (f"제{para}항" if para else "") + \
                    (itemlabel(item) if item else "")
                recs.append({"dec": dec["id"], "dec_name": dec["name"], "art": art_code, "para": pno, "item": ino,
                             "parent": parent["id"], "parent_name": parent["name"], "which": which, "loc": loc,
                             "quote": q, "rank": rank, "verdict": v, "spelling": spelling, "skew": skew,
                             "grade": grade, "wit_loc": wit_loc, "phrase": phrase,
                             "cited": cited if v != "exact" else "", "wit": wit if v == "misplaced" else ""})
    return recs, why


def _nat(s):
    return "[" + ", ".join(str(ord(c)) for c in s) + "]"


KIND = {"misplaced": "delegationPhraseMisplaced", "drift": "delegationPhraseDrift", "noDeleg": "delegationBasisMissing"}


def findings(recs):
    """발견(표기 차이는 뺀다)."""
    return [r for r in recs if r["verdict"] != "exact" and not r["spelling"]]


def emit(recs, out, write_if_changed):
    """KLawC/Delegs.lean 하나: 발견마다 Item 과 판정 정리, 그리고 Core 정리를 적용한 따름정리."""
    import klawc
    fs = findings(recs)
    if not fs:
        return []
    L = ["import KLawC.Core", "", "/-! 하위 법령이 인용한 위임 근거 대조의 발견 (#205). 생성됨: 손으로 고치지 말 것. -/",
         "namespace KLawC.Delegs", "open KLawC.Deleg", ""]
    ctor = {"misplaced": "misplaced", "drift": "drift", "noDeleg": "noDeleg"}
    for k, r in enumerate(fs):
        where = f" (증인: {r['wit_loc']})" if r["verdict"] == "misplaced" else ""
        L.append(f"/-- [{r['grade']}·{KIND[r['verdict']]}] 「{klawc.lean_doc(r['dec_name'])}」 {klawc.artlabel(r['art'])}: "
                 f"{r['which']} {r['loc']}에서 \"{klawc.lean_doc(r['quote'][:80])}\" → 「{klawc.lean_doc(r['parent_name'])}」{where}"
                 + (" (시행일이 기준일 뒤)" if r["skew"] else "") + " -/")
        L.append(f"def d{k} : Item := ⟨{r['rank']}, {_nat(r['phrase'])}, {_nat(r['cited'])}, {_nat(r['wit'])}⟩")
        L.append(f"theorem v{k} : d{k}.verdict = .{ctor[r['verdict']]} := by decide +kernel")
        thm = {"misplaced": "misplaced_sound", "drift": "drift_sound", "noDeleg": "noDeleg_sound"}[r["verdict"]]
        L.append(f"example := {thm} d{k} v{k}\n")
    L.append("end KLawC.Delegs\n")
    write_if_changed(os.path.join(out, "lean", "KLawC", "Delegs.lean"), "\n".join(L))
    return ["KLawC.Delegs"]


def run(laws, out, write_if_changed=None, date=""):
    recs, why = scan(laws, date)
    with open(os.path.join(out, "deleg.jsonl"), "w", encoding="utf-8") as fo:
        for r in recs:
            fo.write(json.dumps({k: v for k, v in r.items() if k not in ("cited", "wit", "phrase")}, ensure_ascii=False) + "\n")
    mods = emit(recs, out, write_if_changed) if write_if_changed else []
    return recs, why, mods


def summary(recs, why):
    c = Counter(r["verdict"] for r in recs)
    sp = sum(r["spelling"] for r in recs)
    a = sum(r["grade"] == "A" for r in recs if not r["spelling"])
    return (f"[4c deleg] 따옴표 위임 문구 {len(recs)}건 대조: 일치 {c['exact']}, 다른 위치 {c['misplaced']}, "
            f"문언 차이 {c['drift'] - sp} (표기 차이 {sp} 따로), 위임 문언 없음 {c['noDeleg']} (A {a})"
            + (" (대조 못 함: " + ", ".join(f"{k} {v}" for k, v in sorted(why.items())) + ")" if why else ""))


if __name__ == "__main__":
    assert verdict(0, "대통령령으로정하는기관", "…대통령령으로정하는기관에…", "") == "exact"
    assert verdict(0, "대통령령으로정하는경우", "영어방과후학교과정", "그밖에대통령령으로정하는경우") == "misplaced"
    assert verdict(0, "대통령령으로정하는기관", "대통령령으로지정하는기관", "") == "drift"
    assert verdict(0, "대통령령으로정하는기관", "고용노동부령으로정하는기간", "") == "noDeleg"
    assert verdict(1, "고용노동부령으로정하는기간", "총리령으로정하는기간", "") == "drift"
    assert verdict(1, "중소벤처기업부령으로정하는용도", "중소벤처기업부령또는지방자치단체의조례로정하는용도", "") == "drift"
    assert _ITEM_DEL.match("2. 삭제 <2025.12.16>")
    assert spelling_key("대통령령이정하는사항") == spelling_key("대통령령으로정하는사항")
    assert spelling_key("산업통상부령으로정하는기준") == spelling_key("산업통상자원부령으로정하는기준")
    m = PAT.search('법 제16조제2항 각 호 외의 부분 본문에서 "대통령령으로 정하는 규모"란 다음과 같다.')
    assert m and m.group("a") == "16" and m.group("p") == "2" and m.group("q") == "대통령령으로 정하는 규모"
    print("kdeleg ok")

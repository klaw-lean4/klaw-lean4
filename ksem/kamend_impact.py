"""최근 국세 개정문의 숫자 치환이 대응 지방세 값에 반영됐는지 검사한다.

현재 스냅샷만 사용하며 실행·판정에 LLM을 쓰지 않는다. 위치·역할 짝과 값 관계는
``kmirror``와 같은 규칙(같음 또는 지방 값의 10배가 국세 값)을 사용한다.
"""
import json
import os
import re
import sys
from collections import Counter
from fractions import Fraction

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import kamend
import kmirror

NATIONAL_BASE = ("소득세법", "법인세법", "조세특례제한법", "상속세및증여세법", "부가가치세법")
LOCAL = ("지방세법", "지방세특례제한법")


def lname(law):
    return re.sub(r"\s+", "", law["name"])


def is_national(name):
    return any(name == base or name == base + "시행령" for base in NATIONAL_BASE)


def _article(law, code):
    return next((a for a in law["articles"] if a["code"] == code and not a.get("deleted")), None)


def _article_text(law, code):
    import klawc
    return " ".join(t for c, _, _, t in klawc.units(law) if c == code)


def _local_articles(local_laws, national_name, national_art):
    """kmirror의 제목 우선·인용 차선 규칙으로 지방 조문을 찾는다."""
    import klawc
    nat = _article(national_art[0], national_art[1])
    if nat is None:
        return []
    key = kmirror.title_key(nat["title"])
    titled = [(law, a) for law in local_laws for a in law["articles"]
              if not a.get("deleted") and kmirror.title_key(a["title"]) == key and key]
    if titled:
        return titled
    cited = []
    target = (national_art[1] // 1000, national_art[1] % 1000)
    for law in local_laws:
        for a in law["articles"]:
            if a.get("deleted"):
                continue
            for m in kmirror.CITE.finditer(_article_text(law, a["code"])):
                if re.sub(r"\s+", "", m.group(1)) == national_name and (int(m.group(2)), int(m.group(3) or 0)) == target:
                    cited.append((law, a))
                    break
    return cited


def _frac(q):
    return [q.numerator, q.denominator] if q is not None else None


def _base_item(law, op):
    return {
        "national_law": lname(law),
        "national_law_id": law["id"],
        "national_position": list(op["position"]),
        "old_text": op["old"],
        "new_text": op["new"],
        "unit": op["unit"],
        "old_value": _frac(op["old_value"]),
        "new_value": _frac(op["new_value"]),
    }


def scan(laws):
    """개정 숫자 치환을 follows/stale/mismatch_other/no_pair/hold로 분류한다."""
    national = [l for l in laws if not l.get("context") and is_national(lname(l))]
    local_laws = [l for l in laws if not l.get("context") and lname(l) in LOCAL]
    number_rows = {l["id"]: kmirror.law_numbers(l) for l in national + local_laws}
    items, reasons, per_law = [], Counter(), {}
    for law in national:
        detail = kamend.parse_amendments_detailed(law.get("amendment", ""))
        changes = kamend.numeric_replacements(detail)
        lst = Counter({"numeric_replacements": len(changes), "parsed_ops": len(detail["ops"])})
        lst.update("unparsed_" + u["reason"] for u in detail["unparsed"])
        per_law[lname(law)] = dict(lst)
        for op in changes:
            base = _base_item(law, op)
            if op.get("numeric_reason"):
                reason = op["numeric_reason"]
                items.append({**base, "status": "hold", "reason": reason, "local_value": None})
                reasons[reason] += 1
                continue
            art, para, item, mok, _ = op["position"]
            current = [x for x in number_rows[law["id"]]
                       if x["art"] == art and x["para"] in ((0, 1) if para == 0 else (para,))
                       and (x["item"], x["mok"]) == (item, mok)
                       and x["unit"] == op["unit"] and x["val"] == op["new_value"]]
            if len(current) != 1:
                reason = "national_value_not_unique"
                items.append({**base, "status": "hold", "reason": reason, "local_value": None})
                reasons[reason] += 1
                continue
            natrow = current[0]
            pairs = _local_articles(local_laws, lname(law), (law, art))
            if not pairs:
                items.append({**base, "status": "no_pair", "reason": "local_article_missing", "local_value": None})
                reasons["local_article_missing"] += 1
                continue
            if len(pairs) != 1:
                reason = "local_article_not_unique"
                items.append({**base, "status": "hold", "reason": reason, "local_value": None})
                reasons[reason] += 1
                continue
            local_law, local_art = pairs[0]
            candidates = [x for x in number_rows[local_law["id"]] if x["art"] == local_art["code"]]
            peers, how = kmirror.comparison_candidates(natrow, candidates, "title")
            if not peers:
                items.append({**base, "status": "no_pair", "reason": "local_position_missing",
                              "local_law": lname(local_law), "local_position": None, "local_value": None, "pair_how": how})
                reasons["local_position_missing"] += 1
                continue
            if len(peers) != 1:
                reason = "local_value_not_unique"
                items.append({**base, "status": "hold", "reason": reason,
                              "local_law": lname(local_law), "local_position": None, "local_value": None, "pair_how": how})
                reasons[reason] += 1
                continue
            peer = peers[0]
            old_ok = kmirror.corr(peer["val"], op["old_value"])
            new_ok = kmirror.corr(peer["val"], op["new_value"])
            status = "follows" if new_ok else "stale" if old_ok else "mismatch_other"
            items.append({**base, "status": status, "reason": "", "role": natrow["role"],
                          "local_law": lname(local_law),
                          "local_position": [local_art["code"], peer["para"], peer["item"], peer["mok"]],
                          "local_value": _frac(peer["val"]), "pair_how": how})
    classes = Counter(x["status"] for x in items)
    return items, {"classifications": classes, "reasons": reasons, "laws": per_law,
                   "numeric_replacements": len(items)}


def _lean_pos(p):
    return f"⟨{p[0]}, {p[1]}, {p[2]}, {p[3]}⟩"


def emit(items, out, write_if_changed):
    """새 국세 값과 지방 값의 불대응을 Mirror.local_unmatched로 증명한다."""
    bad = [x for x in items if x["status"] in ("stale", "mismatch_other")]
    lines = ["import KLawC.Core", "", "/-! 국세 개정의 지방세 반영 검사. 생성됨: 손으로 고치지 말 것. -/",
             "namespace KLawC.AmendImpact", "open KLawC.Mirror", ""]
    for k, x in enumerate(bad):
        lv, nv = x["local_value"], x["new_value"]
        role = x.get("role", "other")
        lines.append(f"def impact_{k} : Item := ⟨{lv[0]}, {lv[1]}, [({nv[0]}, {nv[1]})], .{role}, "
                     f"{_lean_pos(x['local_position'])}, [{_lean_pos(x['national_position'])}], true⟩")
        lines.append(f"theorem new_relation_unmatched_{k} : ∀ y ∈ impact_{k}.xs, "
                     f"impact_{k}.vn * y.2 ≠ y.1 * impact_{k}.vd ∧ 10 * impact_{k}.vn * y.2 ≠ y.1 * impact_{k}.vd := by")
        lines.append(f"  exact local_unmatched impact_{k} (by decide +kernel) (by decide +kernel) (by decide +kernel)\n")
    lines.append("def mismatches : List Item := [" + ", ".join(f"impact_{k}" for k in range(len(bad))) + "]")
    lines.append("theorem mismatches_wf : mismatches.all Item.wf = true := by decide +kernel")
    lines.append("\nend KLawC.AmendImpact\n")
    write_if_changed(os.path.join(out, "lean", "KLawC", "AmendImpact.lean"), "\n".join(lines))
    return ["KLawC.AmendImpact"]


def run(laws, out, write_if_changed=None):
    items, stats = scan(laws)
    with open(os.path.join(out, "amend_impact.jsonl"), "w", encoding="utf-8") as fo:
        for item in items:
            fo.write(json.dumps(item, ensure_ascii=False) + "\n")
    mods = emit(items, out, write_if_changed) if write_if_changed else []
    return items, stats, mods


if __name__ == "__main__":
    assert is_national("소득세법") and is_national("소득세법시행령")
    assert not is_national("지방세법")
    print("kamend impact ok")

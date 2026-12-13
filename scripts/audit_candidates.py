#!/usr/bin/env python3
"""전체 빌드의 문제 후보를 원문 XML과 대조한다.

    python3 scripts/audit_candidates.py --build build/full_20261211 --snap /dev/shm/klaw-2026-12-09 --out build/full_20261211/audit

빌드 산출물의 후보 파일(conflicts, definition_conflicts, quantity_conflicts, faults)을 읽고,
각 후보가 가리키는 법령·조문을 스냅샷 원문 XML에서 찾아 다음을 기록한다.

- 후보 문구가 원문 조문에 실재하는가 (exact/partial/missing)
- 구조 신호(A)가 원문 구조에서 다시 확인되는가 (confirmed/claim_not_reproduced)
- 대상 법령이 스냅샷에 없는가 (target_law_missing)

M 등급은 기계적 신호이므로 원문 문구와 대상 존재만 확인하고, 법적 판단은 하지 않는다.
결과는 audit.jsonl, audit_summary.json, audit_report.md 로 쓴다.
"""
import argparse
import collections
import difflib
import functools
import glob
import json
import os
import re
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
sys.path.insert(0, os.path.join(ROOT, "ksem"))
import klawc  # noqa: E402

TRANS = str.maketrans({
    "\u318d": "\u00b7",  # ㆍ -> ·
    "\u30fb": "\u00b7",  # ・ -> ·
    "\u201c": '"', "\u201d": '"',
    "\u2018": "'", "\u2019": "'",
    "\uff08": "(", "\uff09": ")",
    "\u3014": "(", "\u3015": ")",
    "\u3010": "(", "\u3011": ")",
})
FILES = ("conflicts.jsonl", "definition_conflicts.jsonl", "quantity_conflicts.jsonl", "faults.jsonl")
ART_RX = re.compile(r"제?\s*(\d+)조(?:\s*의\s*(\d+))?(?:\s*제\s*(\d+)항)?(?:\s*제\s*(\d+)호)?")


def norm(s):
    return klawc.norm(s).translate(TRANS)


def mnorm(s):
    """따옴표 안 용어는 빌드 후보에서 빈 칸으로 바뀌므로 양쪽 모두 지운 뒤 비교한다."""
    s = norm(s)
    s = re.sub(r"['\"][^'\"]*['\"]", "''", s)
    s = re.sub(r"['\"][^'\"]*$", "''", s)  # 잘린 인용문의 닫히지 않은 따옴표
    return s


def law_text(law):
    """조문·부칙·별표 본문을 모두 이어 붙인다. 인용문이 어디에서 왔는지 찾는 마지막 수단."""
    parts = [article_norm(a) for a in law["articles"]]
    parts.append(mnorm(law.get("addendum", "")))
    parts += [mnorm(a.get("text", "")) for a in law.get("annexes", [])]
    return "".join(parts)


def artnum(no, branch=""):
    return int(no) * 1000 + int(branch or 0)


def art_label(code):
    n, b = divmod(int(code or 0), 1000)
    return f"제{n}조" + (f"의{b}" if b else "")


def item_label(code):
    n, b = divmod(int(code or 0), 1000)
    return f"제{n}호" + (f"의{b}" if b else "")


def load_catalog(snap):
    """법령ID·일련번호·이름으로 원문 XML 경로를 찾는다."""
    by_id = collections.defaultdict(list)
    by_serial = collections.defaultdict(list)
    by_name = collections.defaultdict(list)
    for cat in ("law", "admrul", "ordin"):
        path = os.path.join(snap, cat, "catalog.jsonl")
        if not os.path.exists(path):
            continue
        with open(path, encoding="utf-8") as fh:
            for line in fh:
                if not line.strip():
                    continue
                rec = json.loads(line)
                rec["cat"] = cat
                rec["path"] = os.path.join(snap, cat, "body", f"{rec['serial']}.xml")
                by_id[str(rec.get("law_id", ""))].append(rec)
                by_serial[str(rec["serial"])].append(rec)
                by_name[norm(rec.get("name", ""))].append(rec)
    return by_id, by_serial, by_name


def resolve(rec, by_id, by_serial, by_name, cats):
    """이름을 우선하고, 있으면 법령ID로 좁힌다. 같은 이름의 옛 버전도 후보로 남긴다."""
    law_field = str(rec.get("law") or "")
    name = rec.get("law_name") or ("" if law_field.isdigit() else law_field)
    law_id = str(rec.get("law_id") or "")
    if not law_id and law_field.isdigit():
        law_id = law_field
    pool = list(by_name.get(norm(name), [])) if name else []
    if law_id:
        hits = by_id.get(law_id, []) + by_serial.get(law_id, [])
        if pool:
            narrowed = [r for r in pool if r in hits]
            pool = narrowed or pool
        elif hits:
            pool = hits
    pool = [r for r in pool if r["cat"] in cats and os.path.exists(r["path"])]
    # 이름이 같으면 법령ID가 맞는 쪽을 앞세운다
    if law_id:
        pool.sort(key=lambda r: 0 if str(r.get("law_id")) == law_id else 1)
    return pool


@functools.lru_cache(maxsize=4096)
def parse(path):
    law = klawc.parse_law_xml(path)
    law["_idx"] = {}
    return law


def article(law, code):
    idx = law.setdefault("_idx", {})
    if not idx:
        for a in law["articles"]:
            idx.setdefault(a["code"], []).append(a)
    hits = idx.get(int(code or 0), [])
    return hits[0] if hits else None


def article_norm(a):
    if "_norm" not in a:
        a["_norm"] = mnorm(klawc.ast_text(a))
    return a["_norm"]


def para_text(p):
    return p["text"] + "".join(i["text"] + "".join(s["text"] for s in i.get("subs", [])) for i in p["items"])


def scope_texts(law, label):
    """조문 라벨('제5조 제2항 제1호')이 가리키는 범위의 원문 텍스트 목록."""
    m = ART_RX.search(label or "")
    if not m or not law:
        return []
    code = artnum(m.group(1), m.group(2) or "")
    para = int(m.group(3)) if m.group(3) else None
    item = int(m.group(4)) if m.group(4) else None
    a = article(law, code)
    if a is None:
        return []
    out = [("article", article_norm(a))]
    if para is not None:
        for p in a["paras"]:
            if p["no"] == para:
                out.append(("para", norm(para_text(p))))
                if item is not None:
                    for it in p["items"]:
                        if it["no"] == item:
                            out.append(("item", norm(it["text"] + "".join(s["text"] for s in it.get("subs", [])))))
                break
    elif item is not None:
        for p in a["paras"]:
            for it in p["items"]:
                if it["no"] == item:
                    out.append(("item", norm(it["text"] + "".join(s["text"] for s in it.get("subs", [])))))
    return out


def split_angle(text):
    """'문단 ⟨호 내용⟩' 표기를 문단과 호 내용으로 나눈다."""
    if "⟨" not in text and "⟩" not in text:
        return [text]
    parts = [x for x in re.split(r"[⟨⟩]", text) if x.strip()]
    return parts or [text]


def match_text(cand, texts):
    """후보 문구와 원문 텍스트의 일치 정도. exact/partial/missing."""
    c = mnorm(cand)
    if not c:
        return "empty", 0.0, ""
    for tag, t in texts:
        if c in t:
            return "exact", 1.0, tag
    for seg in split_angle(cand):
        s = mnorm(seg)
        if not s:
            continue
        for tag, t in texts:
            if s in t:
                return "exact", 1.0, tag
    best, best_tag = 0.0, ""
    for tag, t in texts:
        if not t:
            continue
        m = difflib.SequenceMatcher(None, c, t, autojunk=False).find_longest_match()
        ratio = m.size / len(c)
        if ratio > best:
            best, best_tag = ratio, tag
    if best >= 0.80:
        return "partial", best, best_tag
    return "missing", best, best_tag


def verify_side(rec, by_id, by_serial, by_name, cats):
    name = rec.get("law_name") or rec.get("law") or ""
    laws = resolve(rec, by_id, by_serial, by_name, cats)
    if not laws:
        return {"status": "law_not_found", "law": name, "art": rec.get("art", "")}
    best = None
    for r in laws[:12]:
        law = parse(r["path"])
        texts = scope_texts(law, rec.get("art", ""))
        if not texts:
            # 라벨을 못 읽거나 조문이 없으면 법 전체에서 찾는다
            texts = [("law", law_text(law))]
        status, ratio, tag = match_text(rec.get("text") or rec.get("quote") or "", texts)
        cur = {"status": status, "ratio": round(ratio, 3), "scope": tag,
               "matched_law": law.get("name", ""), "matched_serial": r["serial"], "path": r["path"]}
        if status == "exact":
            return cur
        if best is None or ratio > best["ratio"]:
            best = cur
    return best


def fault_quote(f, law):
    code = int(f.get("art") or 0)
    quote = f.get("quote") or ""
    if not quote:
        return "no_quote", ""
    q = mnorm(quote)
    if code == 0 and q in mnorm(law.get("addendum", "")):
        return "addendum", "addendum"
    a = article(law, code) if code else None
    if a is not None and q in article_norm(a):
        return "article", "article"
    if q and q in mnorm(law.get("addendum", "")):
        return "addendum", "addendum"
    for other in law["articles"]:
        if q in article_norm(other):
            return "other_article", art_label(other["code"])
    if q and q in law_text(law):
        return "law_text", "law"
    return "missing", ""


def find_item(law, code, para, item):
    a = article(law, code)
    if a is None:
        return None, None
    for p in a["paras"]:
        if p["no"] == para:
            for it in p["items"]:
                if it["no"] == item:
                    return p, it
            return p, None
    return None, None


def claim(f, tlaw):
    """A 구조 신호를 원문 구조에서 다시 확인한다. True/False/None."""
    kind = f.get("kind")
    code = int(f.get("dst_art") or 0)
    if kind == "duplicateArticle":
        code = int(f.get("art") or 0)
    if kind in ("unconstitutionalInForce", "unconstitutionalAmendedAfter", "junyongCycle"):
        return None
    if kind == "delegationUnreceived":
        if tlaw is None:
            return None
        num = int(f.get("art") or 0) // 1000
        branch = int(f.get("art") or 0) % 1000
        needle = f"법제{num}조" + (f"의{branch}" if branch else "")
        return needle not in law_text(tlaw)
    if tlaw is None:
        return None  # 대상 법령이 스냅샷에 없으면 구조를 확인할 수 없다
    if kind == "danglingArticle":
        return article(tlaw, code) is None
    if kind == "deletedArticle":
        a = article(tlaw, code)
        return bool(a and a.get("deleted"))
    if kind == "duplicateArticle":
        idx = collections.Counter(a["code"] for a in tlaw["articles"])
        return idx.get(code, 0) > 1
    if kind == "danglingAnnex":
        k = f.get("annex_kind")
        c = f.get("annex_code")
        return not any(x.get("kind") == k and x.get("code") == c for x in tlaw.get("annexes", []))
    if kind == "addendumDangling":
        return article(tlaw, code) is None
    if kind in ("danglingPara", "deletedPara"):
        a = article(tlaw, code)
        if a is None:
            return False
        p = next((x for x in a["paras"] if x["no"] == int(f.get("dst_para") or 0)), None)
        if kind == "danglingPara":
            return p is None
        return bool(p and p.get("deleted"))
    if kind in ("danglingItem", "danglingMok"):
        a = article(tlaw, code)
        if a is None:
            return False
        pno = int(f.get("dst_para") or 0)
        ino = int(f.get("dst_item") or 0)
        it = None
        if pno:
            p, it = find_item(tlaw, code, pno, ino)
        else:
            # 항을 밝히지 않은 인용은 모든 항에서 호를 찾는다
            it = next((x for p in a["paras"] for x in p["items"] if x["no"] == ino), None)
        if kind == "danglingItem":
            return it is None
        if ino == 0:
            return None  # 호 없이 항 아래에 바로 목이 오는 구조는 파싱 AST에 없다
        if it is None:
            return False
        return not any(s["no"] == int(f.get("dst_mok") or 0) for s in it.get("subs", []))
    return None


def fault_label(f):
    s = art_label(f.get("art") or 0)
    if f.get("para"):
        s += f" 제{f['para']}항"
    if f.get("item"):
        s += " " + item_label(f["item"])
    return s


def verify_fault(f, by_id, by_serial, by_name, cats):
    src = resolve(f, by_id, by_serial, by_name, cats)
    out = {"kind": f.get("kind"), "grade": f.get("grade"), "law": f.get("law_name", ""),
           "art": fault_label(f), "msg": f.get("msg", "")}
    if not src:
        out.update(status="law_not_found")
        return out
    law = parse(src[0]["path"])
    qstatus, qscope = fault_quote(f, law)
    kind = f.get("kind")
    src_rec = f.get("dst_name") or f.get("dst") or ""
    tlaw = None
    target_expected = bool(f.get("dst")) or kind == "delegationUnreceived"
    all_cats = ("law", "admrul", "ordin")
    if f.get("dst"):
        t = resolve({"law": f.get("dst"), "law_name": f.get("dst_name", "")},
                    by_id, by_serial, by_name, all_cats)
        if t:
            tlaw = parse(t[0]["path"])
    if kind == "delegationUnreceived":
        m = re.search(r"「([^」]+)」", f.get("msg", ""))
        if m:
            imps = resolve({"law_name": m.group(1)}, by_id, by_serial, by_name, all_cats)
            if imps:
                tlaw = parse(imps[0]["path"])
                src_rec = imps[0]["name"]
    if kind == "duplicateArticle":
        tlaw = law  # 중복 조문은 대상 법령 자신에서 확인한다
        src_rec = f.get("law_name", "")
    c = claim(f, tlaw)
    quote_ok = qstatus in ("article", "addendum", "other_article", "law_text")
    has_quote = bool(f.get("quote"))
    if c is True:
        status = "confirmed"
    elif c is False:
        status = "claim_not_reproduced"
    elif target_expected and tlaw is None:
        status = "target_law_missing"
    elif has_quote:
        status = "source_confirmed" if quote_ok else "source_text_missing"
    elif kind.startswith("unconstitutional"):
        ast = article(law, int(f.get("art") or 0))
        status = "source_confirmed" if ast is not None else "source_text_missing"
    else:
        status = "source_confirmed" if kind == "junyongCycle" else "no_quote"
    target_article = f.get("dst_art", 0)
    target_para = f.get("dst_para", 0)
    target_item = f.get("dst_item", 0)
    if kind == "duplicateArticle":
        target_article = f.get("art", 0)
    out.update(status=status, quote_status=qstatus, quote_scope=qscope,
               target_law_found=bool(tlaw), target_law=src_rec,
               target_article=target_article,
               target_para=target_para, target_item=target_item)
    return out


def iter_records(build):
    """빌드 디렉터리에서 후보 파일을 찾아 (source, file, record) 로 돌려준다."""
    for path in sorted(glob.glob(os.path.join(build, "**", "*.jsonl"), recursive=True)):
        base = os.path.basename(path)
        if base not in FILES:
            continue
        rel = os.path.relpath(path, build)
        source = "ordin" if rel.startswith("ordin") else "law"
        with open(path, encoding="utf-8") as fh:
            for line in fh:
                if line.strip():
                    yield source, rel, json.loads(line)


def verify(source, rel, d, by_id, by_serial, by_name, cats):
    base = os.path.basename(rel)
    if base == "faults.jsonl":
        return verify_fault(d, by_id, by_serial, by_name, cats)
    if base == "conflicts.jsonl":
        a = verify_side(d.get("a", {}), by_id, by_serial, by_name, cats)
        b = verify_side(d.get("b", {}), by_id, by_serial, by_name, cats)
        ok = all(x.get("status") in ("exact", "partial") for x in (a, b))
        return {"grade": d.get("grade"), "kind": d.get("kind"), "status": "confirmed" if ok else "source_mismatch",
                "a": a, "b": b}
    if base == "definition_conflicts.jsonl":
        sides = [verify_side(v, by_id, by_serial, by_name, cats) for v in d.get("variants", [])]
        ok = sides and all(x.get("status") in ("exact", "partial") for x in sides)
        return {"grade": d.get("grade"), "kind": d.get("kind"), "term": d.get("term"),
                "status": "confirmed" if ok else "source_mismatch", "sides": sides}
    if base == "quantity_conflicts.jsonl":
        a = verify_side(d.get("a", {}), by_id, by_serial, by_name, cats)
        b = verify_side(d.get("b", {}), by_id, by_serial, by_name, cats)
        ok = all(x.get("status") in ("exact", "partial") for x in (a, b))
        return {"grade": d.get("grade"), "kind": d.get("kind"), "status": "confirmed" if ok else "source_mismatch",
                "a": a, "b": b}
    return {"status": "unsupported"}


def example_of(d, v):
    """후보 한 건을 리포트용 (law, art, msg) 로 요약한다. C·정의 후보는 양쪽 조문을 함께 적는다."""
    a = d.get("a") if isinstance(d.get("a"), dict) else None
    b = d.get("b") if isinstance(d.get("b"), dict) else None
    variants = d.get("variants") if isinstance(d.get("variants"), list) else None
    if a:
        msg = f"{a.get('law', '')} {a.get('art', '')} ↔ {b.get('law', '')} {b.get('art', '')}" if b else v.get("msg", "")
        return {"law": a.get("law", ""), "art": a.get("art", ""), "msg": msg}
    if variants:
        msg = f"{d.get('term', '')}: " + " ↔ ".join(f"{x.get('law', '')} {x.get('art', '')}" for x in variants)
        return {"law": variants[0].get("law", ""), "art": variants[0].get("art", ""), "msg": msg}
    return {"law": v.get("law") or d.get("law_name") or d.get("law", ""),
            "art": v.get("art") or (a or {}).get("art", ""),
            "msg": v.get("msg") or d.get("msg", "")}


def main():
    ap = argparse.ArgumentParser(description="전체 빌드 문제 후보를 원문 XML과 대조한다")
    ap.add_argument("--build", required=True, help="전체 빌드 출력 디렉터리")
    ap.add_argument("--snap", required=True, help="입력 스냅샷 디렉터리")
    ap.add_argument("--out", required=True, help="대조 결과 디렉터리")
    ap.add_argument("--limit", type=int, default=0, help="시험용: 앞에서 N건만 본다")
    args = ap.parse_args()

    by_id, by_serial, by_name = load_catalog(args.snap)
    os.makedirs(args.out, exist_ok=True)
    stats = collections.Counter()
    examples = collections.defaultdict(list)
    rows = []

    for i, (source, rel, d) in enumerate(iter_records(args.build)):
        if args.limit and i >= args.limit:
            break
        cats = ("law", "admrul", "ordin")  # 자치법규 후보도 상위 법령을 인용하므로 전체 카탈로그에서 찾는다
        v = verify(source, rel, d, by_id, by_serial, by_name, cats)
        grade = d.get("grade", "")
        kind = d.get("kind", "")
        status = v.get("status", "")
        stats[(source, grade, kind, status)] += 1
        rec = {"source": source, "file": rel, "grade": grade, "kind": kind,
               "status": status, "audit": v, "candidate": d}
        rows.append(rec)
        key = (source, grade, kind, status)
        if len(examples[key]) < 3:
            examples[key].append(example_of(d, v))
        if (i + 1) % 5000 == 0:
            print(f"[audit] {i + 1}건 ...", file=sys.stderr, flush=True)

    with open(os.path.join(args.out, "audit.jsonl"), "w", encoding="utf-8") as fh:
        for r in rows:
            fh.write(json.dumps(r, ensure_ascii=False) + "\n")

    summary = {
        "build": os.path.abspath(args.build), "snap": os.path.abspath(args.snap),
        "total": len(rows),
        "by_kind": {f"{s}|{g}|{k}|{st}": n for (s, g, k, st), n in sorted(stats.items())},
        "examples": {f"{s}|{g}|{k}|{st}": v for (s, g, k, st), v in examples.items()},
    }
    with open(os.path.join(args.out, "audit_summary.json"), "w", encoding="utf-8") as fh:
        json.dump(summary, fh, ensure_ascii=False, indent=1)

    lines = ["# 문제 후보 원문 대조", "", f"- 빌드: {summary['build']}", f"- 스냅샷: {summary['snap']}",
             f"- 후보: {len(rows)}건", "",
             "| 코퍼스 | 등급 | 종류 | 상태 | 건수 |", "|---|---|---|---|---:|"]
    for (s, g, k, st), n in sorted(stats.items()):
        lines.append(f"| {s} | {g} | {k} | {st} | {n:,} |")
    lines += ["", "## 예시", ""]
    for (s, g, k, st), exs in sorted(examples.items()):
        lines.append(f"### {s} · {g} · {k} · {st}")
        for e in exs:
            lines.append(f"- {e['law']} {e['art']}: {e['msg']}")
        lines.append("")
    with open(os.path.join(args.out, "audit_report.md"), "w", encoding="utf-8") as fh:
        fh.write("\n".join(lines))
    print(f"[audit] {len(rows)}건 -> {args.out}/audit_report.md")


if __name__ == "__main__":
    main()

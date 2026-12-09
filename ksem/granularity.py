"""검증 세분도 측정. 문장층 결과(sem/*.jsonl)와 충돌 후보(conflicts.jsonl)를 읽어
규범마다 어떤 칸(주체, 행위, 대상, 조건, 시간, 금액)이 구조로 잡혔는지 센다.

실행: python3 ksem/granularity.py BUILD_DIR [--jobs 4] > granularity.json
'원문에 있음'과 'IR에 잡힘'을 나눠 세어, 세분도를 올릴 자리를 숫자로 보여 준다.
"""
import argparse, glob, json, os, re, sys
from collections import Counter
from multiprocessing import Pool

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ksemcheck

DEONTIC = {"OBL", "PROH", "PERM", "NOPOWER"}
TIME_RX = re.compile(r"\d+\s*(?:일|개월|월|년|시간|주)\s*(?:이내|이상|이하|전|후|까지|부터|마다|미만|초과|안에)|"
                     r"(?:지체 없이|즉시|매년|매월|분기마다|반기마다)")
AMOUNT_RX = re.compile(r"\d[\d,]*(?:\.\d+)?\s*(?:억|천만|백만|만)?\s*원|\d+\s*퍼센트|\d+\s*%|\d+\s*배")
COND_RX = re.compile(r"(?:경우|때)(?:에는|에|에도|로서)?\b|(?:하면|이면)\s")
DEF_TERM_RX = re.compile(r"[\"“]([^\"”]{1,30})[\"”](?:\s*(?:이)?란|\s*(?:이)?라\s*한다)")


def is_atomic(s):
    """주체·대상이 더 쪼갤 수 없는 낱말 하나인지 (띄어쓰기·괄호·인용 자리표시가 없음)."""
    return bool(s) and not re.search(r"[\s(⟦]", s)


USE_NP = False
BOUND = {"자", "것", "곳", "경우", "때", "바"}


def np_stats(c, prefix, text, defs):
    """명사구 층(knp) 지표: 파스 성공, 읽기 수, 핵심 명사가 모든 읽기에서 같은지, 정의어 일치."""
    import knp
    r = knp.analyze(text)
    if not r["ok"]:
        c[f"{prefix}_np_fail_{r['why']}"] += 1
        return
    c[f"{prefix}_np_ok"] += 1
    c[f"{prefix}_np_multi"] += len(r["readings"]) > 1
    hs = {tuple(h) for h in r["heads"]}
    c[f"{prefix}_head_stable"] += len(hs) == 1
    allh = {h for h in sum(r["heads"], [])}
    c[f"{prefix}_head_bound"] += bool(allh) and allh <= BOUND
    c[f"{prefix}_head_defined"] += any(h.replace(" ", "") in defs for h in allh)


def scan(path):
    c = Counter()
    defs, actors = set(), []
    if USE_NP:  # 정의어를 먼저 모아 둔다 (한 법령 = 한 파일)
        for line in open(path, encoding="utf-8"):
            for m in DEF_TERM_RX.finditer(json.loads(line).get("text", "")):
                defs.add(m.group(1).replace(" ", ""))
    for line in open(path, encoding="utf-8"):
        d = json.loads(line)
        if d.get("_meta"):
            continue
        text = d.get("text", "")
        for m in DEF_TERM_RX.finditer(text):
            defs.add(m.group(1).replace(" ", ""))
        if not d.get("ok"):
            continue
        ir = (d.get("ir") or [None])[0]
        if not ir or ir.get("mod") not in DEONTIC or d.get("role") != "main":
            continue
        c["norms"] += 1
        c["multi_reading"] += d.get("readings", 1) > 1
        subj, obj, verb = ir.get("subj"), ir.get("obj"), ir.get("verb")
        c["actor"] += bool(subj)
        c["act"] += bool(verb)
        c["object"] += bool(obj)
        c["actor_atomic"] += is_atomic(subj)
        c["object_atomic"] += is_atomic(obj)
        if subj:
            actors.append(subj.replace(" ", ""))
        if USE_NP:
            if subj:
                np_stats(c, "actor", subj, defs)
            if obj:
                np_stats(c, "object", obj, defs)
        has_cond_text = bool(COND_RX.search(text))
        c["cond_in_text"] += has_cond_text
        c["cond_in_ir"] += has_cond_text and bool(ir.get("conds"))
        c["cond_atom_structured"] += sum(1 for x in ir.get("conds", []) if is_atomic(str(x)))
        c["cond_atoms"] += len(ir.get("conds", []))
        t = bool(TIME_RX.search(text))
        c["time_in_text"] += t
        a = bool(AMOUNT_RX.search(text))
        c["amount_in_text"] += a
        q = ksemcheck.quantities(text)
        c["qty_parsed"] += bool(q)
        c["amount_in_ir"] += a and "won" in q
        c["time_in_ir"] += t and any(k in q for k in ("day", "month", "hour", "week", "year", "minute"))
    c["actor_is_defined_term"] = sum(1 for s in actors if s in defs)
    return c


def _init(np_flag):
    global USE_NP
    USE_NP = np_flag


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("build")
    ap.add_argument("--jobs", type=int, default=4)
    ap.add_argument("--np", action="store_true", help="명사구 층(knp, Kiwi 필요) 지표도 잰다")
    a = ap.parse_args()
    global USE_NP
    USE_NP = a.np
    files = sorted(glob.glob(os.path.join(a.build, "sem", "*.jsonl")))
    tot = Counter()
    with Pool(a.jobs, initializer=_init, initargs=(a.np,)) as p:
        for c in p.imap_unordered(scan, files, chunksize=16):
            tot.update(c)
    n = tot["norms"] or 1
    pct = lambda k, d=None: round(tot[k] / (tot[d] if d else n), 4) if (tot[d] if d else n) else None
    norms = {
        "deontic_norms": tot["norms"],
        "actor": pct("actor"), "act": pct("act"), "object": pct("object"),
        "actor_atomic": pct("actor_atomic"), "object_atomic": pct("object_atomic"),
        "actor_is_defined_term": pct("actor_is_defined_term"),
        "cond_in_text": pct("cond_in_text"), "cond_captured_when_in_text": pct("cond_in_ir", "cond_in_text"),
        "cond_atoms_atomic": pct("cond_atom_structured", "cond_atoms"),
        "time_in_text": pct("time_in_text"), "time_captured_when_in_text": pct("time_in_ir", "time_in_text"),
        "amount_in_text": pct("amount_in_text"), "amount_captured_when_in_text": pct("amount_in_ir", "amount_in_text"),
        "multi_reading": pct("multi_reading"),
    }
    if a.np:
        for p_ in ("actor", "object"):
            base = tot[p_] or 1
            ok = tot[f"{p_}_np_ok"] or 1
            norms[f"{p_}_np_parsed"] = round(tot[f"{p_}_np_ok"] / base, 4)
            norms[f"{p_}_np_fail_morph"] = round(tot[f"{p_}_np_fail_morph"] / base, 4)
            norms[f"{p_}_np_fail_grammar"] = round(tot[f"{p_}_np_fail_grammar"] / base, 4)
            norms[f"{p_}_np_multi_reading"] = round(tot[f"{p_}_np_multi"] / ok, 4)
            norms[f"{p_}_head_stable"] = round(tot[f"{p_}_head_stable"] / ok, 4)
            norms[f"{p_}_head_bound_noun"] = round(tot[f"{p_}_head_bound"] / ok, 4)
            norms[f"{p_}_head_is_defined_term"] = round(tot[f"{p_}_head_defined"] / ok, 4)
    conf = {}
    cp = os.path.join(a.build, "conflicts.jsonl")
    if os.path.exists(cp):
        cs = [json.loads(l) for l in open(cp, encoding="utf-8")]
        k = len(cs) or 1
        side_plain = lambda s: not s.get("conds") and not s.get("exempt")
        conf = {
            "candidates": len(cs),
            "grade": dict(Counter(x["grade"] for x in cs)),
            "same_act": round(sum(bool(x.get("same_act")) for x in cs) / k, 4),
            "reading_dependent": round(sum(bool(x.get("reading_dependent")) for x in cs) / k, 4),
            "no_opaque_conditions": round(sum(side_plain(x["a"]) and side_plain(x["b"]) for x in cs) / k, 4),
            "decidable_without_opaque": round(sum(bool(x.get("same_act")) and side_plain(x["a"]) and side_plain(x["b"])
                                                  for x in cs) / k, 4),
        }
    json.dump({"norms": norms, "conflicts": conf}, sys.stdout, ensure_ascii=False, indent=1)
    print()


if __name__ == "__main__":
    main()

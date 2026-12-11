"""검증 세분도 측정. 문장층 결과(sem/*.jsonl)와 충돌 후보(conflicts.jsonl)를 읽어
규범마다 어떤 칸(주체, 행위, 대상, 조건, 시간, 금액)이 구조로 잡혔는지 센다.

실행: python3 ksem/granularity.py BUILD_DIR [--jobs 4] > granularity.json
'원문에 있음'과 'IR에 잡힘'을 나눠 세어, 세분도를 올릴 자리를 숫자로 보여 준다.
"""
import argparse, glob, json, os, re, sys
from collections import Counter
try:
    import orjson as _orjson
    _loads = _orjson.loads
except ImportError:
    _loads = json.loads

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from kmem import Pool  # fork 전 gc.freeze (#180)
import ksemcheck
import fidelity
import knp

DEONTIC = {"OBL", "PROH", "PERM", "NOPOWER"}
TIME_RX = re.compile(r"\d+\s*(?:일|개월|월|년|시간|주)\s*(?:이내|이상|이하|전|후|까지|부터|마다|미만|초과|안에)|"
                     r"(?:지체 없이|즉시|매년|매월|분기마다|반기마다)")
AMOUNT_RX = re.compile(r"\d[\d,]*(?:\.\d+)?\s*(?:억|천만|백만|만)?\s*원|\d+\s*퍼센트|\d+\s*%|\d+\s*배")
COND_RX = re.compile(r"(?:경우|때)(?:에는|에|에도|로서)?\b|(?:하면|이면)\s")
DEF_TERM_RX = re.compile(r"[\"“]([^\"”]{1,30})[\"”](?:\s*(?:이)?란|\s*(?:이)?라\s*한다)")


_ATOMIC_BAD_RX = re.compile(r"[\s(⟦]")


def is_atomic(s):
    """주체·대상이 더 쪼갤 수 없는 낱말 하나인지 (띄어쓰기·괄호·인용 자리표시가 없음)."""
    return bool(s) and not _ATOMIC_BAD_RX.search(s)


USE_NP = False
BOUND = {"자", "것", "곳", "경우", "때", "바"}


def np_stats(c, prefix, text, pending_heads):
    """명사구 층(knp) 지표: 파스 성공, 읽기 수, 핵심 명사가 모든 읽기에서 같은지."""
    r = knp.analyze(text)
    if not r["ok"]:
        c[f"{prefix}_np_fail_{r['why']}"] += 1
        return
    c[f"{prefix}_np_ok"] += 1
    c[f"{prefix}_np_multi"] += len(r["readings"]) > 1
    hs = {tuple(h) for h in r["heads"]}
    c[f"{prefix}_head_stable"] += len(hs) == 1
    allh = {h for sub in r["heads"] for h in sub}
    c[f"{prefix}_head_bound"] += bool(allh) and allh <= BOUND
    pending_heads.append((prefix, [h.replace(" ", "") for h in allh]))


def scan(path):
    c = Counter()
    defs, actors, pending_heads = set(), [], []
    with open(path, "rb") as fh:
        for line in fh:
            d = _loads(line)
            if d.get("_meta"):
                continue
            text = d.get("text", "")
            if "\"" in text or "“" in text:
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
                    np_stats(c, "actor", subj, pending_heads)
                if obj:
                    np_stats(c, "object", obj, pending_heads)
            has_cond_text = bool(COND_RX.search(text))
            c["cond_in_text"] += has_cond_text
            c["cond_in_ir"] += has_cond_text and bool(ir.get("conds"))
            c["cond_atom_structured"] += sum(1 for x in ir.get("conds", []) if is_atomic(str(x)))
            c["cond_atoms"] += len(ir.get("conds", []))
            t = bool(TIME_RX.search(text))
            c["time_in_text"] += t
            a = bool(AMOUNT_RX.search(text))
            c["amount_in_text"] += a
            if t or a:
                q = ksemcheck.quantities(text)
                c["qty_parsed"] += bool(q)
                c["amount_in_ir"] += a and "won" in q
                c["time_in_ir"] += t and any(k in q for k in ("day", "month", "hour", "week", "year", "minute"))
            else:
                q = ksemcheck.quantities(text) if any(ch.isdigit() for ch in text) else {}
                c["qty_parsed"] += bool(q)
    c["actor_is_defined_term"] = sum(1 for s in actors if s in defs)
    if USE_NP and pending_heads:
        for prefix, hs_clean in pending_heads:
            if any(h in defs for h in hs_clean):
                c[f"{prefix}_head_defined"] += 1
    return c


def _init(np_flag):
    global USE_NP
    USE_NP = np_flag


def _scan_worker(path):
    return scan(path), knp.pop_new_templates()


def _fidelity_scan(sp):
    iss = Counter()
    n = 0
    with open(sp, "rb") as fh:
        for line in fh:
            n += 1
            for code in fidelity.fidelity_issues(_loads(line)):
                iss[code] += 1
    return n, iss


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("build")
    ap.add_argument("--jobs", type=int, default=4)
    ap.add_argument("--np", action="store_true", help="명사구 층(knp, Kiwi 필요) 지표도 잰다")
    a = ap.parse_args()
    global USE_NP
    np_avail = bool(a.np and knp.available())
    USE_NP = np_avail
    knp_cache_path = os.path.join(a.build, "sem", "_knp_cache.pkl")
    if np_avail:
        knp.load_disk_cache(knp_cache_path)
    files = sorted(glob.glob(os.path.join(a.build, "sem", "*.jsonl")))
    shard_paths = sorted(glob.glob(os.path.join(a.build, "shards", "norm-*.jsonl")))
    tot = Counter()
    issues, total_n = Counter(), 0
    new_knp_all = {}
    use_pool = a.jobs > 1 and (len(files) > 2 or len(shard_paths) >= 8)
    if use_pool:
        if np_avail:
            knp.kiwi()  # fork 전에 Kiwi 모델을 단 한 번 적재하여 작업자들과 CoW 로 공유
        n_workers = min(a.jobs, max(len(files), len(shard_paths), 1))
        with Pool(n_workers, initializer=_init, initargs=(np_avail,)) as p:
            if files:
                for c, new_knp in p.imap_unordered(_scan_worker, files, chunksize=max(1, min(16, len(files) // n_workers or 1))):
                    tot.update(c)
                    if new_knp:
                        new_knp_all.update(new_knp)
            if shard_paths:
                for n_s, iss_s in p.imap(_fidelity_scan, shard_paths, chunksize=max(1, min(8, len(shard_paths) // n_workers or 1))):
                    total_n += n_s
                    issues.update(iss_s)
    else:
        for f in files:
            tot.update(scan(f))
        if np_avail:
            nk = knp.pop_new_templates()
            if nk:
                new_knp_all.update(nk)
        for sp in shard_paths:
            n_s, iss_s = _fidelity_scan(sp)
            total_n += n_s
            issues.update(iss_s)
    if np_avail and new_knp_all:
        knp.save_disk_cache(knp_cache_path, new_knp_all)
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
    if np_avail:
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
        with open(cp, "rb") as cf:
            cs = [_loads(l) for l in cf]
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
    fid = {}
    if total_n:
        fid = {"norms": total_n, "issues": dict(issues), "ok_rate_lower_bound": round(1 - sum(issues.values()) / total_n, 4)}
    json.dump({"norms": norms, "conflicts": conf, "fidelity": fid}, sys.stdout, ensure_ascii=False, indent=1)
    print()


if __name__ == "__main__":
    main()

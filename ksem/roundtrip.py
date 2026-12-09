"""IR 왕복 검사: 규범 IR → 정형 문장 → 다시 파싱했을 때 같은 IR(검사 칸)이 읽기 가운데 하나로 나오는가.

사람 판단 없이 번역 충실도의 필요조건을 잰다. 원문 표면 대조(fidelity.py)와 달리, 파서가 자기 출력의
뜻을 같은 모양으로 다시 읽는지(파서 ∘ 생성기 = 항등) 본다. 실패한 문장은 정규화 규칙 갱신의 입력이 된다.

실행: python3 ksem/roundtrip.py BUILD_DIR [--limit N]
"""
import glob, json, os, re, sys
from collections import Counter
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import ksem
import ksemcheck as K

ENDING = {"OBL": "여야 한다", "PROH": "여서는 아니 된다", "PERM": "할 수 있다", "NOPOWER": "할 수 없다"}

def josa(word, with_b, without_b):
    b = ksem.batchim(word[-1]) if word else -1
    return with_b if b > 0 else without_b

TAG_RX = re.compile(r"^(SUBJ|NOM|OBJ|DAT|INS|COM|TOP):(.*)$")
TAG_JOSA = {"SUBJ": "NOM", "NOM": "NOM", "OBJ": "OBJ", "DAT": "DAT", "INS": "INS", "COM": "COM", "TOP": "TOP"}

def plain(np):
    """IR 명사구의 묶음 표지 '(A 및 B)', '[(A)]의' 를 걷어낸 표면 문자열."""
    return re.sub(r"[\[\]()]", "", np or "").strip()

def render_arg(a):
    m = TAG_RX.match(a.strip())
    if not m:
        return plain(a)
    t = plain(m.group(2))
    return t + ksem.josa(t, TAG_JOSA[m.group(1)])

def ir_defects(ir):
    """IR 자체의 결함 표지 (생성기와 무관): 내용 없는 조건 조각, 동사 조각이 든 논항, 남은 역할 표지."""
    d = []
    if any(len(re.sub(r"(?:경우|때)$", "", c.strip())) < 2 for c in ir.get("conds", [])):
        d.append("cond_fragment")
    if any(re.search(r"(?:하였|되었|하려는|하는)$", a.split(":", 1)[-1].strip()) for a in ir.get("args", [])):
        d.append("verb_in_arg")
    if any(TAG_RX.match(x or "") for x in (ir.get("subj"), ir.get("obj"))):
        d.append("tag_in_np")
    return d

def generate(ir):
    """정형 문장: [조건에는] 주체는 [부사어] 대상을 동사ENDING. 동사가 '하'로 끝나는 것만 (나머지는 None)."""
    v, mod = (ir.get("verb") or "").strip(), ir.get("mod")
    if mod not in ENDING or not v.endswith("하") or not ir.get("subj"):
        return None
    subj = plain(ir["subj"])
    parts = []
    for c in ir.get("conds", []):
        c = c.strip()
        parts.append(c + ("에는" if re.search(r"(?:경우|때)$", c) else ""))
    parts.append(subj + josa(subj, "은", "는"))
    parts += [render_arg(a) for a in ir.get("args", []) if a and a.strip()]
    if ir.get("obj"):
        o = plain(ir["obj"])
        parts.append(o + josa(o, "을", "를"))
    stem = v[:-1]
    pred = v + ENDING[mod] if mod in ("OBL", "PROH") else stem + ENDING[mod]
    parts.append(pred)
    return " ".join(parts) + "."

def key(ir):
    return (K.norm_np(ir.get("subj")), K.norm_np(ir.get("obj")), K.lemma(ir.get("verb", "")), ir.get("mod"),
            tuple(sorted(K.cond_atom(c)[0] for c in ir.get("conds", []))))

def roundtrip(ir):
    """(상태, 생성문). 상태: skip | ok | mismatch | fail(재파싱 실패)."""
    g = generate(ir)
    if g is None:
        return "skip", None
    res = [r for r in ksem.analyze_text(g) if r.get("ok")]
    if not res:
        return "fail", g
    keys = {key(x) for r in res for x in r.get("ir", [])}
    return ("ok" if key(ir) in keys else "mismatch"), g

def main():
    build = sys.argv[1]
    limit = int(sys.argv[sys.argv.index("--limit") + 1]) if "--limit" in sys.argv else 20000
    st, examples, seen = Counter(), {"mismatch": [], "fail": []}, 0
    for f in sorted(glob.glob(os.path.join(build, "sem", "*.jsonl"))):
        for line in open(f, encoding="utf-8"):
            r = json.loads(line)
            if r.get("_meta") or not r.get("ok") or r.get("mod") not in ENDING or r.get("role") != "main":
                continue
            s, g = roundtrip(r["ir"][0])
            st[s] += 1
            if s != "skip":
                for d in ir_defects(r["ir"][0]):
                    st[f"{s}+{d}"] += 1
            if s in examples and len(examples[s]) < 15:
                examples[s].append({"text": r["text"][:160], "gen": g})
            seen += 1
            if seen >= limit:
                break
        if seen >= limit:
            break
    tried = st["ok"] + st["mismatch"] + st["fail"]
    print(json.dumps({"counts": dict(st), "roundtrip_rate": round(st["ok"] / tried, 4) if tried else None,
                      "examples": examples}, ensure_ascii=False, indent=1))

if __name__ == "__main__":
    main()

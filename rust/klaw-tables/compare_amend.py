#!/usr/bin/env python3
"""klaw-tables amend 대조기: 파이썬 kamend_impact.run 과 `klaw-tables amend` 출력을 바이트 단위로 견준다.

쓰임:
  python3 compare_amend.py WORK --raw DIR [--raw DIR ...] | --files LIST.txt | --laws LAWS.jsonl  [--no-lean] [--jobs N]
  python3 compare_amend.py WORK --synth N [--seed S]      # 합성 법령 묶음 N 개 (모든 갈래)

견주는 것: amend_impact.jsonl (줄마다 값과 바이트), lean/KLawC/AmendImpact.lean (바이트), 돌려준 값
(len(ais), json.dumps(ast) 바이트, amods). cases=N mismatches=M 을 찍고 어긋나면 1 로 끝난다.
파이썬은 python3 (-I 아님).
"""
import argparse, contextlib, io, json, os, random, subprocess, sys, time

def _ws_bin(name, crate_dir=None):
    exe = name + (".exe" if os.name == "nt" else "")
    ws = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "target", "release", exe)
    if os.path.isfile(ws):
        return ws
    cd = crate_dir or os.path.dirname(os.path.abspath(__file__))
    cr = os.path.join(cd, "target", "release", exe)
    return cr if os.path.isfile(cr) else ws


HERE = os.path.dirname(os.path.abspath(__file__))
WT = os.path.abspath(os.path.join(HERE, "..", ".."))
sys.path.insert(0, os.path.join(WT, "ksem"))
sys.path.insert(0, HERE)
import klawc  # noqa: E402
import kamend_impact  # noqa: E402
from compare import build_laws, compare_dirs, first_diff  # noqa: E402

BIN = _ws_bin("klaw-tables")


def run_py(laws, out, lean):
    wif = klawc.write_if_changed if lean else None
    ais, ast, amods = kamend_impact.run(laws, out, wif)
    return len(ais), json.dumps(ast, ensure_ascii=False), list(amods), ast


def run_rs(laws_jsonl, out, lean, binary=BIN, jobs=0):
    cmd = [binary, "amend", "--laws", laws_jsonl, "--out", out] + ([] if lean else ["--no-lean"])
    if jobs:
        cmd += ["--jobs", str(jobs)]
    r = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    if r.returncode != 0:
        return None, r.stderr
    s = json.loads(r.stdout)
    return (s["ais"], json.dumps(s["ast"], ensure_ascii=False), s["amods"], s["ast"]), None


def compare_once(laws, work, lean=True, jobs=0, verbose=True):
    """→ (cases, mismatches, 파이썬 ast)."""
    os.makedirs(work, exist_ok=True)
    lj = os.path.join(work, "laws.jsonl")
    with open(lj, "w", encoding="utf-8") as f:
        for l in laws:
            f.write(json.dumps(l, ensure_ascii=False) + "\n")
    outs = {}
    for side in ("py", "rs"):
        out = os.path.join(work, side)
        subprocess.run(["rm", "-rf", out], check=True)
        os.makedirs(out)
        outs[side] = out
    err_py = err_rs = None
    try:
        with contextlib.redirect_stdout(io.StringIO()):
            rp = run_py(laws, outs["py"], lean)
    except ValueError as e:
        rp, err_py = None, f"ValueError: {e}"
    rr, err_rs = run_rs(lj, outs["rs"], lean, jobs=jobs)
    if rp is None or rr is None:
        # 둘 다 ValueError 로 멈추면 같은 것으로 센다
        same = rp is None and rr is None and err_rs.startswith("ValueError")
        if verbose and not same:
            print(f"  오류: py {err_py!r:.200} / rs {err_rs!r:.300}")
        return 1, 0 if same else 1, None
    cases, mism = compare_dirs(outs["py"], outs["rs"])
    for k, name in enumerate(("len(ais)", "json.dumps(ast)", "amods")):
        cases += 1
        if rp[k] != rr[k]:
            mism += 1
            if verbose:
                d = first_diff(rp[3], rr[3]) if k == 1 else None
                print(f"  {name} 다름: {d or (str(rp[k])[:200] + ' / ' + str(rr[k])[:200])}")
    return cases, mism, rp[3]


# ---- 합성 입력 ----

NAT_NAMES = ["소득세법", "소득세법시행령", "조세특례제한법", "법인세법", "상속세및증여세법시행령", "부가가치세법",
             "소 득세법", "조세특례제한법시행규칙", "국세기본법"]
LOC_NAMES = ["지방세특례제한법", "지방세법", "지방 세법", "지방세기본법"]
TITLES = [None, "", "세액공제", "월세액에 대한 세액공제", "월세액에 대한 개인지방소득세 세액공제", "감면",
          "농지대토에 대한 양도소득세 감면", "농지대토에 대한 양도소득분 개인지방소득세 감면", "정의", "등 및"]
MONEY = ["100만원", "1,000만원", "10만원", "1천만원", "3억2천5백만원", "1억원", "１００만원", "100원", "50만 원", "1.5원",
         "5천원", "500만원", "5백만원"]
RATES = ["100분의 10", "100분의 15", "1,000분의 12", "10퍼센트", "15%", "100분의 1.5", "0분의 1", "1천분의 5",
         "100 분의 10", "15％"]
FILL = ["한도", "이하", "초과", "기준", "을 초과하는 경우에는 그 초과하는 금액은 없는 것으로", "이내의 금액", "을 공제한다", "의 금액",
        "3명", "2020년", "「소득세법」 제5조의2제1항", "「조세특례제한법」 제1조", "「소득세법」 제2조", "「소득세법」 제5조",
        "제3조", "　", "\x1c", " ", "다만, "]
CODES = [1000, 2000, 2001, 5000, 5002, 7000]
MOK = "가나다라마바사아자차카타파하"


def rtext(rng, vals):
    parts = []
    for _ in range(rng.randint(0, 4)):
        parts.append(rng.choice(FILL))
        if rng.random() < 0.6:
            parts.append(rng.choice(vals))
    return " ".join(parts)


def rlaw(rng, name, k, vals, nat):
    arts = []
    for code in rng.sample(CODES, rng.randint(1, len(CODES))) + ([rng.choice(CODES)] if rng.random() < 0.1 else []):
        paras = []
        for no in range(1, rng.randint(1, 3) + 1):
            items = []
            for ino in range(1, rng.randint(0, 2) + 1):
                subs = [{"no": s, "text": rtext(rng, vals)} for s in range(1, rng.randint(0, 2) + 1)]
                items.append({"no": ino if rng.random() < 0.9 else 1002, "text": rtext(rng, vals), "subs": subs})
            paras.append({"no": no, "text": rtext(rng, vals), "deleted": rng.random() < 0.05, "items": items})
        art = {"code": code, "title": rng.choice(TITLES), "text": f"제{code // 1000}조 " + rtext(rng, vals),
               "deleted": rng.random() < 0.07, "paras": paras}
        arts.append(art)
    law = {"id": rng.choice([f"L{k}", f"L{k}", k, "dup"]), "name": name, "context": rng.random() < 0.05,
           "effective": "20240101", "articles": arts, "amendment": ""}
    if nat:
        law["amendment"] = ramend(rng, vals)
    return law


def rloc(rng):
    r = rng.random()
    if r < 0.6:
        code = rng.choice(CODES)
        s = f"제{code // 1000}조" + (f"의{code % 1000}" if code % 1000 else "")
    elif r < 0.75:
        s = "같은 조" + (" 같은 항" if rng.random() < 0.3 else "")
    elif r < 0.85:
        s = "같은 항"
    elif r < 0.92:
        s = "같은 호"
    else:
        s = "같은조"
    if rng.random() < 0.6:
        s += f"{rng.choice(['', ' '])}제{rng.randint(1, 3)}항"
    if rng.random() < 0.3:
        s += f"제{rng.randint(1, 2)}호" + ("의2" if rng.random() < 0.2 else "")
    if rng.random() < 0.2:
        s += f" {rng.choice(MOK[:4])}목"
    if rng.random() < 0.15:
        s += " " + rng.choice(["전단", "후단", "본문", "단서"])
    return s


def rq(rng, v):
    q = rng.choice(['"', "“"])
    return q + v + ("”" if q == "“" and rng.random() < 0.8 else '"')


def ramend(rng, vals):
    out = []
    for _ in range(rng.randint(0, 6)):
        r = rng.random()
        loc = rloc(rng)
        end = rng.choice(["한다", "하고", "하며"])
        if r < 0.6:
            old, new = rng.choice(vals + ["다음", "1억원 이하", "제3조", "10만원과 20만원"]), rng.choice(vals + ["그 밖의", "5천만원 및 1억원"])
            out.append(f"{loc} {rng.choice(['중 ', '', '중'])}{rq(rng, old)}{rng.choice(['을', '를'])} {rq(rng, new)}{rng.choice(['으로', '로'])} {end}.")
        elif r < 0.7:
            out.append(f"{loc}{rng.choice(['을', '를'])} 삭제{end}.")
        elif r < 0.78:
            out.append(f"{loc}{rng.choice(['을', '를'])} 다음과 같이 신설{end}. 내용")
        elif r < 0.88:
            out.append(f"{loc} 각 호 외의 부분 중 {rq(rng, rng.choice(vals))}을 {rq(rng, rng.choice(vals))}으로 한다.")
        else:
            out.append(f"{rq(rng, rng.choice(vals))}를 {rq(rng, rng.choice(vals))}로 한다.")
    return rng.choice(["\n", " ", ". "]).join(out)


def synth(rng):
    vals = rng.sample(MONEY, 4) + rng.sample(RATES, 3)
    laws = []
    for k in range(rng.randint(1, 3)):
        laws.append(rlaw(rng, rng.choice(NAT_NAMES), k, vals, True))
    for k in range(rng.randint(0, 3)):
        laws.append(rlaw(rng, rng.choice(LOC_NAMES), 10 + k, vals, False))
    # 지방 값이 국세 새 값·옛 값과 대응하도록 맞춘 짝 (follows/stale/mismatch_other, 짝 없음, 여러 짝)
    for _ in range(rng.randint(0, 4)):
        targeted(rng, laws)
    rng.shuffle(laws)
    return laws


PAIRS = [("100만원", "200만원", "20만원", "10만원"), ("1천만원", "2천만원", "200만원", "1천만원"),
         ("100분의 10", "100분의 20", "100분의 20", "100분의 10"), ("15%", "20%", "100분의 2", "100분의 15"),
         ("5천원", "1만원", "1천원", "500원")]


def targeted(rng, laws):
    old, new, follow, stale = rng.choice(PAIRS)
    nats = [l for l in laws if kamend_impact.is_national(l["name"].replace(" ", ""))]
    if not nats:
        return
    nat = rng.choice(nats)
    code = rng.choice(CODES) + rng.choice([0, 0, 100000])
    title = rng.choice(["월세액에 대한 세액공제", "월세액 세액공제", None, "특례 " + str(rng.randint(0, 3))])
    hint = rng.choice(["한도는 ", "", "이하인 ", "기준 "])
    para_no = rng.choice([1, 2])
    nat["articles"] = [a for a in nat["articles"] if a["code"] != code]
    nat["articles"].append({"code": code, "title": title, "text": f"제{code // 1000}조 " + rng.choice(["", hint + new]),
                            "deleted": False, "paras": [{"no": para_no, "text": hint + new + rng.choice(["", "", " " + new, " 또는 " + old]),
                                                         "deleted": False, "items": []}]})
    loc = f"제{code // 1000}조" + (f"의{code % 1000}" if code % 1000 else "") + rng.choice([f"제{para_no}항", "", "제3항"])
    nat["amendment"] += f" {loc} 중 “{old}”를 “{new}”로 한다."
    locs = [l for l in laws if l["name"].replace(" ", "") in kamend_impact.LOCAL]
    if not locs:
        laws.append(rlaw(rng, rng.choice(LOC_NAMES[:2]), 20 + len(laws), [follow], False))
        locs = laws[-1:]
    for _ in range(rng.choice([1, 1, 1, 2, 0])):
        loc_law = rng.choice(locs)
        lcode = rng.choice([97000, 98001, code])
        lt = rng.choice([title, title, "월세액에 대한 개인지방소득세 세액공제", None])
        cite = rng.choice(["", f"「{rng.choice(['소득세법', '조세특례제한법'])}」 제{code // 1000}조" + (f"의{code % 1000}" if code % 1000 else "") + " "])
        v = rng.choice([follow, stale, "300만원", new])
        loc_law["articles"] = [a for a in loc_law["articles"] if a["code"] != lcode]
        loc_law["articles"].append({"code": lcode, "title": lt, "text": f"제{lcode // 1000}조 {cite}",
                                    "deleted": False, "paras": [{"no": rng.choice([para_no, 1, 3]),
                                                                 "text": cite + hint + v + rng.choice(["", "", " " + v, " 및 " + stale]),
                                                                 "deleted": False, "items": []}]})


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("work")
    ap.add_argument("--files")
    ap.add_argument("--raw", action="append", default=[])
    ap.add_argument("--laws")
    ap.add_argument("--synth", type=int, default=0)
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--no-lean", action="store_true")
    ap.add_argument("--jobs", type=int, default=0)
    a = ap.parse_args()
    if a.synth:
        rng = random.Random(a.seed)
        cases = mism = 0
        hit = {}
        for n in range(a.synth):
            laws = synth(rng)
            c, m, ast = compare_once(laws, a.work, lean=not a.no_lean and n % 2 == 0, verbose=mism < 5)
            if m and mism < 5:
                print(f"  합성 {n} 어긋남 (입력 {a.work}/laws.jsonl)")
                if mism == 0:
                    subprocess.run(["cp", os.path.join(a.work, "laws.jsonl"), os.path.join(a.work, "first_bad.jsonl")])
            cases += c
            mism += m
            if ast:
                for k, v in list(ast["classifications"].items()) + list(ast["reasons"].items()):
                    hit[k] = hit.get(k, 0) + v
                for d in ast["laws"].values():
                    for k, v in d.items():
                        if k.startswith("unparsed_"):
                            hit[k] = hit.get(k, 0) + v
        print("갈래:", json.dumps(dict(sorted(hit.items())), ensure_ascii=False))
        print(f"cases={cases} mismatches={mism}")
        sys.exit(1 if mism else 0)
    if a.laws:
        laws = [json.loads(l) for l in open(a.laws, encoding="utf-8") if l.strip()]
    else:
        files = []
        if a.files:
            files += [l.strip() for l in open(a.files) if l.strip()]
        for d in a.raw:
            for dp, _, fs in os.walk(d):
                files += [os.path.join(dp, f) for f in sorted(fs) if f.endswith(".xml")]
        t0 = time.time()
        laws = build_laws(files, a.work).laws
        print(f"법령 {len(laws)}개 ({time.time() - t0:.1f}초)")
    t0 = time.time()
    cases, mism, ast = compare_once(laws, a.work, lean=not a.no_lean, jobs=a.jobs)
    print(f"{time.time() - t0:.2f}초")
    if ast:
        print("ast:", json.dumps({k: ast[k] for k in ("classifications", "reasons", "numeric_replacements")}, ensure_ascii=False))
    print(f"cases={cases} mismatches={mism}")
    sys.exit(1 if mism else 0)


if __name__ == "__main__":
    main()

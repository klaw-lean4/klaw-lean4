"""6단계 — 백엔드: IR → 규범 → 분할·버킷 → z3(병렬, 증분) → Lean 재검증.

복잡도 설계
  * 규범 추출·정규화: O(N)
  * 분할(관할/범위): 같은 '범위'(법령 가족 = 법률+시행령+시행규칙, 또는 전역 주체) 안에서만 비교 → 서로 다른 범위는 독립
  * 의존 그래프 연결요소: union-find O(E·α(N))  (통계 + 증분 재검사 단위)
  * 버킷: (범위, 주체, 행위 원자) 해시 → 같은 버킷 안의 '대립 양상' 쌍만 생성. 비용 Σ|F_b|·|O∪P_b|
  * z3: 버킷 하나 = z3 프로세스 하나, 쌍마다 push/pop (증분). 버킷들은 독립 → 스레드 풀 병렬(코어 수)
  * Lean: z3를 믿지 않고 결과를 재검증. 원자 k ≤ KMAX 인 쌍만 (2^k 전수) — 넘으면 'Lean 미검증'으로 집계

분류
  확정 모순(DEFINITE)  한쪽이 적용되면 다른 쪽도 반드시 적용되는데 양상이 대립 (요건 함의)
  잠재 모순(POTENTIAL) 두 요건이 동시에 참인 해석이 존재 (요건 문구의 의미를 정하지 않았으므로 '가능')
  무모순(CONSISTENT)   두 요건이 동시에 참일 수 없음
  위계 충돌            위 둘 중 법 위계가 다른 쌍 → 하위법 위반 후보 (상위법 우선으로 '해소'되지만 그 자체가 결함 후보)
  해소됨               '…에도 불구하고'로 명시된 특별규정 관계, 같은 문장의 본문–단서(예외 구조)
"""
import collections, concurrent.futures as cf, json, os, re, shutil, subprocess, sys, time

# 헌법기관 규칙은 ksem/ksemcheck.py LEVEL 과 같은 3(총리령·부령과 같은 칸)으로 둔다 (#105).
# 원문(헌법 제108조·제113조제2항·제64조제1항 등)은 '법률에 저촉되지 아니하는 범위'까지만 정하므로 법률 아래라는 점만 확정이다.
# 대통령령과의 상하는 원문이 정하지 않는다. 두 구현이 어긋나지 않게 tests/test_regressions.py 가 같음을 단언한다.
LEVEL = {"헌법": 0, "법률": 1, "대통령령": 2, "총리령": 3, "대법원규칙": 3, "국회규칙": 3, "헌법재판소규칙": 3,
         "중앙선거관리위원회규칙": 3, "감사원규칙": 3}
DEON = {"OBLIGE": "O", "DIRECTIVE": "O", "DUTY_NOUN": "O", "PROHIBIT": "F", "CANNOT": "F", "PERMIT": "P"}
OPP = {("O", "F"), ("F", "O"), ("P", "F"), ("F", "P")}
KMAX = 12
Z3_BIN = shutil.which("z3") or "z3"  # pip z3-solver 패키지가 z3 CLI 실행파일을 동봉함

# 양상 어미를 떼어 '행위 어간'만 남긴다
STRIP = [
    r"(?:하여야|해야)\s?한다$", r"(?:여야|어야|아야|야)\s?한다$",
    r"(?:하여서는|해서는)\s?(?:아니|안)\s?된다$", r"(?:여서는|어서는|아서는|서는)\s?(?:아니|안)\s?된다$",
    r"지\s?(?:못한다|아니하여야\s?한다)$", r"(?:할|을|를|ㄹ)?\s?수\s?(?:있다|없다)$",
    r"(?:의무|책임)(?:가|이|를|을)\s?(?:있다|진다|지닌다|부담한다)$", r"한다$", r"다$",
]
STRIP_RE = [re.compile(p) for p in STRIP]
GLOBAL_SUBJ = re.compile(r"^(?:누구든지|[가-힣]+부장관|[가-힣]+처장|[가-힣]+청장|[가-힣]+위원장|대통령|국무총리|국가|지방자치단체(?:의\s?장)?|국가와\s?지방자치단체)$")


def level_of(kind):
    if kind in LEVEL:
        return LEVEL[kind]
    if kind.endswith("부령"):
        return 3
    return 4


def family(name):
    return re.sub(r"\s?(?:시행령|시행규칙)$", "", name or "")


def last_syllable_drop_rieul(s):
    """'신고할' → '신고하' (받침 ㄹ 제거)."""
    if not s:
        return s
    c = ord(s[-1]) - 0xAC00
    if 0 <= c < 11172 and c % 28 == 8:  # 종성 ㄹ
        return s[:-1] + chr(0xAC00 + c - 8)
    return s


def action_stem(core, subject):
    t = core.strip().rstrip(".")
    if subject and t.startswith(subject):
        t = t[len(subject):]
    elif subject:
        t = t.replace(subject, "", 1)
    for rx in STRIP_RE:
        t2 = rx.sub("", t).strip()
        if t2 != t.strip():
            t = t2
            break
    t = re.sub(r"\s+", "", t)
    t = re.sub(r"\(…\)", "", t)
    t = t.rstrip("을를")
    return last_syllable_drop_rieul(t)


def subj_norm(s):
    if not s:
        return "*"
    return re.sub(r"(?:은|는)$", "", re.sub(r"\s+", "", s))


def cond_atoms(prefixes, atoms, unit=""):
    ids = []
    for p in prefixes:
        if p["kind"] in ("COND", "SCOPE"):
            k = re.sub(r"\s+", "", p["text"])
            if re.search(r"다음각(?:호|목)|각호의|각목의|이경우|제\d+항|같은항|이조", k):
                k += "@" + unit  # 지시 대상이 단위마다 다른 요건(나열·상대참조)은 단위 지역 원자
            if k not in atoms:
                atoms[k] = len(atoms)
            ids.append(atoms[k])
    return ids


def extract_norms(laws, irs):
    """IR → 규범 목록. 본문–단서는 예외 구조로 묶는다: 본문 요건 ∧ ¬단서 요건."""
    atoms = {}
    norms = []
    for r in irs:
        if r.get("status") != "ok" or r.get("kind") != "CLAUSE":
            continue
        law = laws.get(r["law"], {})
        fam = family(law.get("이름", r["law"]))
        lvl = level_of(law.get("법종", ""))
        for si, s in enumerate(r["sentences"]):
            m = s["main"]
            main_c = cond_atoms(m["prefixes"], atoms, r["id"])
            exc = []  # 단서 요건(본문 적용 배제)
            for p in s["provisos"]:
                pc = cond_atoms(p["prefixes"], atoms, r["id"])
                if pc:
                    exc.append(pc)
                d = DEON.get(p["modality"])
                if d:
                    subj = p.get("subject") or m.get("subject")
                    norms.append(dict(unit=r["id"], law=r["law"], fam=fam, level=lvl, deon=d, subj=subj_norm(subj),
                                      act=action_stem(p["core"], p.get("subject")), pos=list(main_c + pc), neg=[],
                                      text=p["core"][:140], part="단서", sent=si))
            d = DEON.get(m["modality"])
            if d:
                norms.append(dict(unit=r["id"], law=r["law"], fam=fam, level=lvl, deon=d, subj=subj_norm(m.get("subject")),
                                  act=action_stem(m["core"], m.get("subject")), pos=list(main_c), neg=exc,
                                  text=m["core"][:140], part="본문", sent=si))
    return norms, atoms


class UF:
    def __init__(self):
        self.p = {}

    def find(self, x):
        p = self.p
        p.setdefault(x, x)
        while p[x] != x:
            p[x] = p[p[x]]
            x = p[x]
        return x

    def union(self, a, b):
        ra, rb = self.find(a), self.find(b)
        if ra != rb:
            self.p[ra] = rb


def smt_cond(n):
    parts = [f"a{i}" for i in n["pos"]]
    for grp in n["neg"]:
        g = " ".join(f"a{i}" for i in grp)
        parts.append(f"(not (and {g}))" if len(grp) > 1 else f"(not {g})")
    if not parts:
        return "true"
    return parts[0] if len(parts) == 1 else "(and " + " ".join(parts) + ")"


def atoms_of(n):
    s = set(n["pos"])
    for g in n["neg"]:
        s.update(g)
    return s


def run_bucket(pairs, norms):
    """한 버킷의 쌍들을 z3 한 프로세스에서 push/pop으로 증분 판정."""
    used = set()
    for a, b in pairs:
        used |= atoms_of(norms[a]) | atoms_of(norms[b])
    lines = ["(set-option :produce-models true)"] + [f"(declare-const a{i} Bool)" for i in sorted(used)]
    for a, b in pairs:
        ca, cb = smt_cond(norms[a]), smt_cond(norms[b])
        vs = " ".join(f"a{i}" for i in sorted(atoms_of(norms[a]) | atoms_of(norms[b]))) or "true"
        lines += ["(push)", f"(assert {ca})", f"(assert {cb})", "(check-sat)", f"(get-value ({vs}))", "(pop)",
                  "(push)", f"(assert {ca})", f"(assert (not {cb}))", "(check-sat)", "(pop)",
                  "(push)", f"(assert {cb})", f"(assert (not {ca}))", "(check-sat)", "(pop)"]
    try:
        proc = subprocess.run([Z3_BIN, "-in", "-T:60"], input="\n".join(lines), capture_output=True, text=True)
    except FileNotFoundError as e:
        raise SystemExit(f"z3 CLI를 찾을 수 없습니다 ({Z3_BIN}) — 'pip install z3-solver'(z3 실행파일 동봉)로 설치한 뒤 다시 실행하세요.") from e
    if proc.returncode != 0 or proc.stderr.strip():
        raise RuntimeError(f"z3 비정상 종료 (rc={proc.returncode}) — 스트림 신뢰 불가: {proc.stderr.strip()[:300] or 'stderr 없음'}")
    out = proc.stdout
    res, i = [], 0
    # 순서대로 소비: sat/unsat, 모델 값들(첫 질의가 sat일 때만), sat/unsat, sat/unsat
    stream = list(re.finditer(r"\b(unsat|sat|unknown)\b|\((a\d+) (true|false)\)|\(\(true true\)\)", out))
    n_status = sum(1 for m in stream if m.group(1))
    if n_status != 3 * len(pairs):
        raise RuntimeError(f"z3 스트림 손상: 상태 토큰 {n_status}개, 기대 {3 * len(pairs)}개 — 쌍당 3회 check-sat 필수")
    k = 0

    def next_status():
        nonlocal k
        while k < len(stream) and not stream[k].group(1):
            k += 1
        s = stream[k].group(1) if k < len(stream) else "unknown"
        k += 1
        return s

    for a, b in pairs:
        s1 = next_status()
        model = []
        while k < len(stream) and not stream[k].group(1):
            g = stream[k]
            if g.group(2) and g.group(3) == "true":
                model.append(int(g.group(2)[1:]))
            k += 1
        s2 = next_status()  # a ∧ ¬b
        s3 = next_status()  # b ∧ ¬a
        # impl_ab: a 요건 ⇒ b 요건 (a ∧ ¬b 불가능), impl_ba 반대
        res.append((a, b, s1, model, (s2 == "unsat", s3 == "unsat")))
    return res


def lean_fml(n):
    parts = [f"(.atom {i})" for i in n["pos"]]
    for grp in n["neg"]:
        inner = None
        for i in grp:
            inner = f"(.atom {i})" if inner is None else f"(.conj {inner} (.atom {i}))"
        parts.append(f"(.neg {inner})")
    if not parts:
        return ".tt"
    f = parts[0]
    for p in parts[1:]:
        f = f"(.conj {f} {p})"
    return f


def lean_norm(n, key):
    return f"{{ key := {key}, deon := .{n['deon']}, cond := {lean_fml(n)}, level := {n['level']} }}"


def emit_lean(results, norms, keys, outdir, shard=1500):
    os.makedirs(outdir, exist_ok=True)
    for f in os.listdir(outdir):
        if f.endswith(".lean"):
            os.remove(os.path.join(outdir, f))
    thms = []
    skipped = 0
    for idx, (a, b, s1, model, (iab, iba)) in enumerate(results):
        na, nb = norms[a], norms[b]
        xs = sorted(atoms_of(na) | atoms_of(nb))
        if len(xs) > KMAX:
            skipped += 1
            continue
        k = keys[(na["fam_key"], na["subj"], na["act"])]
        A, B = lean_norm(na, k), lean_norm(nb, k)
        name = f"p{idx}"
        if s1 == "sat":
            thms.append(f"-- {na['unit']} ↔ {nb['unit']}\ntheorem {name}_conflict : conflictAt {model} {A} {B} = true := by decide")
            if iab:
                thms.append(f"theorem {name}_ab : definiteOn {xs} {A} {B} = true := by decide")
            if iba:
                thms.append(f"theorem {name}_ba : definiteOn {xs} {B} {A} = true := by decide")
        elif s1 == "unsat":
            thms.append(f"-- {na['unit']} ↔ {nb['unit']}\ntheorem {name}_consistent : consistentOn {xs} {A} {B} = true := by decide")
        else:
            skipped += 1  # z3 미결정(unknown) — 미검증으로 계상
    files = []
    for i in range(0, len(thms), shard):
        fn = os.path.join(outdir, f"Shard{i // shard:04d}.lean")
        with open(fn, "w", encoding="utf-8") as f:
            f.write("import Klaw.Core\nopen Klaw\nset_option maxRecDepth 100000\n\n" + "\n\n".join(thms[i:i + shard]) + "\n")
        files.append(fn)
    return len(thms), skipped, files


def main(build_dir, lean_dir, workers=None):
    if not shutil.which("z3"):
        raise SystemExit("z3 CLI를 찾을 수 없습니다 — 'pip install z3-solver'(z3 실행파일 동봉)로 설치한 뒤 다시 실행하세요.")
    t0 = time.time()
    laws = json.load(open(os.path.join(build_dir, "laws.json"), encoding="utf-8"))
    irs = [json.loads(l) for l in open(os.path.join(build_dir, "ir.jsonl"), encoding="utf-8")]
    norms, atoms = extract_norms(laws, irs)
    # 범위: 전역 주체면 전국 단일 범위, 아니면 법령 가족 범위
    for n in norms:
        n["fam_key"] = "전역" if GLOBAL_SUBJ.match(n["subj"]) else n["fam"]
    # 연결요소(통계·증분 단위): 같은 법령 가족 + 참조 간선
    uf = UF()
    for n in norms:
        uf.union(n["unit"].split(":")[0], "fam:" + n["fam"])
    # 특별규정('…에도 불구하고') 간선: (단위 조) → (대상 법령, 조)
    overrides = set()
    for r in irs:
        if r.get("status") != "ok":
            continue
        for s in r.get("sentences", []):
            for c in [s["main"]] + s["provisos"]:
                for p in c.get("prefixes", []):
                    if p["kind"] == "OVERRIDE":
                        for m in re.finditer(r"제\s?(\d+)\s?조(?:의\s?(\d+))?", p["text"]):
                            jo = m.group(1) + (f"-{m.group(2)}" if m.group(2) else "")
                            overrides.add((r["id"].split(":")[0] + ":" + r["id"].split(":")[1], jo))
    # 버킷
    buckets = collections.defaultdict(list)
    for i, n in enumerate(norms):
        if n["act"]:
            if re.search(r"다음각(?:호|목)|각호의|각목의", n["act"]):
                n["act"] = n["act"] + "@" + n["unit"]  # 나열 내용이 다르므로 단위 밖과 비교하지 않음
            buckets[(n["fam_key"], n["subj"], n["act"])].append(i)
    keys = {k: j for j, k in enumerate(buckets)}
    pairs_by_bucket, resolved = {}, collections.Counter()
    naive = len(norms) * (len(norms) - 1) // 2
    for k, ids in buckets.items():
        if len(ids) < 2:
            continue
        ps = []
        for x in range(len(ids)):
            for y in range(x + 1, len(ids)):
                a, b = norms[ids[x]], norms[ids[y]]
                if (a["deon"], b["deon"]) not in OPP:
                    continue
                if a["unit"] == b["unit"] and a["sent"] == b["sent"]:
                    resolved["본문–단서 예외 구조"] += 1; continue
                art_a = ":".join(a["unit"].split(":")[:2]); art_b = ":".join(b["unit"].split(":")[:2])
                if (art_a, art_b.split(":")[1]) in overrides and art_a.split(":")[0] == art_b.split(":")[0] or \
                   (art_b, art_a.split(":")[1]) in overrides and art_a.split(":")[0] == art_b.split(":")[0]:
                    resolved["특별규정(…에도 불구하고)"] += 1; continue
                ps.append((ids[x], ids[y]))
        if ps:
            pairs_by_bucket[k] = ps
    npairs = sum(len(v) for v in pairs_by_bucket.values())
    t1 = time.time()
    # 병렬 z3: 큰 버킷부터 (LPT)
    order = sorted(pairs_by_bucket.items(), key=lambda kv: -len(kv[1]))
    results = []
    workers = workers or os.cpu_count()
    with cf.ThreadPoolExecutor(max_workers=workers) as ex:
        for res in ex.map(lambda kv: run_bucket(kv[1], norms), order):
            results += res
    t2 = time.time()
    lean_n, lean_skip, files = emit_lean(results, norms, keys, os.path.join(lean_dir, "Klaw", "Gen"))
    # Lean 빌드 (재검증)
    lake = subprocess.run(["bash", "-lc", f'export PATH="$(dirname $(elan which lean)):$PATH"; cd "{lean_dir}" && lake build 2>&1 | tail -5'],
                          capture_output=True, text=True)
    t3 = time.time()
    cls = collections.Counter()
    findings = []
    for a, b, s1, model, (iab, iba) in results:
        na, nb = norms[a], norms[b]
        if s1 == "unsat":
            cls["무모순(요건 배타)"] += 1; continue
        if s1 != "sat":
            cls["판정 불가(시간 초과)"] += 1; continue
        if iab and iba:
            kind = "확정 모순"            # 요건이 동치(둘 다 무조건 포함) — 어느 쪽도 더 특별하지 않음
        elif iab or iba:
            kind = "해소: 특별·일반 관계"  # 한쪽 요건이 다른 쪽을 엄격히 포함 → 특별규정 우선(묵시적)
        else:
            kind = "잠재 모순"            # 요건이 겹칠 수 있으나 포함 관계 없음
        hier = na["level"] != nb["level"]
        cls[kind + (" · 위계 충돌" if hier else "")] += 1
        findings.append({"kind": kind, "hierarchy": hier, "a": na["unit"], "b": nb["unit"],
                         "a_deon": na["deon"], "b_deon": nb["deon"], "subject": na["subj"], "action": na["act"],
                         "a_text": na["text"], "b_text": nb["text"], "witness_true_atoms": model})
    atom_names = {v: k for k, v in atoms.items()}
    with open(os.path.join(build_dir, "findings.jsonl"), "w", encoding="utf-8") as f:
        for x in findings:
            x["witness"] = [atom_names[i] for i in x["witness_true_atoms"]]
            f.write(json.dumps(x, ensure_ascii=False) + "\n")
    sizes = sorted((len(v) for v in buckets.values()), reverse=True)
    deon = collections.Counter(n["deon"] for n in norms)
    rep = []
    w = rep.append
    w("# 백엔드 리포트 (모순 검사)\n")
    w(f"- 규범 {len(norms):,}개 (의무 {deon['O']:,}, 금지 {deon['F']:,}, 허용 {deon['P']:,}), 요건 원자 {len(atoms):,}개")
    w(f"- 순진한 전체 쌍 {naive:,} → 버킷 {len(buckets):,}개(최대 {sizes[0] if sizes else 0}개, 2개 이상 {sum(1 for s in sizes if s > 1):,}개) "
      f"→ 대립 양상 후보 쌍 {npairs:,} (축소율 {naive / max(npairs, 1):,.0f}배)")
    w(f"- 사전 해소: " + ", ".join(f"{k} {v:,}" for k, v in resolved.items()))
    w(f"- z3: 버킷 {len(pairs_by_bucket):,}개를 {workers}개 스레드로 병렬, 쌍마다 질의 3회(push/pop) — {t2 - t1:.1f}s")
    w(f"- Lean 재검증: 정리 {lean_n:,}개, 미검증 {lean_skip:,}쌍({KMAX}개 원자 초과 또는 z3 미결정), 파일 {len(files)}개 — {t3 - t2:.1f}s")
    w("```\n" + lake.stdout.strip() + "\n```")
    w("\n## 판정\n")
    w("| 분류 | 쌍 |\n|---|---:|")
    for k, v in cls.most_common():
        w(f"| {k} | {v:,} |")
    w("\n'잠재 모순' = 요건 문구의 의미를 정하지 않은 상태에서 두 요건이 동시에 참일 수 있음 (문장 안쪽 분해 전이라 과대 검출).")
    w("'확정 모순' = 두 요건이 서로를 함의(동치, 둘 다 무조건 포함)하고 양상이 대립 — 특별·일반으로도 해소 불가.")
    w("'해소: 특별·일반 관계' = 한쪽 요건이 다른 쪽을 엄격히 포함 → 더 특별한 규정이 우선(묵시적 특별법 우선). Lean이 포함 관계를 증명.")
    w(f"\n총 {time.time() - t0:.1f}s")
    md = "\n".join(rep) + "\n"
    open(os.path.join(build_dir, "backend.md"), "w", encoding="utf-8").write(md)
    print(md)


if __name__ == "__main__":
    root = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
    main(os.path.join(root, "build"), os.path.join(root, "lean"))

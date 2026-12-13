#!/usr/bin/env python3
"""파이썬 klawc.check(+ detc_check) 와 Rust klaw-check 의 출력을 견준다.

python3 rust/klaw-check/compare.py --raw DIR[,DIR] [--every N] [--limit N] [--part K/N] [--date D]
        [--detc DIR] [--snapshot D] [--jobs 2] [--work DIR] [--bin PATH] [--keep]

1. 실제 파이프라인(klawc.Build + run_build 의 prepare·parse·resolve)으로 입력을 만든다. --every N 이면 디렉터리마다
   이름순 N번째 파일만 쓴다.
2. 입력을 JSONL 로 쓴다: laws, refs, deleg, junyong_idx(준용 목록의 각 항목이 refs 의 몇 번째 dict 와 같은 객체인지),
   annex(annex_refs(laws)).
3. 같은 JSONL 을 읽어 파이썬(--py-run, 이 파일 자신)과 Rust 를 따로 돌린다(/usr/bin/time 으로 시간·최대 RSS).
4. 결함 목록, check 가 고친 refs, ok 목록을 견준다: 디코드한 값의 첫 차이(JSON 경로)와 json.dumps 바이트(키 순서).

준용 순환(junyongCycle)은 파이썬이 간선을 set 으로 들고 있어 순서가 문자열 해시(PYTHONHASHSEED)에 따라 실행마다
다르다. 그래서 그 묶음만 순환마다 꼭짓점 이름 목록을 정렬해 모음으로 견주고, law·art·law_name 이 그 순환의
꼭짓점인지 따로 본다. 불일치가 하나라도 있으면 종료 코드 1.
"""
import argparse, copy, glob, json, os, shutil, subprocess, sys, tempfile, time

def _ws_bin(name, crate_dir=None):
    exe = name + (".exe" if os.name == "nt" else "")
    ws = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "target", "release", exe)
    if os.path.isfile(ws):
        return ws
    cd = crate_dir or os.path.dirname(os.path.abspath(__file__))
    cr = os.path.join(cd, "target", "release", exe)
    return cr if os.path.isfile(cr) else ws


HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "ksem"))


def first_diff(a, b, path="$"):
    if isinstance(a, tuple):
        a = list(a)
    if type(a) is not type(b):
        return path, f"type {type(a).__name__} != {type(b).__name__}"
    if isinstance(a, dict):
        ka, kb = list(a), list(b)
        for k in ka:
            if k not in b:
                return f"{path}.{k}", "missing in rust"
        for k in kb:
            if k not in a:
                return f"{path}.{k}", "extra in rust"
        for k in ka:
            d = first_diff(a[k], b[k], f"{path}.{k}")
            if d:
                return d
        if ka != kb:
            return path, f"key order {ka} != {kb}"
        return None
    if isinstance(a, list):
        for i, (x, y) in enumerate(zip(a, b)):
            d = first_diff(x, y, f"{path}[{i}]")
            if d:
                return d
        if len(a) != len(b):
            return path, f"len {len(a)} != {len(b)}"
        return None
    if a != b:
        return path, f"{repr(a)[:160]} != {repr(b)[:160]}"
    return None


def dumpl(path, rows):
    with open(path, "w", encoding="utf-8") as f:
        for r in rows:
            f.write(json.dumps(r, ensure_ascii=False) + "\n")


def readl(path):
    with open(path, encoding="utf-8") as f:
        return [json.loads(l) for l in f if l.strip()]


def readraw(path):
    with open(path, encoding="utf-8") as f:
        return [l.rstrip("\n") for l in f if l.strip()]


# ---------------------------------------------------------------- 파이썬 쪽 실행 (따로 된 프로세스)
def py_run(work, date, detc, snapshot):
    import klawc
    laws = readl(os.path.join(work, "laws.jsonl"))
    refs = readl(os.path.join(work, "refs.jsonl"))
    deleg = readl(os.path.join(work, "deleg.jsonl"))
    junyong = [refs[int(l)] for l in readraw(os.path.join(work, "junyong_idx.txt"))]  # 같은 객체 (파이썬 resolve 와 같다)
    annex = readl(os.path.join(work, "annex.jsonl"))
    faults, ok = klawc.check(laws, refs, deleg, junyong, annex, date)
    nd = 0
    if detc:
        dfs, nd = klawc.detc_check(detc, laws, snapshot)
        faults += dfs
    dumpl(os.path.join(work, "py_faults.jsonl"), faults)
    dumpl(os.path.join(work, "py_refs.jsonl"), refs)
    dumpl(os.path.join(work, "py_ok.jsonl"), ok)
    json.dump({"detc_seen": nd}, open(os.path.join(work, "py_stats.json"), "w"))


# ---------------------------------------------------------------- 입력 만들기
def collect(raw, every, limit):
    files = []
    for d in raw.split(","):
        fs = sorted(glob.glob(os.path.join(d, "**", "*.xml"), recursive=True))
        if every > 1:
            fs = fs[::every]
        if limit:
            fs = fs[:limit]
        files += fs
    return files


def make_inputs(a, work):
    import klawc, contextlib, io
    files = collect(a.raw, a.every, a.limit)
    args = ["all", "--raw", a.raw, "--out", os.path.join(work, "build"), "--no-lean", "--no-sem"]
    if a.part:
        args += ["--part", a.part]
    if a.date:
        args += ["--date", a.date]
    if a.jobs:
        args += ["--jobs", str(a.jobs)]
    b = klawc.Build(klawc.make_parser().parse_args(args), files=files)
    with contextlib.redirect_stdout(io.StringIO()) as log:
        klawc.run_build(b, [s for s in klawc.STAGES if s[0] in ("prepare", "parse", "resolve")])
    print(log.getvalue().strip())
    laws, refs = b.laws, b.refs
    pos = {id(r): i for i, r in enumerate(refs)}
    jidx = [pos[id(j)] for j in b.junyong]  # 준용 항목은 모두 refs 의 dict 와 같은 객체다
    dumpl(os.path.join(work, "laws.jsonl"), laws)
    dumpl(os.path.join(work, "refs.jsonl"), refs)
    dumpl(os.path.join(work, "deleg.jsonl"), b.deleg)
    with open(os.path.join(work, "junyong_idx.txt"), "w") as f:
        f.writelines(f"{i}\n" for i in jidx)
    dumpl(os.path.join(work, "annex.jsonl"), klawc.annex_refs(laws))
    return len(files), len(laws), len(refs), len(b.junyong)


# ---------------------------------------------------------------- 합성 입력 (가장자리 경우를 고루 밟게)
# 문언 신호(#142)를 밟는 조각: 인용 계층 순서(건너뛰는 앞말 포함), 달력에 없는 날짜(뒤보기·앞보기 경계, 유니코드 숫자),
# 같은 어절(앞 글자 조건, 인용·표 줄 가리기, 파이썬만의 공백 \x1c)
SIG_FRAGS = ["제3조제2항제1호", "제2항제3조", "가목제1호", "제1호가목", "제1호제2호", "별표 2 가목제8호", "군정법령제120호제2조",
             "법률 제2항제1조", "제3조의2제1항의3제4항", "다목나목", "제5항제5항", "2023년 2월 29일", "2024년 2월 29일",
             "1900년 2월 29일", "2000. 2. 30.", "12023년 2월 30일", "2023. 13. 1.", "2023. 4. 31.1", "1.2023. 4. 31.",
             "2023년 6월 00일", "2017. 5. 0.", "20٢٣년 2월 30일", "2023년\u3000２월 31일", "2023.4.31.", "2023년 11월 31일",
             "및 및 ", "(그 그 것", "또는  또는\t", "이 이것", "「및 및」 ", "\"의 의\" ", "등 등\n", "│ 및 및 │ ", "┃ 을 을 x",
             "은 은", "갑 및 및", "갑및 및 ", "\x1c및 및\x1c", "‘을 을’ x", "를 를", "에 에\u3000", "는 는 는 ", "'그 '그 그 ",
             "①", "평문", "𠮷│", "“이 이” 이 이 "]


def sig_text(rnd):
    return "".join(rnd.choice(SIG_FRAGS) + rnd.choice([" ", "", "\n", "\u3000"]) for _ in range(rnd.randint(0, 6)))


def make_synthetic(seed, work):
    """결정적 난수로 법령·인용·위임·준용·별표 인용을 만든다. 같은 seed 면 같은 입력."""
    import random, klawc
    rnd = random.Random(seed)
    ch = rnd.choice
    names = ["갑법", "갑법시행령", "갑법 시행령", "을법", "을법시행령", "병규칙", "정조례", "갑법"]
    dates = [None, "", "20200101", "20270101", "2027-03-01", "99991231", "2026.12.10", "٢٠٢٧٠١٠١", "20261209", "abc"]
    codes = [1000, 2000, 3000, 3002, 4000, 5001, 7000, 0, 10 ** 22 + 5]
    nlaw = rnd.randint(3, 8)
    laws = []
    for k in range(nlaw):
        lid = f"L{k}" if rnd.random() > 0.08 or k == 0 else "L0"  # 가끔 ID 중복
        arts = []
        for _ in range(rnd.randint(0, 7)):
            paras = []
            for _ in range(rnd.randint(0, 3)):
                items = []
                for _ in range(rnd.randint(0, 3)):
                    subs = [{"no": rnd.randint(1, 4), "text": ch(["", "〈개정 2021. 3. 4.〉", "[본조신설 2015. 1. 28.]"])}
                            for _ in range(rnd.randint(0, 2))]
                    for sb in subs:
                        if rnd.random() < 0.3:
                            sb["text"] += sig_text(rnd)
                    items.append({"no": ch([1000, 2000, 2001, 3000, 5000, 0]), "text": ch(["가", "<개정 2019. 8. 27., 2022. 1. 4.>"]) + sig_text(rnd), "subs": subs})
                p = {"no": ch([0, 1, 2, 3, 2, 5]), "text": ch(["", "x <개정 2020. 12. 1.>", sig_text(rnd)]), "items": items}
                if rnd.random() < 0.3:
                    p["deleted"] = rnd.random() < 0.6
                paras.append(p)
            arts.append({"code": ch(codes), "title": "", "text": ch(["", "제1조 [전문개정 2011. 4. 7.]", "【제목개정 2030. 1. 1.】",
                                                                     " 제3조(목적) 제1조제2항제3조", "제2조의3(정의)①"]) + sig_text(rnd),
                         "deleted": rnd.random() < 0.2, "paras": paras, "effective": ch(dates)})
        add = ""
        if rnd.random() < 0.7:
            frags = ["제1조의 개정규정은 2027년 1월 1일부터 시행한다.", "제3조의2 및 제9조의 개정규정은 2028년　3월 1일부터 시행하고,",
                     "제2조제1항의 개정규정은 공포 후 6개월이 경과한 날부터 시행한다. ", "제2조제1항의 개정규정은 2029년 1월 1일부터 시행하며,",
                     "제4조부터 제7조까지의 개정 규정은 공포 후 1년'이 지난 날부터 시행한다.", "제2조의 개정규정은 적용한다", "다.", "시행하고,",
                     "제5조의1의 개정규정은 공포 후 3개월\"이 지난 날부터 시행한다.", "제1조의 개정규정은 2027년 1월 2일부터 시행한다."]
            add = "".join(ch(frags) for _ in range(rnd.randint(1, 6)))
        law = {"file": "x", "id": lid, "name": ch(names), "kind": "법률", "effective": ch(dates), "articles": arts,
               "addendum": add, "addendum_date": ch(["20240101", ""]),
               "annexes": [{"kind": ch([1, 2]), "code": ch([1000, 2000, 2001])} for _ in range(rnd.randint(0, 2))]}
        if rnd.random() < 0.5:  # parse_law_xml 처럼 모든 부칙 본문의 문언 신호
            law["add_signals"] = [(d, k, info, q) for d in rnd.sample(["20240101", "", "20230301"], rnd.randint(0, 2))
                                  for k, info, q in klawc.text_signals(sig_text(rnd))]
        if rnd.random() < 0.2:
            law["context"] = True
        if rnd.random() < 0.1:
            del law["addendum_date"]
        laws.append(law)
    ids = sorted({l["id"] for l in laws})
    nm = sorted({"".join(l["name"].split()) for l in laws}) + ["없는법"]
    refs = []
    for _ in range(rnd.randint(0, 40)):
        src = ch(ids)
        dst = ch(ids + [None])
        r = {"src": src, "src_name": "s", "src_art": ch(codes[:6]), "src_para": rnd.randint(0, 3), "src_item": ch([0, 1000]),
             "dst_name": "d", "dst_art": ch(codes), "dst_para": rnd.randint(0, 4), "dst_item": ch([0, 0, 1000, 2000, 2001, 9000]),
             "dst_mok": ch([0, 0, 0, 1, 2, 5, 14]), "quote": "인용 \"따옴\" \\ \t", "dst": dst}
        if rnd.random() < 0.1:
            del r["dst_mok"]
        if dst and rnd.random() < 0.3:
            r["alts"] = rnd.sample(nm, min(len(nm), rnd.randint(1, 3)))
        refs.append(r)
    # 준용: 작은 꼭짓점 집합 위에서 간선을 많이 만들어 순환이 생기게
    jidx = []
    for _ in range(rnd.randint(0, 30)):
        a_ = (ch(ids[:2]), ch([1000, 2000, 3000]), rnd.randint(0, 2))
        b_ = (ch(ids[:2]), ch([1000, 2000, 3000]), rnd.randint(0, 2))
        r = {"src": a_[0], "src_name": "s", "src_art": a_[1], "src_para": a_[2], "src_item": 0, "dst_name": "d",
             "dst_art": b_[1], "dst_para": b_[2], "dst_item": 0, "dst_mok": 0, "quote": "준용", "dst": b_[0], "subs": []}
        if rnd.random() < 0.2:
            r["alts"] = rnd.sample(nm, 1)
        refs.append(r)
        jidx.append(len(refs) - 1)
    order = list(range(len(refs)))
    rnd.shuffle(order)
    refs = [refs[i] for i in order]
    back = {o: i for i, o in enumerate(order)}
    jidx = [back[j] for j in jidx]
    deleg = [{"law": ch(ids), "law_name": ch(names), "art": ch(codes[:6]), "para": 0, "to": ch(["대통령령", "총리령"]), "quote": "q"}
             for _ in range(rnd.randint(0, 10))]
    annex = [{"law": ch(ids), "law_name": "n", "art": ch(codes[:5]), "para": 0, "item": 0, "kind": ch([1, 2]),
              "annex": ch([1000, 2000, 2001, 3005]), "quote": "q"} for _ in range(rnd.randint(0, 6))]
    dumpl(os.path.join(work, "laws.jsonl"), laws)
    dumpl(os.path.join(work, "refs.jsonl"), refs)
    dumpl(os.path.join(work, "deleg.jsonl"), deleg)
    with open(os.path.join(work, "junyong_idx.txt"), "w") as f:
        f.writelines(f"{i}\n" for i in jidx)
    dumpl(os.path.join(work, "annex.jsonl"), annex)
    # 헌재결정례 XML (작은 것): 주문·결정요지·전문 가운데 어디에 주문이 있는지, 종국일자 꼴, 시한, 이름공간, 주석, 깨진 XML
    dd = os.path.join(work, "detc")
    shutil.rmtree(dd, ignore_errors=True)
    os.makedirs(os.path.join(dd, "sub"))
    for k in range(rnd.randint(0, 8)):
        law = ch(names + ["없는법"])
        cites = " 및 ".join(f"「{law}」 제{ch(['1', '2', '3', '3조의2', '٣', '4', '7'])}조" for _ in range(rnd.randint(1, 3))).replace("조조", "조")
        rul = ch(["헌법에 위반된다", "헌법에\n합치되지 아니한다", "헌법에 합치되지 아니한다. 2022. 12. 31.을 시한으로", "헌법에 합치되지 아니한다. 2030. 1. 1.까지",
                  "기각한다"])
        dec = ch(["20210101", "2021. 3. 4.", "", "x120210101", "2024.01.02"])
        place = ch(["주문", "결정요지", "전문", "판시사항"])
        body = f"{cites}는 {rul}." if place != "전문" else f"사건 \n주  문\n{cites}는 {rul}.\n이 유"
        tgt = ch(["", f"<심판대상조문>{cites}</심판대상조문>", "<심판대상조문><!--c-->「갑법」 제1조</심판대상조문>"])
        ns = ch(["", "", ' xmlns="urn:x"'])
        xml = (f'<?xml version="1.0" encoding="UTF-8"?><DetcService{ns}><사건번호> {ch(["2020헌가1", ""])} </사건번호>'
               f'<{ch(["종국일자", "선고일자"])}>{dec}</종국일자>'.replace("</종국일자>", "</종국일자>") + tgt
               + f"<{place}><![CDATA[{body}]]></{place}></DetcService>")
        xml = xml.replace("<선고일자>" + dec + "</종국일자>", "<선고일자>" + dec + "</선고일자>")
        if rnd.random() < 0.1:
            xml = xml[:-5]  # 깨진 XML: 세지 않는다
        name = ch(["", "sub/", ".h"]) + f"d{k}.xml"
        with open(os.path.join(dd, name), "w", encoding="utf-8") as f:
            f.write(xml)
    return dd


def timed(cmd, env=None):
    t = subprocess.run(["/usr/bin/time", "-f", "%e s %M KB"] + cmd, capture_output=True, text=True, env=env)
    if t.returncode:
        sys.stderr.write(t.stdout + t.stderr)
        raise SystemExit(f"실패: {' '.join(cmd)}")
    return t.stderr.strip().splitlines()[-1]


# ---------------------------------------------------------------- 견주기
def cycle_key(f):
    parts = f["msg"].split("준용 순환: ", 1)[1].split(" → ")
    return json.dumps([f["grade"], f["kind"], sorted(parts)], ensure_ascii=False)


def cycle_head_ok(f):
    import klawc
    parts = f["msg"].split("준용 순환: ", 1)[1].split(" → ")
    name = f["law_name"] or "?"
    return any(p == f"{name} {klawc.artlabel(f['art'])}" or p.startswith(f"{name} {klawc.artlabel(f['art'])}제") for p in parts)


def cmp_list(what, py_lines, rs_lines, show, special_cycles=False):
    """줄 목록 비교. 불일치 수를 돌려준다."""
    bad = 0
    py, rs = [json.loads(l) for l in py_lines], [json.loads(l) for l in rs_lines]
    if special_cycles:
        pc = [i for i, f in enumerate(py) if f.get("kind") == "junyongCycle"]
        rc = [i for i, f in enumerate(rs) if f.get("kind") == "junyongCycle"]
        # 순환 묶음은 check 결과 안에서 한 덩어리다: 앞뒤는 그대로 견주고 묶음은 모음으로 견준다
        if pc != list(range(pc[0], pc[-1] + 1)) if pc else False:
            print(f"  {what}: 파이썬 junyongCycle 이 한 덩어리가 아니다"); bad += 1
        if pc or rc:
            ps = sorted(cycle_key(py[i]) for i in pc)
            rs_ = sorted(cycle_key(rs[i]) for i in rc)
            if ps != rs_:
                bad += 1
                print(f"  {what}: junyongCycle 모음 다름 (파이썬 {len(ps)}, rust {len(rs_)})")
                for x in sorted(set(ps) ^ set(rs_))[:show]:
                    print("    ", x[:300])
            for i in rc:
                if not cycle_head_ok(rs[i]):
                    bad += 1; print(f"  {what}: rust 순환의 law/art 가 꼭짓점이 아니다: {rs[i]}")
            for i in pc:
                if not cycle_head_ok(py[i]):
                    bad += 1; print(f"  {what}: 파이썬 순환의 law/art 가 꼭짓점이 아니다?: {py[i]}")
            pset, rset = set(pc), set(rc)
            py_lines = [l for i, l in enumerate(py_lines) if i not in pset]
            rs_lines = [l for i, l in enumerate(rs_lines) if i not in rset]
            py = [f for i, f in enumerate(py) if i not in pset]
            rs = [f for i, f in enumerate(rs) if i not in rset]
            print(f"  {what}: junyongCycle {len(pc)}건은 모음으로 견줌")
    if len(py) != len(rs):
        bad += 1
        print(f"  {what}: 줄 수 {len(py)} != {len(rs)}")
    shown = 0
    for i, (x, y, lx, ly) in enumerate(zip(py, rs, py_lines, rs_lines)):
        d = first_diff(x, y, f"{what}[{i}]")
        if d or lx != ly:
            bad += 1
            if shown < show:
                shown += 1
                print(f"  다름 {d[0] + ': ' + d[1] if d else what + f'[{i}]: json 바이트'}")
                if not d:
                    print("    py:", lx[:300]); print("    rs:", ly[:300])
    return bad


def run_pair(a, work, detc, snapshot, quiet=False):
    pycmd = [sys.executable, os.path.abspath(__file__), "--py-run", "--work", work, "--date", a.date,
             "--detc", a.detc, "--snapshot", snapshot]
    rcmd = [a.bin, "check", "--laws", os.path.join(work, "laws.jsonl"), "--refs", os.path.join(work, "refs.jsonl"),
            "--deleg", os.path.join(work, "deleg.jsonl"), "--junyong-idx", os.path.join(work, "junyong_idx.txt"),
            "--annex", os.path.join(work, "annex.jsonl"), "--date", a.date,
            "--faults-out", os.path.join(work, "rs_faults.jsonl"), "--refs-out", os.path.join(work, "rs_refs.jsonl"),
            "--ok-out", os.path.join(work, "rs_ok.jsonl"), "--stats-out", os.path.join(work, "rs_stats.json")]
    if detc:
        rcmd += ["--detc", a.detc, "--snapshot", snapshot]
    return pycmd, rcmd


def synthetic(a, detc, snapshot):
    work = tempfile.mkdtemp(prefix="kcheck-syn-")
    tot_bad = tot_cases = 0
    kinds = {}
    try:
        for seed in range(a.synthetic):
            dd = make_synthetic(seed, work)
            a.detc = dd
            pycmd, rcmd = run_pair(a, work, [dd], snapshot)
            p = subprocess.run(pycmd, capture_output=True, text=True)
            if p.returncode:
                print(f"seed {seed}: 파이썬 예외\n{p.stderr[-800:]}"); tot_bad += 1; continue
            subprocess.run(rcmd + ["--jobs", "2"], check=True)
            pf, rf = readraw(os.path.join(work, "py_faults.jsonl")), readraw(os.path.join(work, "rs_faults.jsonl"))
            pr = readraw(os.path.join(work, "py_refs.jsonl"))
            if json.load(open(os.path.join(work, "py_stats.json")))["detc_seen"] != json.load(open(os.path.join(work, "rs_stats.json")))["detc_seen"]:
                print(f"seed {seed}: detc seen 다름"); tot_bad += 1
            import contextlib, io
            buf = io.StringIO()
            with contextlib.redirect_stdout(buf):
                bad = cmp_list("faults", pf, rf, a.show, special_cycles=True)
                bad += cmp_list("refs", pr, readraw(os.path.join(work, "rs_refs.jsonl")), a.show)
                bad += cmp_list("ok", readraw(os.path.join(work, "py_ok.jsonl")), readraw(os.path.join(work, "rs_ok.jsonl")), a.show)
            if bad:
                print(f"seed {seed}: 불일치 {bad}"); print(buf.getvalue())
            tot_bad += bad
            tot_cases += len(pf) + len(pr)
            for l in pf:
                f = json.loads(l); k = f"{f['grade']}/{f['kind']}"; kinds[k] = kinds.get(k, 0) + 1
        print("결함:", ", ".join(f"{k} {v}" for k, v in sorted(kinds.items())))
        print(f"cases={tot_cases} mismatches={tot_bad}")
        return 1 if tot_bad else 0
    finally:
        shutil.rmtree(work, ignore_errors=True)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--raw")
    ap.add_argument("--every", type=int, default=1)
    ap.add_argument("--limit", type=int, default=0)
    ap.add_argument("--part", default="")
    ap.add_argument("--date", default="")
    ap.add_argument("--detc", default="")
    ap.add_argument("--snapshot", default="", help="헌법불합치 시한 기준일 (기본: --date, 없으면 20261209)")
    ap.add_argument("--jobs", type=int, default=2)
    ap.add_argument("--work", default="")
    ap.add_argument("--reuse", action="store_true", help="--work 의 입력 JSONL 을 다시 쓴다")
    ap.add_argument("--keep", action="store_true")
    ap.add_argument("--show", type=int, default=10)
    ap.add_argument("--bin", default=_ws_bin("klaw-check"))
    ap.add_argument("--py-run", action="store_true", help=argparse.SUPPRESS)
    ap.add_argument("--synthetic", type=int, default=0, help="합성 입력 N 개(seed 0..N-1)를 견준다 (--raw 대신)")
    a = ap.parse_args()
    detc = [d for d in a.detc.split(",") if d]
    snapshot = a.snapshot or a.date or "20261209"
    if a.py_run:
        return py_run(a.work, a.date, detc, snapshot)
    if a.synthetic:
        return synthetic(a, detc, snapshot)
    work = a.work or tempfile.mkdtemp(prefix="kcheck-")
    os.makedirs(work, exist_ok=True)
    try:
        if not a.reuse:
            t0 = time.time()
            nf, nl, nr, nj = make_inputs(a, work)
            print(f"입력: 파일 {nf}, 법령 {nl}, 인용 {nr}, 준용 {nj} ({time.time() - t0:.0f}초)")
        pycmd = [sys.executable, os.path.abspath(__file__), "--py-run", "--work", work, "--date", a.date,
                 "--detc", a.detc, "--snapshot", snapshot]
        print("python:", timed(pycmd))
        rcmd = [a.bin, "check", "--laws", os.path.join(work, "laws.jsonl"), "--refs", os.path.join(work, "refs.jsonl"),
                "--deleg", os.path.join(work, "deleg.jsonl"), "--junyong-idx", os.path.join(work, "junyong_idx.txt"),
                "--annex", os.path.join(work, "annex.jsonl"), "--date", a.date,
                "--faults-out", os.path.join(work, "rs_faults.jsonl"), "--refs-out", os.path.join(work, "rs_refs.jsonl"),
                "--ok-out", os.path.join(work, "rs_ok.jsonl"), "--stats-out", os.path.join(work, "rs_stats.json")]
        if detc:
            rcmd += ["--detc", a.detc, "--snapshot", snapshot]
        for j in sorted({1, a.jobs}):
            print(f"rust (jobs {j}):", timed(rcmd + ["--jobs", str(j)]))
        bad = 0
        pf, rf = readraw(os.path.join(work, "py_faults.jsonl")), readraw(os.path.join(work, "rs_faults.jsonl"))
        bad += cmp_list("faults", pf, rf, a.show, special_cycles=True)
        bad += cmp_list("refs", readraw(os.path.join(work, "py_refs.jsonl")), readraw(os.path.join(work, "rs_refs.jsonl")), a.show)
        bad += cmp_list("ok", readraw(os.path.join(work, "py_ok.jsonl")), readraw(os.path.join(work, "rs_ok.jsonl")), a.show)
        pst = json.load(open(os.path.join(work, "py_stats.json")))
        rst = json.load(open(os.path.join(work, "rs_stats.json")))
        if pst["detc_seen"] != rst["detc_seen"]:
            bad += 1; print(f"  detc seen {pst['detc_seen']} != {rst['detc_seen']}")
        kinds = {}
        for l in pf:
            f = json.loads(l); kinds[f"{f['grade']}/{f['kind']}"] = kinds.get(f"{f['grade']}/{f['kind']}", 0) + 1
        print("결함:", ", ".join(f"{k} {v}" for k, v in sorted(kinds.items())) or "없음", f"| detc 읽음 {pst['detc_seen']}")
        print(f"cases={len(pf)}+{rst['refs']}+{rst['refs_ok']} mismatches={bad}")
        return 1 if bad else 0
    finally:
        if not a.keep and not a.work:
            shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())

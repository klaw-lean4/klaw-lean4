"""C판 `_ksem_fast.parse_dag`와 Rust `ksem-earley`의 공유 포리스트를 노드 번호까지 대조한다.

쓰는 법: python3 -I rust/ksem-earley/compare.py <법령 XML 파일이나 폴더...> [--limit N]
XML의 조문·항·호·목 내용을 ksem.analyze_text 로 돌리며 C판에 들어간 (격자, 시작 기호)를 모으고,
같은 입력을 Rust 바이너리에 넣어 결과를 비교한다. 입력 데이터는 커밋하지 않는다.
"""
import argparse, os, re, subprocess, sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "ksem"))
import ksem  # noqa: E402

def _default_bin():
    exe = "ksem-earley" + (".exe" if os.name == "nt" else "")
    here = Path(__file__).resolve().parent
    for cand in (
        ROOT / "rust" / "target" / "release" / exe,
        here / "target" / "release" / exe,
        ROOT / "rust" / "target" / "release" / "ksem-earley",
        here / "target" / "release" / "ksem-earley",
    ):
        if cand.exists():
            return cand
    return ROOT / "rust" / "target" / "release" / exe


BIN = _default_bin()
TEXT_TAGS = re.compile(r"<(조문내용|항내용|호내용|목내용)>(.*?)</\1>", re.S)


def texts(paths, limit):
    files = []
    for p in map(Path, paths):
        files += sorted(p.glob("*.xml")) if p.is_dir() else [p]
    for f in files[:limit]:
        raw = f.read_text(encoding="utf-8", errors="replace")
        for _, t in TEXT_TAGS.findall(raw):
            t = re.sub(r"<!\[CDATA\[|\]\]>", "", t).strip()
            if t:
                yield t


def collect(paths, limit):
    real = ksem._C_FAST
    seen, calls = set(), []

    class Rec:
        def __getattr__(self, name):
            return getattr(real, name)

        def parse_eval(self, lat_ids, start):
            key = (tuple(lat_ids), start)
            if key not in seen:
                seen.add(key)
                calls.append(key)
            return real.parse_eval(lat_ids, start)

    ksem._C_FAST = Rec()
    try:
        for t in texts(paths, limit):
            try:
                ksem.analyze_text(t, article=True)
            except Exception:
                pass
    finally:
        ksem._C_FAST = real
    return calls


def grammar_text():
    rules = [(ksem._SYM_ID[l], [ksem._SYM_ID[x] for x in r]) for l, r, _ in ksem.GRAMMAR]
    out = [f"G {len(ksem._ALL_SYMS)} {ksem._NONTERM_MASK} {ksem._NULLABLE_MASK} "
           f"{ksem._SYM_ID['Elems']} {ksem._SYM_ID['Args']}"]
    for (l, r), req in zip(rules, ksem._RULE_REQ_MASK):
        out.append(" ".join(map(str, ["R", l, req, *r])))
    return out


def c_text(lat, start):
    ok, a, sym_nodes, item_nodes = ksem._C_FAST.parse_dag(list(lat), start)
    if not ok:
        return [f"NO {a}"]
    # 단말 자식은 C판이 어간 객체만 주므로, Rust 쪽 (어절, 후보)를 어간으로 바꿔 비교한다.
    out = [f"OK {a} {len(sym_nodes)} {len(item_nodes)}"]
    o = lambda v: "-" if v == -1 or v is None else str(v)
    for s in sym_nodes:
        out.append("s" + "".join(f" {ri}:{o(iid)}" for ri, iid in s))
    for it in item_nodes:
        parts = []
        for prev, is_term, x in it:
            parts.append(f" {o(prev)}:" + (f"T{x!r}" if is_term else f"s{x}"))
        out.append("i" + "".join(parts))
    return out


def rust_to_stems(lines, lat):
    out = []
    for ln in lines:
        if ln.startswith("i"):
            def sub(m):
                return f"T{lat[int(m.group(1))][int(m.group(2))][1]!r}"
            ln = re.sub(r"t(\d+)\.(\d+)", sub, ln)
        out.append(ln)
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("paths", nargs="+")
    ap.add_argument("--limit", type=int, default=50)
    ap.add_argument("--cert", action="store_true", help="문장마다 인증서를 만들어 시험용 검사기로 확인")
    a = ap.parse_args()
    if ksem._C_FAST is None or not hasattr(ksem._C_FAST, "parse_dag"):
        sys.exit("C 확장이 없다")
    calls = collect(a.paths, a.limit)
    inp = grammar_text()
    for lat, start in calls:
        inp.append(f"S {start}")
        inp += ["L " + " ".join(str(t) for t, _ in cell) for cell in lat]
        inp.append("E")
    if a.cert:
        res = subprocess.run([str(BIN), "--cert"], input="\n".join(inp) + "\n", capture_output=True, text=True, check=True)
        cs = [l.split() for l in res.stdout.splitlines() if l.startswith("C ")]
        ts = sorted(int(l.split()[1]) for l in res.stdout.splitlines() if l.startswith("T "))
        if ts:
            q = lambda f: ts[min(len(ts) - 1, int(len(ts) * f))]
            over = lambda k: sum(1 for t in ts if t > k)
            print(f"파스 트리 수(파싱된 {len(ts)}문장): 중앙값 {q(0.5)}, 90% {q(0.9)}, 99% {q(0.99)}, 최대 {ts[-1]}; "
                  f"12개 넘음 {over(12)}, 16개 넘음 {over(16)}, 1000개 넘음 {over(1000)}")
        items = sum(int(c[1]) for c in cs)
        miss = sum(int(c[2]) for c in cs)
        badc = sum(1 for c in cs if c[3] != "ok")
        pr = sorted(int(c[4]) for c in cs if int(c[4]) > 0)
        if pr:
            print(f"줄인 인증서(파싱된 {len(pr)}문장): 중앙값 {pr[len(pr)//2]}, 최대 {pr[-1]}")
        notc = sum(1 for c in cs if c[6] != "closed")
        diff = sum(1 for c in cs if c[7] != "true")
        reqd = sum(1 for c in cs if c[8] != "true")
        pcl = sum(1 for c in cs if c[9] != "true")
        print(f"요구 마스크: 파이썬과 Rust 고정점 다름 {reqd}, 줄인 차트 닫히지 않음 {pcl}")
        fl = sorted(int(c[5]) for c in cs)
        print(f"닫힘(줄이지 않은 차트): 닫히지 않음 {notc}, 파싱 여부 다름 {diff}, 항목 중앙값 {fl[len(fl)//2]}, 최대 {fl[-1]}")
        print(f"인증서: 문장 {len(cs)}개, 항목 {items}개, 근거 없음 {miss}, 검사 실패 {badc}, 문장당 최대 {max(int(c[1]) for c in cs)}")
        sys.exit(1 if miss or badc or notc or diff or reqd or pcl else 0)
    res = subprocess.run([str(BIN)], input="\n".join(inp) + "\n", capture_output=True, text=True, check=True)
    rl = res.stdout.splitlines()
    pos = bad = ok_n = 0
    for lat, start in calls:
        head = rl[pos]
        cnt = 1 + (int(head.split()[2]) + int(head.split()[3]) if head.startswith("OK") else 0)
        got = rust_to_stems(rl[pos:pos + cnt], lat)
        pos += cnt
        want = c_text(lat, start)
        ok_n += head.startswith("OK")
        if got != want:
            bad += 1
            if bad <= 3:
                print("불일치:", len(lat), "어절", file=sys.stderr)
                for g, w in zip(got, want):
                    if g != w:
                        print("  rust:", g[:200], "\n  c:   ", w[:200], file=sys.stderr)
                        break
    print(f"입력 {len(calls)}개 (파싱 {ok_n}), 불일치 {bad}")
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()

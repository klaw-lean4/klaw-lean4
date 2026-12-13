#!/usr/bin/env python3
"""파이썬 klawc.parse_law_xml 과 Rust klaw-xml 의 출력을 파일마다 견준다.

python3 rust/klaw-xml/compare.py [--ctx] [--strict] [--part K/N] [--jobs N] [--limit N] [--bin PATH] [--from LIST] 경로...
경로가 디렉터리면 그 아래 *.xml 을 이름순으로 모은다(--limit 이면 앞의 N개).
값(디코드한 JSON)과 json.dumps(ensure_ascii=False) 바이트(키 순서까지)를 모두 견준다.
양쪽이 모두 오류면 일치로 센다(오류 문구는 견주지 않는다). 불일치가 하나라도 있으면 종료 코드 1.
"""
import argparse, glob, json, os, subprocess, sys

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
import klawc  # noqa: E402


def first_diff(a, b, path="$"):
    """처음 다른 자리(JSON 경로)와 이유."""
    if isinstance(a, tuple):  # 파이썬 튜플은 JSON 배열이 된다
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
        ra, rb = repr(a), repr(b)
        return path, f"{ra[:120]} != {rb[:120]}"
    return None


def collect(paths, limit):
    out = []
    for p in paths:
        if os.path.isdir(p):
            fs = sorted(glob.glob(os.path.join(p, "**", "*.xml"), recursive=True))
            out += fs[:limit] if limit else fs
        else:
            out.append(p)
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("paths", nargs="*")
    ap.add_argument("--from", dest="from_list", help="한 줄에 경로 하나인 목록 파일(인자 길이 제한을 피한다)")
    ap.add_argument("--ctx", action="store_true")
    ap.add_argument("--part")
    ap.add_argument("--strict", action="store_true", help="Rust 쪽 XML 을 roxmltree 로 읽는다")
    ap.add_argument("--jobs", type=int, default=2)
    ap.add_argument("--limit", type=int, default=0)
    ap.add_argument("--bin", default=_ws_bin("klaw-xml"))
    ap.add_argument("--show", type=int, default=10, help="불일치를 몇 개까지 보일지")
    a = ap.parse_args()
    paths = list(a.paths)
    if a.from_list:
        with open(a.from_list, encoding="utf-8") as fl:
            paths += [ln.rstrip("\n") for ln in fl if ln.strip()]
    files = collect(paths, a.limit)
    part = tuple(int(x) for x in a.part.split("/")) if a.part else None
    cmd = [a.bin, "parse", "--jobs", str(a.jobs), "--list", "-"]
    if a.ctx:
        cmd.append("--ctx")
    if a.part:
        cmd += ["--part", a.part]
    if a.strict:
        cmd.append("--strict")
    proc = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    # 목록을 먼저 넘기고 출력을 한 줄씩 읽으며 파이썬 결과와 바로 견준다(메모리를 들고 있지 않는다)
    proc.stdin.write("".join(f + "\n" for f in files).encode())
    proc.stdin.close()
    n = bad = both_err = 0
    sig = {}  # 견준 부칙 문언 신호(#142)의 종류별 수: 새 경로가 실제로 돌았는지 본다
    for f in files:
        line = proc.stdout.readline()
        if not line:
            print(f"rust output ended early at {f}")
            bad += 1
            break
        r = json.loads(line)
        n += 1
        try:
            py, perr = klawc.parse_law_xml(f, a.ctx, part), None
        except Exception as e:  # noqa: BLE001 — 예외도 결과다
            py, perr = None, f"{type(e).__name__}: {e}"
        why = None
        if r["file"] != f:
            why = ("$file", f"order {r['file']} != {f}")
        elif perr is not None or r["err"] is not None:
            if perr is None or r["err"] is None:
                why = ("$err", f"python={perr!r} rust={r['err']!r}")
            else:
                both_err += 1
        else:
            for x in py.get("add_signals", ()):
                sig[x[1]] = sig.get(x[1], 0) + 1
            why = first_diff(py, r["law"])
            if why is None and json.dumps(py, ensure_ascii=False) != json.dumps(r["law"], ensure_ascii=False):
                why = ("$", "json.dumps bytes differ")
        if why:
            bad += 1
            if bad <= a.show:
                print(f"MISMATCH {f}: {why[0]}: {why[1]}")
    proc.wait()
    print(f"files={n} mismatches={bad} both_err={both_err} add_signals={dict(sorted(sig.items()))}")
    sys.exit(1 if bad or proc.returncode else 0)


if __name__ == "__main__":
    main()

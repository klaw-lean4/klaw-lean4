#!/usr/bin/env python3
"""klaw-audit(Rust) 와 ksem/source_audit.py(파이썬) 대조기 (#180).

  compare.py fuzz [--seed N] [--count N] [--base FILE...]
      손으로 쓴 깨진 XML 과 무작위 변형 XML 을 만들어, 파일마다 Rust 스캐너 판정
      (`klaw-audit scan`, 파이썬으로 미루지 않음)과 파이썬 `_scan_xml` 을 견준다.
      불일치 = Rust 가 유효라고 했는데 파이썬이 오류를 냈거나, 둘 다 유효인데 (뿌리, 요소 수, 글자 수)가 다름.
      Rust 가 미룬 파일은 불일치가 아니다(파이썬이 다시 읽으므로). 미룬 비율도 보인다.

  compare.py snap SNAPDIR [--jobs N] [--semantic-scope S]...
      같은 스냅샷에 파이썬 source_audit.py 와 klaw-audit 를 돌려 source_audit.json 바이트,
      표준 출력, 종료 코드를 견준다. 시간과 최대 RSS(/usr/bin/time)를 함께 적는다.

출력 끝줄: cases=N mismatches=M. 불일치가 있으면 종료 코드 1.
"""

from __future__ import annotations

import argparse
import json
import os
import random
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
KSEM = ROOT / "ksem"
def _ws_bin(name):
    import os
    exe = name + (".exe" if os.name == "nt" else "")
    here = Path(__file__).resolve().parent
    ws = here.parent / "target" / "release" / exe
    if ws.is_file():
        return ws
    cr = here / "target" / "release" / exe
    return cr if cr.is_file() else ws

BIN = _ws_bin("klaw-audit")
sys.path.insert(0, str(KSEM))

import source_audit  # noqa: E402

HAND = [
    b"", b" ", b"<a/>", b"<a></a>", b"<a>x</a>", b"<a>x</b>", b"<a>", b"</a>", b"<a/><b/>",
    b"<a/>x", b"x<a/>", b"<a/>\n<!-- c -->\n", b"<a/><!-- c -- d -->", b"<a><!---></a>",
    b"<a><!----></a>", b"<a><!-- a --->x</a>", b"<a>]]></a>", b"<a>]]&gt;</a>", b"<a>]</a>",
    b"<a>&lt;&gt;&amp;&apos;&quot;</a>", b"<a>&nbsp;</a>", b"<a>&foo;</a>", b"<a>&#65;</a>",
    b"<a>&#x41;</a>", b"<a>&#X41;</a>", b"<a>&#0;</a>", b"<a>&#x110000;</a>", b"<a>&#xD800;</a>",
    b"<a>&#xFFFE;</a>", b"<a>&#99999999999999999999;</a>", b"<a>&#;</a>", b"<a>&#x;</a>",
    b"<a>& b</a>", b"<a>&amp</a>", b"<a>&#13;</a>", b"<a>x&#13;</a>", b"<a>\r\nx\r\n</a>",
    b"<a>x\r</a>", b"<a>x\r<!---->\ny</a>", b"<a>x\r&#10;</a>", b"<a><![CDATA[x\r\ny]]></a>",
    b"<a><![CDATA[ ]]></a>", b"<a><![CDATA[<>&]]></a>", b"<a><![CDATA[x</a>", b"<a><![cdata[x]]></a>",
    b"<a x='1'/>", b'<a x="1" x="2"/>', b'<a x="1"y="2"/>', b'<a x=1/>', b'<a x="<"/>',
    b'<a x="&foo;"/>', b'<a x="&amp;"/>', b'<a x = "1" />', b'<a x="1"/ >', b"< a/>", b"<a / >",
    b"<1a/>", b"<-a/>", b"<a.b-c_d1/>", b"<_/>", b"<a:b/>", b"<a xmlns='u'/>", b"<a xmlns:p='u'><p:b/></a>",
    b"<p:a/>", b'<a b:c="1"/>', b"<\xea\xb0\x80/>", "<법령 키=\"1\"><조문>본문</조문></법령>".encode(),
    "<a·b/>".encode(), "<〇/>".encode(), "<à/>".encode(), "<À/>".encode(),
    b"<a>\x00</a>", b"<a>\x01</a>", b"<a>\x0b</a>", b"<a>\x1c</a>", b"<a>\x7f</a>", b"<a>\xc2\x85</a>",
    b"<a>\xef\xbf\xbe</a>", b"<a>\xef\xbf\xbf</a>", b"<a>\xed\xa0\x80</a>", b"<a>\xff</a>", b"<a>\xc3</a>",
    b"<a>\xc0\xaf</a>", b"<a>\xf4\x90\x80\x80</a>", b"<a>\xf0\x9f\x98\x80</a>",
    "<a>　</a>".encode(), "<a> x </a>".encode(), "<a> </a>".encode(), "<a>   </a>".encode(),
    b"\xef\xbb\xbf<a/>", b"\xef\xbb\xbf\xef\xbb\xbf<a/>", b"\xff\xfe<\x00a\x00/\x00>\x00", b"\xfe\xff\x00<\x00a\x00/\x00>",
    b'<?xml version="1.0"?><a/>', b'<?xml version="1.0" encoding="UTF-8"?><a/>',
    b'<?xml version="1.0" encoding="utf-8" standalone="yes"?><a/>', b"<?xml version='1.0' encoding='euc-kr'?><a>\xb0\xa1</a>",
    b'<?xml version="1.1"?><a/>', b'<?xml encoding="UTF-8"?><a/>', b'<?xml version="1.0" standalone="maybe"?><a/>',
    b'<?xml version="1.0" standalone="yes" encoding="UTF-8"?><a/>', b' <?xml version="1.0"?><a/>',
    b'<?xml version="1.0"?><?xml version="1.0"?><a/>', b'<?xml version="1.0"encoding="UTF-8"?><a/>',
    b'<?xml version="1.0" ?><a/>', b'<?xml  version = "1.0"  ?><a/>', b'<?XML version="1.0"?><a/>',
    b'<?pi x?><a/>', b"<a><?pi x?></a>", b"<a/><?pi?>", b"<a><?xml x?></a>",
    b"<!DOCTYPE a><a/>", b'<!DOCTYPE a [<!ENTITY e "x">]><a>&e;</a>', b"<!DOCTYPE a SYSTEM 'x.dtd'><a>&e;</a>",
    b"<a><b><c/></b></a>", b"<a> <b> x </b> y <c/> </a>", b"<a>\t\n</a>", b"<a><b/>tail</a>",
    b"<a><!-- x -->y<!-- z -->w</a>", b"<a>x<!-- --></a>", b"<a/>\n\n", b"<a/>\x00", b"<a/></a>",
    b"<a><b></a></b>", b"<a></a >", b"<a></ a>", b"<a></a\n>", b"<a>\r</a>", b"<a\r\nx='1'\r\n/>",
    b"<a>" + b"x" * 70000 + b"</a>", b"<a>" + b"<b>y</b>" * 5000 + b"</a>",
]

TOKENS = [
    b"<", b">", b"&", b"]]>", b"<!--", b"-->", b"--", b"\x00", b"\x01", b"\r", b"\r\n", b"&#0;",
    b"&#x110000;", b"&foo;", b"&amp;", b"&#13;", b'"', b"'", b"</x>", b"<x>", b"<x/>", b"\xef\xbf\xbe",
    b"\xff", b"\xc3", b" ", b"<![CDATA[", b"]]", b"<?pi?>", b"<!DOCTYPE a>", b' xmlns="u"', b"a:b",
    "　".encode(), " ".encode(), " ".encode(), b"=", b"/", "가".encode(), "·".encode(),
    b' z="1"', b"\t", b"&#x85;", b"&lt;",
    b"<!-- c -->", b"<![CDATA[ q ]]>", b"<![CDATA[\r\n]]>", b"x", "\u2003".encode(), "\u0085".encode(),
    b"&#x3000;", b"&#32;", b"\r\r\n", "\u1680".encode(), "\U0001F600".encode(),
]

BASES = [
    "<법령 법령키=\"1\">\n<기본정보>\n<법령명_한글><![CDATA[어떤 법]]></법령명_한글>\n<공포일자>20200101</공포일자>\n</기본정보>\n"
    "<조문>\n<조문단위 조문키=\"0001001\">\n<조문내용>제1조(목적) 이 법은 &lt;무엇&gt;을 정한다.</조문내용>\n"
    "<항><항번호>①</항번호><항내용>\r\n  본문 　</항내용></항>\n</조문단위>\n</조문>\n</법령>\n",
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<root a='1' b=\"2\">\n <x>1</x> t <y/> u <!-- c --> v\n <z>&#44032;&#x3000;</z>\n</root>\n",
]


TEXT_BITS = [
    "x", "가나", " ", "\t", "\n", "\r", "\r\n", "\u3000", "\u00a0", "\u2028", "\u0085", "\u2003", "\U0001F600",
    "&amp;", "&lt;", "&#32;", "&#13;", "&#x3000;", "&#xAC00;", "<!-- c -->", "<![CDATA[ ]]>", "<![CDATA[y\r\n]]>",
    "<![CDATA[\u3000]]>", "]", ">", "'", '"',
]
NAMES = ["a", "b_1", "법령", "조문단위", "x.y-z", "漢字", "_"]


def gen_doc(rng: random.Random, depth: int = 0) -> str:
    """파이썬이 대부분 받아들일 무작위 문서(글자 수 집계 검증용)."""
    def text():
        return "".join(rng.choice(TEXT_BITS) for _ in range(rng.randint(0, 4)))

    def elem(d):
        n = rng.choice(NAMES)
        attrs = "".join(f' k{i}={q}{rng.choice(["v", "&amp;", "가", ""])}{q}'
                        for i, q in enumerate(rng.choice(["\"", "'"]) for _ in range(rng.randint(0, 2))))
        if d > 4 or rng.random() < 0.2:
            return f"<{n}{attrs}{rng.choice(['/', ' /'])}>"
        kids = "".join(text() + elem(d + 1) for _ in range(rng.randint(0, 3)))
        return f"<{n}{attrs}>{kids}{text()}</{n}{rng.choice(['', ' ', chr(10)])}>"

    head = rng.choice(["", '<?xml version="1.0" encoding="UTF-8"?>\n', "\ufeff", "<!-- h -->\n", "\r\n"])
    return head + elem(0) + rng.choice(["", "\n", "\r\n", " <!-- t -->\n"])


def mutate(rng: random.Random, data: bytes) -> bytes:
    data = bytearray(data)
    for _ in range(rng.choice((1, 1, 1, 2, 3))):
        op = rng.random()
        pos = rng.randint(0, len(data))
        if op < 0.5:
            data[pos:pos] = rng.choice(TOKENS)
        elif op < 0.75:
            data[pos:pos + rng.randint(1, 4)] = b""
        elif op < 0.9 and data:
            data[pos:pos + 1] = bytes([rng.randrange(256)])
        else:
            n = rng.randint(1, 20)
            data[pos:pos] = data[pos:pos + n]
    return bytes(data)


def rust_scan(files: list[str]) -> list[dict]:
    out = []
    for i in range(0, len(files), 2000):
        r = subprocess.run([str(BIN), "scan", *files[i:i + 2000]], capture_output=True, check=True)
        out.extend(json.loads(line) for line in r.stdout.decode().splitlines())
    return out


def cmd_fuzz(a) -> int:
    rng = random.Random(a.seed)
    tmp = Path(tempfile.mkdtemp(prefix="klaw-audit-fuzz-", dir=a.tmp))
    bases = [b.encode() for b in BASES] + [Path(p).read_bytes() for p in a.base]
    bases += [gen_doc(rng).encode() for _ in range(50)]
    cases: list[bytes] = list(HAND)
    for _ in range(a.count):
        cases.append(mutate(rng, rng.choice(bases)))
    for b in bases:
        cases.append(b)
    for _ in range(a.count // 4):
        cases.append(gen_doc(rng).encode())
    files = []
    for i, c in enumerate(cases):
        p = tmp / f"c{i:06d}.xml"
        p.write_bytes(c)
        files.append(str(p))
    rs = rust_scan(files)
    mism = deferred = py_valid = py_invalid = defer_valid = 0
    shown = 0
    reasons: dict[str, int] = {}
    for f, r in zip(files, rs):
        try:
            root, el, ch, err = source_audit._scan_xml(f)
        except Exception as exc:  # 파이썬도 잡지 못하는 예외(예: 다중 바이트 인코딩 선언)
            root, el, ch, err = "", 0, 0, f"uncaught {type(exc).__name__}: {exc}"
        if err:
            py_invalid += 1
        else:
            py_valid += 1
        if "defer" in r:
            deferred += 1
            if not err:
                defer_valid += 1
                reasons[r["defer"]] = reasons.get(r["defer"], 0) + 1
            continue
        bad = bool(err) or (r["root"], r["elements"], r["chars"]) != (root, el, ch)
        if bad:
            mism += 1
            if shown < 10:
                shown += 1
                print(f"MISMATCH {f}: rust={r} py={(root, el, ch, err)} data={Path(f).read_bytes()[:200]!r}")
    print(f"python valid={py_valid} invalid={py_invalid}; rust deferred={deferred} "
          f"(of which python-valid={defer_valid}), rust decided={len(files) - deferred}")
    print(f"python-valid deferred by reason: {dict(sorted(reasons.items()))}")
    print(f"cases={len(files)} mismatches={mism}")
    if not mism:
        subprocess.run(["rm", "-rf", str(tmp)])
    return 1 if mism else 0


def timed(cmd: list[str], log: Path) -> tuple[subprocess.CompletedProcess, str]:
    r = subprocess.run(["/usr/bin/time", "-o", str(log), "-f", "%e s %M KB", *cmd], capture_output=True)
    return r, log.read_text().strip().splitlines()[-1]


def cmd_snap(a) -> int:
    tmp = Path(tempfile.mkdtemp(prefix="klaw-audit-snap-", dir=a.tmp))
    extra = []
    for s in a.semantic_scope:
        extra += ["--semantic-scope", s]
    py_out, rs_out = tmp / "py", tmp / "rs"
    pr, pt = timed([sys.executable, str(KSEM / "source_audit.py"), "--snap", a.snap, "--out", str(py_out),
                    "--jobs", str(a.jobs), *extra], tmp / "pt")
    rr, rt = timed([str(BIN), "--snap", a.snap, "--out", str(rs_out), "--jobs", str(a.jobs),
                    "--ksem", str(KSEM), *extra], tmp / "rt")
    print(f"python: {pt}  exit={pr.returncode}")
    print(f"rust:   {rt}  exit={rr.returncode}  {rr.stderr.decode().strip()}")
    mism = 0
    pj = (py_out / "source_audit.json").read_bytes()
    rj = (rs_out / "source_audit.json").read_bytes()
    checks = [("source_audit.json", pj, rj), ("stdout", pr.stdout, rr.stdout),
              ("exit", str(pr.returncode).encode(), str(rr.returncode).encode())]
    for name, x, y in checks:
        if x != y:
            mism += 1
            print(f"MISMATCH {name}")
            if name == "source_audit.json":
                first_diff(json.loads(x), json.loads(y), "$")
    if json.loads(pj) != json.loads(rj):
        print("decoded values differ")
    d = json.loads(pj)
    print(f"categories={d['category_count']} invalid={d['invalid_xml_files']} files="
          f"{sum(c['body']['files'] + c['list']['files'] for c in d['categories'].values())}")
    print(f"cases={len(checks)} mismatches={mism}")
    if not mism:
        subprocess.run(["rm", "-rf", str(tmp)])
    return 1 if mism else 0


def first_diff(x, y, path):
    if type(x) is not type(y):
        print(f"  {path}: {x!r} != {y!r}")
        return True
    if isinstance(x, dict):
        if list(x) != list(y):
            print(f"  {path}: keys {list(x)} != {list(y)}")
            return True
        return any(first_diff(x[k], y[k], f"{path}.{k}") for k in x)
    if isinstance(x, list):
        if len(x) != len(y):
            print(f"  {path}: len {len(x)} != {len(y)}")
            return True
        return any(first_diff(u, v, f"{path}[{i}]") for i, (u, v) in enumerate(zip(x, y)))
    if x != y:
        print(f"  {path}: {x!r} != {y!r}")
        return True
    return False


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--tmp", default=None, help="임시 디렉터리를 만들 곳")
    sub = ap.add_subparsers(dest="cmd", required=True)
    f = sub.add_parser("fuzz")
    f.add_argument("--seed", type=int, default=180)
    f.add_argument("--count", type=int, default=20000)
    f.add_argument("--base", nargs="*", default=[])
    s = sub.add_parser("snap")
    s.add_argument("snap")
    s.add_argument("--jobs", type=int, default=2)
    s.add_argument("--semantic-scope", action="append", default=[])
    a = ap.parse_args()
    return cmd_fuzz(a) if a.cmd == "fuzz" else cmd_snap(a)


if __name__ == "__main__":
    raise SystemExit(main())

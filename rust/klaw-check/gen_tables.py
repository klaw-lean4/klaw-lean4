#!/usr/bin/env python3
"""파이썬 str.isprintable() 이 False 인 글자 구간표(src/nonprint.rs)를 만든다. repr() 흉내에 쓴다.
파이썬(유니코드) 판이 바뀌면 다시 돌린다: python3 rust/klaw-check/gen_tables.py"""
import os, sys, unicodedata
HERE = os.path.dirname(os.path.abspath(__file__))
rs, start = [], None
for c in range(0x110000):
    np_ = not chr(c).isprintable()
    if np_ and start is None:
        start = c
    elif not np_ and start is not None:
        rs.append((start, c - 1)); start = None
if start is not None:
    rs.append((start, 0x10FFFF))
with open(os.path.join(HERE, "src", "nonprint.rs"), "w") as f:
    f.write(f"// gen_tables.py 가 만든 파일. 손으로 고치지 않는다. Python {sys.version.split()[0]}, Unicode {unicodedata.unidata_version}\n")
    f.write("pub const NONPRINT: &[(u32, u32)] = &[\n")
    for lo, hi in rs:
        f.write(f"    (0x{lo:X}, 0x{hi:X}),\n")
    f.write("];\n")
print(len(rs), "ranges")

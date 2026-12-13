#!/usr/bin/env python3
"""파이썬의 유니코드 판정 표를 Rust 로 내보낸다: isspace, \\d(isdecimal)와 그 값, isprintable(repr 용)."""
import sys, unicodedata

def ranges(pred):
    out, start = [], None
    for cp in range(0x110000):
        ok = pred(cp)
        if ok and start is None:
            start = cp
        elif not ok and start is not None:
            out.append((start, cp - 1)); start = None
    if start is not None:
        out.append((start, 0x10FFFF))
    return out

def is_sur(cp):
    return 0xD800 <= cp <= 0xDFFF

space = ranges(lambda c: not is_sur(c) and chr(c).isspace())
nonprint = ranges(lambda c: is_sur(c) or not chr(c).isprintable())
# 십진 숫자: 값이 1씩 늘어나는 구간 (시작, 끝, 시작값)
dec = []
for cp in range(0x110000):
    if is_sur(cp) or not chr(cp).isdecimal():
        continue
    v = unicodedata.decimal(chr(cp))
    if dec and dec[-1][1] == cp - 1 and dec[-1][2] + (cp - dec[-1][0]) == v:
        dec[-1][1] = cp
    else:
        dec.append([cp, cp, v])

def emit(name, rs):
    print(f"pub const {name}: &[(u32, u32)] = &[")
    for a, b in rs:
        print(f"    (0x{a:X}, 0x{b:X}),")
    print("];")

print(f"// 자동 생성: gen_tables.py (Python {sys.version.split()[0]}, Unicode {unicodedata.unidata_version}). 손으로 고치지 않는다.")
emit("SPACE", space)
emit("NONPRINT", nonprint)
print("pub const DECIMAL: &[(u32, u32, u32)] = &[")
for a, b, v in dec:
    print(f"    (0x{a:X}, 0x{b:X}, {v}),")
print("];")

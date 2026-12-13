#!/usr/bin/env python3
"""파이썬 str 의 유니코드 판정(isspace, isdecimal, isdigit, isalnum)을 Rust 표로 옮긴다.
(klaw-xml/gen_tables.py 를 복사하고 정규식 \\b 용 WORD 표를 더했다.)

python3 gen_tables.py > src/pytables.rs
파이썬 판(유니코드 판)이 바뀌면 다시 만든다. re 의 \\s, \\d 도 같은 판정을 쓴다.
"""
import sys, unicodedata

def ranges(pred):
    out, lo = [], None
    for c in range(0x110000):
        ok = pred(chr(c)) if not (0xD800 <= c <= 0xDFFF) else False
        if ok and lo is None:
            lo = c
        elif not ok and lo is not None:
            out.append((lo, c - 1)); lo = None
    if lo is not None:
        out.append((lo, 0x10FFFF))
    return out

def dec_ranges():
    # (lo, hi, lo 의 값): 값이 1씩 늘어나는 연속 구간
    out = []
    for c in range(0x110000):
        if 0xD800 <= c <= 0xDFFF or not chr(c).isdecimal():
            continue
        v = unicodedata.decimal(chr(c))
        if out and out[-1][1] == c - 1 and out[-1][2] + (c - out[-1][0]) == v:
            out[-1] = (out[-1][0], c, out[-1][2])
        else:
            out.append((c, c, v))
    return out

def emit(name, rs):
    print(f"pub const {name}: &[(u32, u32)] = &[")
    for lo, hi in rs:
        print(f"    (0x{lo:X}, 0x{hi:X}),")
    print("];")

print(f"// 자동 생성: gen_tables.py (Python {sys.version.split()[0]}, Unicode {unicodedata.unidata_version}). 손으로 고치지 않는다.")
emit("SPACE", ranges(str.isspace))
emit("DIGIT", ranges(str.isdigit))
# re 의 단어 글자(\\w, \\b): isalnum() 이거나 "_"
emit("WORD", ranges(lambda c: c.isalnum() or c == "_"))
print("pub const DECIMAL: &[(u32, u32, u32)] = &[")
for lo, hi, v in dec_ranges():
    print(f"    (0x{lo:X}, 0x{hi:X}, {v}),")
print("];")

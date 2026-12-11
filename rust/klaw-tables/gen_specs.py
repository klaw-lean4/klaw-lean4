#!/usr/bin/env python3
"""ksem/kequiv.py 의 PAIR_SPECS 를 Rust 상수로 옮긴다.

python3 gen_specs.py > src/specs.rs
kequiv.PAIR_SPECS 가 바뀌면 다시 만든다 (compare.py 가 같은지 확인한다).
"""
import json, os, sys
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "ksem"))
import kequiv

def s(v):
    return json.dumps(v, ensure_ascii=False)

def key(k):
    law, art, para, item, box = k
    return f"({s(law)}, {art}, {para}, {item}, {box})"

print("// 자동 생성: gen_specs.py (ksem/kequiv.py PAIR_SPECS). 손으로 고치지 않는다.")
print("pub type Key = (&'static str, i64, i64, i64, usize);")
print("pub const PAIR_SPECS: &[(Key, Key, &str, (&str, &str), (&str, &str))] = &[")
for nk, lk, rel, nf, lf in kequiv.PAIR_SPECS:
    print(f"    ({key(nk)}, {key(lk)}, {s(rel)}, ({s(nf[0])}, {s(nf[1])}), ({s(lf[0])}, {s(lf[1])})),")
print("];")

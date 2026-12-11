"""파이썬의 유니코드 판정(str.isspace, 십진 숫자 Nd 와 그 값)을 src/pytables.rs 로 옮긴다.
파이썬(유니코드) 판이 바뀌면 다시 돌린다: python3 gen_tables.py > src/pytables.rs"""
import sys, unicodedata
ws = [c for c in range(0x110000) if chr(c).isspace()]
zeros = [c for c in range(0x110000) if unicodedata.decimal(chr(c), -1) == 0]
dec = [c for c in range(0x110000) if chr(c).isdecimal()]
assert sorted(z + d for z in zeros for d in range(10)) == dec  # 십진 숫자는 0~9 열 개씩 이어진 묶음
print(f"// 생성: gen_tables.py (Python {sys.version.split()[0]}, Unicode {unicodedata.unidata_version}). 손으로 고치지 않는다.")
print("/// str.isspace() 가 True 인 글자")
print("pub const PY_SPACE: &[u32] = &[" + ", ".join(hex(c) for c in ws) + "];")
print("/// 십진 숫자 묶음의 0 자리 (묶음마다 0..9 가 이어진다)")
print("pub const PY_DEC_ZERO: &[u32] = &[" + ", ".join(hex(c) for c in zeros) + "];")

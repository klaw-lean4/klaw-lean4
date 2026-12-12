"""[4c deleg], [4f amend], [4e quorum] 추가 테이블 검사 실행기.

klaw-pipeline 의 stage_tables 단계에서 호출되어 kdeleg, kamend_impact, kquorum 을 실행하고
표준 출력 로그 및 생성된 Lean 모듈 목록을 반환한다.
"""
from __future__ import annotations

import argparse
from collections import Counter
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
if HERE not in sys.path:
    sys.path.insert(0, HERE)

import kdeleg
import kamend_impact
import kquorum
from klawc import write_if_changed


def run_extra(laws_jsonl: str, out_dir: str, no_lean: bool = False, date: str = "") -> list[str]:
    wif = None if no_lean else write_if_changed
    with open(laws_jsonl, "r", encoding="utf-8") as f:
        laws = [json.loads(line) for line in f if line.strip()]

    os.makedirs(out_dir, exist_ok=True)
    all_mods = []

    # 1. kdeleg [4c deleg]
    drs, dwhy, dmods = kdeleg.run(laws, out_dir, wif, date)
    all_mods.extend(dmods)
    print(kdeleg.summary(drs, dwhy))

    # 2. kamend_impact [4f amend]
    ais, ast, amods = kamend_impact.run(laws, out_dir, wif)
    all_mods.extend(amods)
    ac = ast["classifications"]
    print(f"[4f amend] 숫자 개정 {len(ais)}건: " + ", ".join(f"{k} {ac[k]}" for k in sorted(ac)))

    # 3. kquorum [4e quorum]
    qps, qwhy, qmods = kquorum.run(laws, out_dir, wif)
    all_mods.extend(qmods)
    qrel = Counter(p["relation"] for p in qps)
    print(f"[4e quorum] 특칙·원칙 비율 요건 {len(qps)}짝 대조: " + ", ".join(f"{k} {qrel[k]}" for k in ("same", "wider", "narrower", "apart"))
          + (" (읽지 못함: " + ", ".join(f"{k} {v}" for k, v in sorted(qwhy.items()) if k != "outOfScope") + f"; 범위 밖 {qwhy['outOfScope']})" if qwhy else ""))

    if all_mods:
        print("__MODS__:" + json.dumps(all_mods))
    return all_mods


def main():
    parser = argparse.ArgumentParser(description="Run kdeleg, kamend_impact, kquorum")
    parser.add_argument("--laws", required=True, help="Path to laws.jsonl")
    parser.add_argument("--out", required=True, help="Output directory")
    parser.add_argument("--no-lean", action="store_true", help="Do not write Lean files")
    parser.add_argument("--date", default="", help="Date cutoff")
    args = parser.parse_args()
    run_extra(args.laws, args.out, no_lean=args.no_lean, date=args.date)


if __name__ == "__main__":
    main()

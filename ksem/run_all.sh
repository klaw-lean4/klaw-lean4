#!/usr/bin/env bash
# 합친 컴파일러 전체 실행: 맥북 프런트엔드·링커(+z3·Lean 백엔드) → ksem 문장층·검사기(+Lean) → 교차 리포트
# 사용: ksem/run_all.sh [스냅샷 디렉터리 (기본 raw/2026-12-09)]
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
if [ -d "$ROOT/.venv/bin" ]; then export PATH="$ROOT/.venv/bin:$PATH"; fi
export PATH="$HOME/.elan/bin:$PATH"
SNAP="${1:-$ROOT/raw/2026-12-09}"
OUT="$ROOT/build"
mkdir -p "$OUT/fe" "$OUT/sem"
python3 "$ROOT/compiler/build.py" --snapshot "$SNAP" --out "$OUT/fe"
python3 -c "import sys; sys.path.insert(0,'$ROOT/compiler'); import backend; backend.main('$OUT/fe','$ROOT/lean')" || echo "z3 백엔드 생략 (z3 없음)"
python3 "$ROOT/ksem/klawc.py" all --raw "$SNAP/law/body" --out "$OUT/sem" --date "$(date +%Y%m%d)"
( cd "$OUT/sem/lean" 2>/dev/null && lake build 2>&1 | tail -20 > "$OUT/sem/lake.log" ) || true
python3 "$ROOT/ksem/merge_report.py" --fe "$OUT/fe" --sem "$OUT/sem" --out "$OUT/REPORT.md" --lean-log "$OUT/sem/lake.log"

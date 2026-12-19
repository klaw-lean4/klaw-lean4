#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

# 백그라운드 검사 정리(abort_pending_checks)를 신호·EXIT 경로에서 쓸 수 있게
# 라이브러리를 불러온다 (#917). queue_check 자체의 실사용처는 아직 테스트뿐이며,
# 이 연결은 대기 중 검사가 있을 때 후손까지 정리하는 안전망이다.
# shellcheck disable=SC1091
source "$ROOT/scripts/check_runner.sh"

# 임시 로그는 오류·신호로 빠지든 항상 정리하고, 정리 실패는 성공으로 덮지 않는다 (#917).
tmp_log=""
cleanup_check() {
  local st=$?
  if ! abort_pending_checks; then
    echo "ERROR: 백그라운드 검사 후손 정리 실패" >&2
    [ "$st" -eq 0 ] && st=1
  fi
  if [ -n "$tmp_log" ]; then
    if ! rm -f -- "$tmp_log"; then
      echo "ERROR: 임시 로그 삭제 실패: $tmp_log" >&2
      [ "$st" -eq 0 ] && st=1
    fi
  fi
  exit "$st"
}
trap cleanup_check EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP

echo "[check] 1. bash -n on scripts/"
for sh in scripts/*.sh; do
  [ -f "$sh" ] && bash -n "$sh"
done

echo "[check] 2. Lean banned tokens / opaque / import check"
if grep -rnE "(^\s*(axiom|opaque)\s+|\b(sorry|admit)\b|implemented_by)" lean/KLawC/ lean/KLawC.lean 2>/dev/null | grep -vE "^[^:]+:[0-9]+:\s*--"; then
  echo "ERROR: banned Lean token found in lean/" >&2
  exit 1
fi

echo "[check] 3. cargo build --locked --workspace"
cargo build --locked --workspace

echo "[check] 4. cargo test --locked --workspace"
cargo test --locked --workspace

echo "[check] 4b. bash tests/test_lake_gate_unit.sh"
bash tests/test_lake_gate_unit.sh

echo "[check] 4c. bash tests/test_check_runner.sh"
bash tests/test_check_runner.sh

if command -v node >/dev/null 2>&1 && [ -f tests/test_github_scripts.mjs ]; then
  echo "[check] 5. node --test tests/test_github_scripts.mjs"
  node --test tests/test_github_scripts.mjs
fi

echo "[check] 6. Lean build (lean/)"
if [ -x scripts/lake_gate.sh ]; then
  tmp_log="$(mktemp)" || { echo "ERROR: 임시 로그 생성 실패" >&2; exit 1; }
  [ -n "$tmp_log" ] && [ -f "$tmp_log" ] || { echo "ERROR: mktemp 가 빈 경로를 냄" >&2; exit 1; }
  bash scripts/lake_gate.sh lean "$tmp_log"
  rm -f -- "$tmp_log" || { echo "ERROR: 임시 로그 삭제 실패: $tmp_log" >&2; exit 1; }
  tmp_log=""
else
  (cd lean && lake build)
fi

echo "[check] 7. Pilot Lean build (pilot/)"
if [ -d pilot ]; then
  (cd pilot && lake build)
fi

echo "[check] 8. supply-chain-check (매니페스트·잠금 고정, #921)"
cargo run --locked --quiet --bin klaw-tools -- supply-chain-check --root .

echo "[check] 9. bash tests/test_install_pin.sh"
bash tests/test_install_pin.sh

echo "CHECK OK"

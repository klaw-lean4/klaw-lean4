#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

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
  LEAN_LOG="$(mktemp)"
  bash scripts/lake_gate.sh lean "$LEAN_LOG"
  rm -f "$LEAN_LOG"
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

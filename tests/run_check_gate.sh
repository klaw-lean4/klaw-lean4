#!/usr/bin/env bash
# tests/test_check_gate.sh 를 실제 Lean 툴체인으로 돌리는 진입점 (#873 리뷰).
#
# 게이트 변이 시험은 빌드된 커널(lean/)과 빌드된 생성 프로젝트(KLawC/Shards/*.lean)가
# 있어야 한다. 생성 프로젝트는 코퍼스 빌드 산출물이라 저장소에 없으므로, 커널 사본에
# 최소 샤드(S000, #audit_axioms 포함)를 얹어 합성한다. 샤드별 감사·부분일치 우회 같은
# 생성 프로젝트 변이는 이 최소 형상으로도 그대로 걸린다.
#
# lake 가 없으면 침묵 건너뛰지 않고 실패한다(INV-03). CI check 작업이 check.sh 뒤에
# 이 스크립트를 호출한다(lean/ 은 check.sh 6단계에서 이미 빌드됨).
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
export PATH="$HOME/.elan/bin:$PATH"
command -v lake >/dev/null 2>&1 || { echo "FAIL lake 가 없어 게이트 변이 시험을 돌릴 수 없음" >&2; exit 1; }

kernel="$root/lean"
if [ ! -d "$kernel/.lake" ]; then
  echo "[run_check_gate] 커널 빌드 (lean/)"
  (cd "$kernel" && lake build)
fi

tmp=$(mktemp -d) || { echo "FAIL mktemp 실패" >&2; exit 1; }
[ -n "$tmp" ] && [ -d "$tmp" ] || { echo "FAIL mktemp 가 빈 경로를 냄" >&2; exit 1; }
trap 'rm -rf "$tmp"' EXIT

gen="$tmp/gen"
cp -a "$kernel" "$gen"
mkdir -p "$gen/KLawC/Shards"
printf 'import KLawC.AuditCmd\n#audit_axioms\n' > "$gen/KLawC/Shards/S000.lean"
printf 'import KLawC.Shards.S000\n' >> "$gen/KLawC.lean"
echo "[run_check_gate] 생성 프로젝트 합성 빌드 (샤드 S000)"
(cd "$gen" && lake build)

bash "$root/tests/test_check_gate.sh" "$kernel" "$gen"

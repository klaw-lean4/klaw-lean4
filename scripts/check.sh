#!/usr/bin/env bash
# 전체 검사. 종료 코드 0 = 깨끗함. CI 와 PR 전에 돌린다.
set -uo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.elan/bin:$PATH"
fail=0

echo "== 1. Lean 소스의 금지 토큰"
banned='\bsorry\b|\badmit\b|native_decide|\+native|^\s*(@\[[^]]*\]\s*)?((private|protected|noncomputable)\s+)*axiom\b|implemented_by|@\[extern|\bunsafe\b|debug\.skipKernelTC|ofReduceBool|sorryAx|\bpartial\s+def\b'
if grep -rnP "$banned" lean pilot --include='*.lean' | grep -v '^lean/KLawC/AuditCmd.lean:'; then
  echo "FAIL: 금지 토큰"; fail=1
fi
if grep -rnP "native_decide|sorry|axiom |opaque |unsafe " ksem/*.py | grep -vP '^\S+:\d+:\s*#|"""|금지|막는다|sorryAx|# ' | grep -P "lines\.append|L\.append|f\"" ; then
  echo "FAIL: 생성기가 금지 토큰을 낼 수 있음"; fail=1
fi

echo "== 2. opaque 는 Core/OpenTexture.lean 에서만"
if grep -rnP '^\s*((private|protected|noncomputable)\s+)*opaque\b' lean --include='*.lean' | grep -v '^lean/KLawC/Core/OpenTexture.lean:'; then
  echo "FAIL: OpenTexture 밖의 opaque"; fail=1
fi

echo "== 3. 모든 모듈이 루트에서 import 됨"
for f in $(cd lean && find KLawC -name '*.lean' | sort); do
  m=$(echo "${f%.lean}" | tr / .)
  case "$m" in KLawC.AuditCmd) continue;; esac
  grep -rqx "import $m" lean/KLawC.lean lean/KLawC/*.lean lean/KLawC/Core.lean lean/KLawC/Theories.lean 2>/dev/null \
    || { echo "FAIL: $m 이 어디서도 import 되지 않음"; fail=1; }
done

echo "== 4. Python 회귀 테스트"
python3 -I tests/test_regressions.py || fail=1
python3 -I tests/test_analysis.py || fail=1
(cd compiler && python3 tests.py) || fail=1
python3 ksem/kfine.py || fail=1

echo "== 5. Lean 커널 빌드 + 공리 감사"
mkdir -p lean/.lake
(cd lean && lake build 2>&1) | tee lean/.lake/check.log | grep -E '^(error|warning)' -A6 || true
grep -q "Build completed successfully" lean/.lake/check.log || { echo "FAIL: 빌드 실패"; fail=1; }
grep -q "axiom audit ok" lean/.lake/check.log || { echo "FAIL: 공리 감사가 ok 를 내지 않음"; fail=1; }
grep -q "declaration uses" lean/.lake/check.log && { echo "FAIL: sorry 사용"; fail=1; }

echo "== 6. 견본으로 끝에서 끝까지 (생성 코드도 공리 감사)"
out=$(mktemp -d)
python3 ksem/klawc.py all --raw tests/samples/sample --out "$out" > "$out/log.txt" 2>&1 || { cat "$out/log.txt"; fail=1; }
(cd "$out/lean" && lake build 2>&1) > "$out/lake.txt"
grep -q "axiom audit ok" "$out/lake.txt" || { tail -20 "$out/lake.txt"; echo "FAIL: 생성 프로젝트 감사"; fail=1; }
[ "$(wc -l < "$out/quantity_conflicts.jsonl")" -eq 1 ] && grep -q '"grade": "B"' "$out/quantity_conflicts.jsonl" \
  || { echo "FAIL: 견본의 임기 모순(정보공개심의위원회 2년 vs 3년)을 B로 못 찾음 (재현율)"; fail=1; }
python3 ksem/granularity.py "$out" --jobs 1 > "$out/granularity.json" || { echo "FAIL: 세분도 측정"; fail=1; }

echo "== 7. 시범판 빌드"
(cd pilot && lake build 2>&1 | tail -1) | grep -q "successfully" || { echo "FAIL: pilot"; fail=1; }

echo "== 7b. 파이썬이 만든 Farkas 인증서를 Lean 커널이 다시 확인"
fk=$(mktemp -d)
python3 -I -c "
import sys; sys.path.insert(0, 'ksem'); import analysis as an
cons = [([1, 0], 3), ([-1, 1], -5), ([0, -1], 0)]
edges = [(0, 1, -10), (1, 0, 5)]; cyc = an.negative_cycle(2, edges)
print('import KLawC.Core.Farkas')
print(an.lean_farkas('gen_fm', cons, an.fourier_motzkin(cons, 2)))
print(an.lean_farkas('gen_bf', an.diff_to_lin(2, edges), [1 if k in cyc else 0 for k in range(2)]))
print('#print axioms gen_fm')
" > "$fk/Gen.lean"
(cd lean && lake env lean "$fk/Gen.lean" 2>&1) > "$fk/out.txt"
if grep -q error "$fk/out.txt" || grep -q sorryAx "$fk/out.txt"; then cat "$fk/out.txt"; echo "FAIL: Farkas 인증서"; fail=1; fi

echo "== 8. REVIEW 태그에는 이슈 번호가 있어야 함"
if grep -rnP --include='*.lean' -e '-- REVIEW(?!: #\d+)' lean pilot; then echo "FAIL: 번호 없는 REVIEW 태그"; fail=1; fi

if [ "$fail" -ne 0 ]; then echo "CHECK FAILED"; exit 1; fi
grep "axiom audit ok" lean/.lake/check.log | tail -1
echo "CHECK OK"

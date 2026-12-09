#!/usr/bin/env bash
# 전체 검사. 종료 코드 0 = 깨끗함. CI 와 PR 전에 돌린다.
set -uo pipefail
cd "$(dirname "$0")/.."
[ -d "$PWD/.venv/bin" ] && export PATH="$PWD/.venv/bin:$PATH"
export PATH="$HOME/.elan/bin:$PATH"
fail=0

echo "== 1. Lean 소스의 금지 토큰"
banned='\bsorry\b|\badmit\b|native_decide|\+native|^\s*(@\[[^]]*\]\s*)?((private|protected|noncomputable)\s+)*axiom\b|implemented_by|@\[extern|\bunsafe\b|debug\.skipKernelTC|ofReduceBool|sorryAx|\bpartial\s+(def|instance|theorem|abbrev)\b|\bLean\.trustCompiler\b'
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
python3 -I tests/test_audit_counterexamples.py || fail=1
python3 -I tests/test_analysis.py || fail=1
(cd compiler && python3 tests.py) || fail=1
python3 ksem/kfine.py || fail=1
python3 -I ksem/karith.py || fail=1
python3 -I ksem/kamend.py || fail=1
python3 -I ksem/fidelity.py || fail=1
python3 -I tests/test_benchmark.py || fail=1
python3 -I tests/test_perf_equiv.py || fail=1
python3 -I ksem/ktax.py || fail=1
python3 ksem/kcap.py || fail=1

echo "== 5. Lean 커널 빌드 + 공리 감사 + 커널 재검사(leanchecker --fresh)"
# 판정은 scripts/lake_gate.sh 한 곳에서: 종료 코드, 빌드 완료 줄, error·sorry·감사 FAILED 없음, 감사 ok
mkdir -p lean/.lake
bash scripts/lake_gate.sh lean lean/.lake/check.log "" --replay KLawC || { echo "FAIL: Lean 커널"; fail=1; }

echo "== 6. 견본으로 끝에서 끝까지 (생성 코드도 공리 감사)"
out=$(mktemp -d)
python3 ksem/klawc.py all --raw tests/samples/sample --out "$out" > "$out/log.txt" 2>&1 || { cat "$out/log.txt"; fail=1; }
# 샤드마다 감사 ok 가 따로 있어야 하고, 생성 코드도 leanchecker --fresh 로 다시 넣는다
bash scripts/lake_gate.sh "$out/lean" "$out/lake.txt" KLawC/Shards --replay KLawC || { echo "FAIL: 생성 프로젝트"; fail=1; }
[ "$(wc -l < "$out/quantity_conflicts.jsonl")" -eq 1 ] && grep -q '"grade": "B"' "$out/quantity_conflicts.jsonl" \
  || { echo "FAIL: 견본의 임기 모순(정보공개심의위원회 2년 vs 3년)을 B로 못 찾음 (재현율)"; fail=1; }
python3 ksem/granularity.py "$out" --jobs 1 > "$out/granularity.json" || { echo "FAIL: 세분도 측정"; fail=1; }
python3 -I -c "
import json, sys
s = json.load(open('$out/summary.json'))
sys.exit(0 if s['roundtrip_checked'] > 0 and s['roundtrip_checked'] == s['roundtrip_ok'] else 1)
" || { echo "FAIL: Text 층 왕복(파싱한 조·항·호·목을 이으면 원문 본문과 같아야 함)"; fail=1; }
# 두 구현(compiler/, ksem/)을 같은 견본에 돌려 교차 검증 리포트를 만든다
mkdir -p "$out/snap/law/body"
python3 -I -c "
import glob, json, os, shutil
for f in sorted(glob.glob('tests/samples/sample/*.xml')):
    sid = os.path.splitext(os.path.basename(f))[0]
    shutil.copy(f, '$out/snap/law/body/' + sid + '.xml')
    open('$out/snap/law/manifest.jsonl', 'a').write(json.dumps({'serial': sid, 'name': sid}) + '\n')
"
python3 compiler/build.py --snapshot "$out/snap" --out "$out/fe" > /dev/null 2>&1 || { echo "FAIL: compiler/build.py"; fail=1; }
python3 ksem/merge_report.py --fe "$out/fe" --sem "$out" --out "$out/REPORT.md" > /dev/null 2>&1 && [ -s "$out/REPORT.md" ] \
  || { echo "FAIL: 두 구현 교차 검증 리포트"; fail=1; }

python3 scripts/render_review.py --build "$out" --out "$out/REVIEW_CARDS.md" > /dev/null && [ -s "$out/REVIEW_CARDS.md" ] \
  || { echo "FAIL: 검토 카드 생성"; fail=1; }
python3 scripts/render_review.py --diff "$out" "$out" --out "$out/DIFF.md" > /dev/null && [ -s "$out/DIFF.md" ] \
  || { echo "FAIL: 스냅샷 차이 보고서"; fail=1; }

echo "== 6b. 세법 견본: 누진 구간표와 위임 한도 (정상은 정리, 심어 둔 결함은 반례로)"
tx=$(mktemp -d)
python3 ksem/klawc.py all --raw tests/samples/sample_tax --out "$tx" --no-sem > "$tx/log.txt" 2>&1 || { cat "$tx/log.txt"; fail=1; }
bash scripts/lake_gate.sh "$tx/lean" "$tx/lake.txt" KLawC/Shards || { echo "FAIL: 구간표 생성 프로젝트"; fail=1; }
python3 -I -c "
import json, sys
ts = [json.loads(l) for l in open(sys.argv[1], encoding='utf-8')]
fs = [f for t in ts for f in t['faults']]
assert len(ts) == 2 and all(t['rows'] and not t['failed'] for t in ts), ts
assert [(f['kind'], f['grade'], f['at']) for f in fs] == [('bracketJump', 'M', 200000000)], fs
" "$tx/brackets.jsonl" || { echo "FAIL: 견본 구간표 (정상 1개 통과, 2억원 경계 불일치 1건 M)"; fail=1; }
python3 -I -c "
import json, sys
cs = [json.loads(l) for l in open(sys.argv[1], encoding='utf-8')]
assert [(c['what'], c['ok']) for c in cs] == [('비율', False), ('금액', True)], cs
" "$tx/caps.jsonl" || { echo "FAIL: 견본 위임 한도 (비율 40% > 한도 30% 1건만 위반)"; fail=1; }
grep -q "theorem over_0" "$tx/lean/KLawC/Caps.lean" && grep -q "theorem kept_ok" "$tx/lean/KLawC/Caps.lean" \
  || { echo "FAIL: 위임 한도 정리 생성"; fail=1; }
grep -q "theorem L000009_t0_ok" "$tx/lean/KLawC/Brackets/L000009.lean" && grep -q "theorem L000009_t1_jump_0" "$tx/lean/KLawC/Brackets/L000009.lean" \
  || { echo "FAIL: 구간표 정리 생성"; fail=1; }

echo "== 6c. 견본이 내는 Checks 접두어(F·I·P·R·S·T·V) 생성·빌드 (#25)"
# tests/samples/sample_checks 는 F(적합 요건)·I(구간)·P(과태료 상한 초과)·R(한정어)·S(특별법)·T(법률유보)·V(원문 표지)를 낸다.
# C·K·Q 는 6단계 견본(sample), W·Z 는 test_benchmark 의 sample_ext 가 낸다. 조문 ↔ 접두어는 tests/samples/sample_checks/README.md
outc=$(mktemp -d)
if ! python3 ksem/klawc.py all --raw tests/samples/sample_checks --out "$outc" > "$outc/log.txt" 2>&1; then
  tail -20 "$outc/log.txt"; echo "FAIL: 검사 모듈 견본 생성(klawc)"; fail=1
elif ! bash scripts/lake_gate.sh "$outc/lean" "$outc/lake.txt" KLawC/Shards; then
  echo "FAIL: 검사 모듈 견본의 생성 프로젝트 (빌드·샤드별 감사)"; fail=1
else
  got=$(ls "$outc/lean/KLawC/Checks/" 2>/dev/null | sed -nE 's/^([A-Z])[0-9]+\.lean$/\1/p' | sort -u | tr -d '\n')
  echo "Checks 접두어: $got"
  for p in F I P R S T V; do
    case "$got" in *"$p"*) ;; *) echo "FAIL: 견본에서 Checks/$p* 가 생성되지 않음"; fail=1; continue;; esac
    # 빈 모듈이 아닌지: 그 접두어 파일마다 theorem 이 하나 이상 있어야 한다
    for f in "$outc/lean/KLawC/Checks/$p"[0-9]*.lean; do
      grep -q '^theorem ' "$f" || { echo "FAIL: $(basename "$f") 에 정리가 없음"; fail=1; }
    done
  done
fi
rm -rf "$outc"

echo "== 6d. 게이트 변이 시험: 커널·생성 프로젝트 사본에 결함을 넣으면 lake_gate.sh 가 FAIL 을 내야 함"
bash tests/test_check_gate.sh lean "$out/lean" || { echo "FAIL: 게이트 변이 시험"; fail=1; }

echo "== 7. 시범판 빌드"
pl=$(mktemp)
(cd pilot && lake build > "$pl" 2>&1) || { tail -20 "$pl"; echo "FAIL: pilot 빌드 종료 코드"; fail=1; }
grep -q "Build completed successfully" "$pl" || { echo "FAIL: pilot"; fail=1; }
grep -nE "^error|declaration uses 'sorry'" "$pl" && { echo "FAIL: pilot 오류·sorry"; fail=1; }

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
if grep -qE "error|sorryAx|trustCompiler|ofReduceBool" "$fk/out.txt"; then cat "$fk/out.txt"; echo "FAIL: Farkas 인증서"; fail=1; fi

echo "== 7c. Datalog(파이썬)와 Lean 커널이 같은 도달·고립 집합을 낸다"
gc=$(mktemp -d)
python3 -I - > "$gc/Gen.lean" << 'PYEOF'
import sys
sys.path.insert(0, 'ksem')
import analysis as an
edges = [(0, 1), (1, 2), (2, 0), (3, 4)]
nodes = list(range(6))
db = an.datalog({'edge': set(edges), 'node': {(n,) for n in nodes}}, [
    (('reach', ('X', 'Y')), [('edge', ('X', 'Y'))]),
    (('reach', ('X', 'Z')), [('reach', ('X', 'Y')), ('edge', ('Y', 'Z'))]),
    (('touched', ('X',)), [('edge', ('X', 'Y'))]),
    (('touched', ('Y',)), [('edge', ('X', 'Y'))]),
    (('isolated', ('X',)), [('node', ('X',)), ('not', 'touched', ('X',))])])
pairs = sorted(db['reach'])
iso = sorted(x for (x,) in db['isolated'])
print('import KLawC.Theories.GraphCheck\nopen KLawC.GraphCheck\n')
print(f'def es : Edges := {[list(e) for e in edges]}'.replace('[0, 1]', '(0, 1)').replace('[1, 2]', '(1, 2)').replace('[2, 0]', '(2, 0)').replace('[3, 4]', '(3, 4)'))
print(f'def ns : List Nat := {nodes}')
print(f'theorem reach_same : sameSet (reachPairs es ns) {[tuple(p) for p in pairs]} = true := by decide +kernel')
print(f'theorem isolated_same : sameSet ((isolated ns es).map (fun n => (n, n))) {[(x, x) for x in iso]} = true := by decide +kernel')
PYEOF
(cd lean && lake env lean "$gc/Gen.lean" 2>&1) > "$gc/out.txt"
if [ -s "$gc/out.txt" ] || ! grep -q "reach_same" "$gc/Gen.lean"; then cat "$gc/out.txt"; echo "FAIL: Datalog 와 Lean GraphCheck 불일치"; fail=1; fi

echo "== 8. REVIEW 태그에는 이슈 번호가 있어야 함"
if grep -rnP --include='*.lean' -e '-- REVIEW(?!: #\d+)' lean pilot; then echo "FAIL: 번호 없는 REVIEW 태그"; fail=1; fi

echo "== 9. Lean 경고 기록 (실패로 치지 않음, #26)"
# 커널·생성 프로젝트 빌드의 warning 줄을 모아 남긴다. 개발 서버는 이 파일로 경고를 이슈에 올릴 수 있다.
grep -hE '^warning:' lean/.lake/check.log "$out/lake.txt" 2>/dev/null | sort -u > lean/.lake/warnings.txt || true
echo "lean warnings: $(wc -l < lean/.lake/warnings.txt) (lean/.lake/warnings.txt)"
sed -n 1,20p lean/.lake/warnings.txt

if [ "$fail" -ne 0 ]; then echo "CHECK FAILED"; exit 1; fi
grep "axiom audit ok" lean/.lake/check.log | tail -1
echo "CHECK OK"

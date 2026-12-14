#!/usr/bin/env bash
# 전체 검사. 종료 코드 0 = 깨끗함. CI 와 PR 전에 돌린다.
set -uo pipefail
cd "$(dirname "$0")/.."
[ -d "$PWD/.venv/bin" ] && export PATH="$PWD/.venv/bin:$PATH"
export PATH="$HOME/.elan/bin:$HOME/.cargo/bin:$PATH"
fail=0
failures=()
script_started=$SECONDS
tmp_root=$(mktemp -d)
cleanup_check_tmp() {
  local exit_status=$?
  if [ "$exit_status" -ne 0 ] && [ "${CHECK_KEEP_TMP:-0}" = "1" ]; then
    echo "INFO: 실패 임시 파일 유지: $tmp_root"
  else
    rm -rf "$tmp_root"
  fi
}
trap cleanup_check_tmp EXIT

check_jobs=${CHECK_JOBS:-2}
case "$check_jobs" in
  1|2|3|4) ;;
  *) echo "FAIL: CHECK_JOBS 는 1~4 사이의 정수여야 합니다 (현재: $check_jobs)"; exit 2 ;;
esac

record_failure() {
  fail=1
  failures+=("$*")
  echo "FAIL: $*"
}

phase_names=()
phase_durations=()
phase_start() {
  active_phase=$1
  active_phase_started=$SECONDS
  echo "== $active_phase"
}
phase_end() {
  local elapsed=$((SECONDS - active_phase_started))
  phase_names+=("$active_phase")
  phase_durations+=("$elapsed")
  echo "DONE: $active_phase (${elapsed}s)"
}
source scripts/check_runner.sh

phase_start "1. Lean 소스의 금지 토큰"
banned='\bsorry\b|\badmit\b|native_decide|\+native|^\s*(@\[[^]]*\]\s*)?((private|protected|noncomputable)\s+)*axiom\b|implemented_by|@\[extern|\bunsafe\b|debug\.skipKernelTC|ofReduceBool|sorryAx|\bpartial\s+(def|instance|theorem|abbrev)\b|\bLean\.trustCompiler\b'
if grep -rnP --include='*.lean' --exclude='AuditCmd.lean' "$banned" lean pilot; then
  record_failure "Lean 금지 토큰"
else
  rc=$?
  [ "$rc" -eq 1 ] || record_failure "Lean 금지 토큰 검사 명령 오류 (exit $rc)"
fi

grep -rnP "native_decide|sorry|axiom |opaque |unsafe " ksem/*.py \
  | grep -vP '^\S+:\d+:\s*#|"""|금지|막는다|sorryAx|# ' \
  | grep -P "lines\.append|L\.append|f\""
generator_scan_status=("${PIPESTATUS[@]}")
record_pipeline_errors "생성기 금지 토큰 검사 명령 오류" "${generator_scan_status[@]}" || :
if [ "${generator_scan_status[2]}" -eq 0 ]; then
  record_failure "생성기가 금지 토큰을 낼 수 있음"
fi
phase_end

phase_start "2. opaque 는 Core/OpenTexture.lean 에서만"
if grep -rnP --include='*.lean' --exclude='OpenTexture.lean' '^\s*((private|protected|noncomputable)\s+)*opaque\b' lean; then
  record_failure "OpenTexture 밖의 opaque"
else
  rc=$?
  [ "$rc" -eq 1 ] || record_failure "opaque 검사 명령 오류 (exit $rc)"
fi
phase_end

phase_start "3. 모든 모듈이 루트에서 import 됨"
if ! lean_imports=$(grep -hE '^import ' lean/KLawC.lean lean/KLawC/*.lean lean/KLawC/Core.lean lean/KLawC/Theories.lean \
  | sed 's/^import //' | sort -u); then
  record_failure "Lean import 목록 검색"
fi
if ! module_files=$(cd lean && find KLawC -name '*.lean' | sort); then
  record_failure "Lean 모듈 파일 목록 검색"
else
  while IFS= read -r f; do
    [ -n "$f" ] || continue
    m=$(echo "${f%.lean}" | tr / .)
    case "$m" in KLawC.AuditCmd) continue;; esac
    if grep -Fxq "$m" <<< "$lean_imports"; then
      :
    else
      rc=$?
      [ "$rc" -eq 1 ] && record_failure "$m 이 어디서도 import 되지 않음" \
        || record_failure "$m import 검사 명령 오류 (exit $rc)"
    fi
  done <<< "$module_files"
fi
phase_end

phase_start "4. Python 회귀·분석·동치 시험 (CHECK_JOBS=$check_jobs)"
queue_check "검사 실행기 실패 누적 변이 시험" bash tests/test_check_runner.sh
queue_check "자동 빌드 감시 시험" python3 -I tests/test_auto_build.py
queue_check "Python 회귀 시험" python3 -I tests/test_regressions.py
queue_check "공리 감사 반례 시험" python3 -I tests/test_audit_counterexamples.py
queue_check "분석 기법 시험" python3 -I tests/test_analysis.py
queue_check "컴파일러 단위 시험" bash -c 'cd compiler && exec python3 tests.py'
queue_check "과태료 추출 시험" python3 ksem/kfine.py
queue_check "수치 산술 시험" python3 -I ksem/karith.py
queue_check "개정문 병합 시험" python3 -I ksem/kamend.py
queue_check "개정 영향 자체 시험" python3 -I ksem/kamend_impact.py
queue_check "개정 영향 회귀 시험" python3 -I tests/test_kamend_impact.py
queue_check "규범 충실도 시험" python3 -I ksem/fidelity.py
queue_check "합성 견본 벤치마크" python3 -I tests/test_benchmark.py
queue_check "빌드 단계 분리 시험" python3 -I tests/test_build_stages.py
queue_check "문장층 결과 누락 시험" python3 -I tests/test_sem_silent_drop.py
queue_check "증분 빌드 옛 결과 시험" python3 -I tests/test_incremental_stale.py
queue_check "탄력 작업자 풀 시험" python3 tests/test_kpool.py
queue_check "성능 동치 시험" python3 -I tests/test_perf_equiv.py
queue_check "세율 구간 시험" python3 -I ksem/ktax.py
queue_check "세율표 함수 동치 자체 시험" python3 -I ksem/kequiv.py
queue_check "세율표 함수 동치 회귀 시험" python3 -I tests/test_kequiv.py
queue_check "과태료 상한 시험" python3 ksem/kcap.py
queue_check "과징금 산정 사슬 시험" python3 ksem/ksurch.py
queue_check "국세·지방세 위치 대응 시험" python3 ksem/kmirror.py
queue_check "표기 규칙 표와 갱신안 게이트 시험" python3 -I tests/test_norm_rules.py
queue_check "특칙·원칙 비율 요건 대조 시험" python3 -I tests/test_kquorum.py
queue_check "공소시효 표·법정형 자체 시험" python3 -I ksem/klimit.py
queue_check "법령 아닌 원문 시험" python3 -I tests/test_kdocs.py
queue_check "법령 DB 스키마·적재·동기화 시험" python3 -I tests/test_kdb.py
queue_check "근로시간 상한 시험" python3 -I ksem/khours.py
queue_check "실법령 변이 시험 도구" python3 -I tests/test_mutation_survey.py
wait_checks
phase_end

phase_start "4b. Rust 워크스페이스 빌드·시험·동치 (CHECK_JOBS=$check_jobs)"
if command -v cargo >/dev/null 2>&1; then
  cargo build --manifest-path rust/Cargo.toml --release -j "$check_jobs" || record_failure "Rust 릴리스 빌드"
  cargo test --manifest-path rust/Cargo.toml -j "$check_jobs" || record_failure "Rust 단위 시험"
  python3 -I tests/test_rust_pipeline.py || record_failure "Rust 파이프라인 동치 시험"
  python3 rust/klaw-build/compare.py kbuild incremental --jobs "$check_jobs" || record_failure "Rust 구동기(klaw-build) 동치 시험"
else
  record_failure "cargo 가 설치되어 있지 않음 (Rust 빌드·시험 필수)"
fi
phase_end

phase_start "5. Lean 커널 빌드 + 공리 감사"
# 원본 커널의 모든 모듈(원본에만 있는 Audit.lean·Examples/Yaksa.lean 포함)을 커널에 다시 넣는다(--fresh 없이 수 초, #96).
# Init·Lean 라이브러리까지 처음부터 넣는 --fresh 는 CI kernel-replay 작업이 한다.
mkdir -p lean/.lake
bash scripts/lake_gate.sh lean lean/.lake/check.log "" --replay KLawC || record_failure "Lean 커널"
phase_end

phase_start "6. 견본으로 끝에서 끝까지 (생성 코드도 공리 감사)"
out="$tmp_root/sample"
mkdir -p "$out"
python3 ksem/klawc.py all --raw tests/samples/sample --out "$out" > "$out/log.txt" 2>&1 || { cat "$out/log.txt"; record_failure "기본 견본 생성"; }
# 샤드마다 감사 ok 가 따로 있어야 하고, 복사된 커널과 생성 코드도 leanchecker 로 다시 넣는다
if [ -d "$out/lean" ]; then
  bash scripts/lake_gate.sh "$out/lean" "$out/lake.txt" KLawC/Shards --replay KLawC || record_failure "기본 견본 생성 프로젝트"
else
  record_failure "기본 견본 Lean 프로젝트가 생성되지 않음"
fi
if [ -f "$out/quantity_conflicts.jsonl" ] \
  && [ "$(wc -l < "$out/quantity_conflicts.jsonl")" -eq 1 ] \
  && grep -q '"grade": "B"' "$out/quantity_conflicts.jsonl"; then
  :
else
  record_failure "견본의 임기 모순(정보공개심의위원회 2년 vs 3년)을 B로 못 찾음 (재현율)"
fi
python3 ksem/granularity.py "$out" --jobs 1 > "$out/granularity.json" || record_failure "세분도 측정"
python3 -I -c "
import json, sys
s = json.load(open('$out/summary.json'))
sys.exit(0 if s['roundtrip_checked'] > 0 and s['roundtrip_checked'] == s['roundtrip_ok'] else 1)
" || record_failure "Text 층 왕복(파싱한 조·항·호·목을 이으면 원문 본문과 같아야 함)"
# 두 구현(compiler/, ksem/)을 같은 견본에 돌려 교차 검증 리포트를 만든다
mkdir -p "$out/snap/law/body"
python3 -I -c "
import glob, json, os, shutil
for f in sorted(glob.glob('tests/samples/sample/*.xml')):
    sid = os.path.splitext(os.path.basename(f))[0]
    shutil.copy(f, '$out/snap/law/body/' + sid + '.xml')
    open('$out/snap/law/manifest.jsonl', 'a').write(json.dumps({'serial': sid, 'name': sid}) + '\n')
" || record_failure "compiler 교차 검증 스냅샷 생성"
python3 compiler/build.py --snapshot "$out/snap" --out "$out/fe" > "$out/compiler.log" 2>&1 \
  || { cat "$out/compiler.log"; record_failure "compiler/build.py"; }
python3 ksem/merge_report.py --fe "$out/fe" --sem "$out" --out "$out/REPORT.md" > "$out/merge.log" 2>&1 \
  && [ -s "$out/REPORT.md" ] || { cat "$out/merge.log"; record_failure "두 구현 교차 검증 리포트"; }

python3 scripts/render_review.py --build "$out" --out "$out/REVIEW_CARDS.md" > "$out/review.log" 2>&1 && [ -s "$out/REVIEW_CARDS.md" ] \
  || { cat "$out/review.log"; record_failure "검토 카드 생성"; }
python3 scripts/render_review.py --diff "$out" "$out" --out "$out/DIFF.md" > "$out/diff.log" 2>&1 && [ -s "$out/DIFF.md" ] \
  || { cat "$out/diff.log"; record_failure "스냅샷 차이 보고서"; }
phase_end

phase_start "6b. 세법 견본: 누진 구간표, 위임 한도, 위임 근거 대조, 국세↔지방 위치 대응"
tx="$tmp_root/tax"
mkdir -p "$tx"
python3 ksem/klawc.py all --raw tests/samples/sample_tax --out "$tx" --no-sem > "$tx/log.txt" 2>&1 \
  || { cat "$tx/log.txt"; record_failure "세법 견본 생성"; }
bash scripts/lake_gate.sh "$tx/lean" "$tx/lake.txt" KLawC/Shards || record_failure "구간표 생성 프로젝트"
python3 -I -c "
import json, sys
ts = [json.loads(l) for l in open(sys.argv[1], encoding='utf-8')]
assert all(t['rows'] and not t['failed'] for t in ts), ts
box = [t for t in ts if t.get('form') != 'items']
fs = [(f['kind'], f['grade'], f.get('at')) for t in box for f in t['faults']]
assert len(box) == 2 and fs == [('bracketJump', 'M', 200000000)], fs
items = sorted((t['para'], t['step'], [(f['kind'], f['grade'], f.get('at')) for f in t['faults']]) for t in ts if t.get('form') == 'items')
assert items == [(1, False, []), (2, False, [('bracketJump', 'M', 10000000)]), (3, True, [('bracketGap', 'A', None)]), (4, True, [])], items
" "$tx/brackets.jsonl" || record_failure "견본 구간표 (상자 표: 정상 1개, 2억원 경계 불일치 1건 M / 각 호 꼴: 정상 2개, 1천만원 경계 불일치 M, 1천만원 빈 점 A)"
grep -q "theorem L000031_t0_ok" "$tx/lean/KLawC/Brackets/L000031.lean" && grep -q "theorem L000031_t2_gap_0" "$tx/lean/KLawC/Brackets/L000031.lean" \
  || record_failure "각 호 꼴 구간표 정리 생성"
python3 -I -c "
import json, sys
cs = [json.loads(l) for l in open(sys.argv[1], encoding='utf-8')]
assert [(c['what'], c['ok']) for c in cs if c.get('form') != 'assign'] == [('비율', False), ('금액', True)], cs
" "$tx/caps.jsonl" || record_failure "견본 위임 한도 (비율 40% > 한도 30% 1건만 위반)"
python3 -I -c "
import json, sys
ds = [json.loads(l) for l in open(sys.argv[1], encoding='utf-8')]
got = [(d['dec_name'], d['loc'], d['verdict'], d['grade'], d['spelling'], d['wit_loc']) for d in ds]
assert got == [('시험세법 시행령', '제3조제1항', 'exact', '', False, ''), ('시험세법 시행령', '제3조제2항', 'exact', '', False, ''),
               ('시험위임법 시행령', '제2조제1항', 'exact', '', False, ''),
               ('시험위임법 시행령', '제2조제2항제1호', 'misplaced', 'M', False, '제2조제2항제2호'),
               ('시험위임법 시행령', '제3조', 'noDeleg', 'A', False, ''),
               ('시험위임법 시행령', '제4조제1항', 'drift', '', True, ''), ('시험위임법 시행령', '제4조제1항', 'drift', 'M', False, ''),
               ('시험위임법 시행규칙', '제4조제1항', 'exact', '', False, ''), ('시험위임법 시행규칙', '제4조제2항', 'noDeleg', 'A', False, '')], got
" "$tx/deleg.jsonl" || record_failure "견본 위임 근거 대조 (일치 4, 다른 위치 1, 문언 차이 1, 표기 차이 1, 위임 문언 없음 2)"
[ "$(grep -c "by decide +kernel" "$tx/lean/KLawC/Delegs.lean")" = 4 ] && grep -q "noDeleg_sound d3 v3" "$tx/lean/KLawC/Delegs.lean" \
  || record_failure "위임 근거 대조 정리 생성"
python3 -I -c "
import json, sys
cs = [json.loads(l) for l in open(sys.argv[1], encoding='utf-8') if json.loads(l).get('form') == 'assign']
assert [(c['what'], c['upper'], c['ok']) for c in cs] == [('직장가입자의 보험료율', True, True), ('지역가입자의 보험료율', True, False),
    ('재해부담금의 금액', False, True), ('재해부담금의 금액', True, True)], cs
" "$tx/caps.jsonl" || record_failure "견본 따옴표 없는 위임 한도 ('법 …에 따른 W은 V로 한다', 지역 보험료율 7.19% > 5% 1건만 위반)"
grep -q "theorem over_0" "$tx/lean/KLawC/Caps.lean" && grep -q "theorem kept_ok" "$tx/lean/KLawC/Caps.lean" \
  || record_failure "위임 한도 정리 생성"
python3 -I -c "
import json, sys
cs = [json.loads(l) for l in open(sys.argv[1], encoding='utf-8')]
got = sorted((c['law_name'], c['which'], c['status']) for c in cs)
assert got == [('시험가맹법', 'fallback', 'open@all'), ('시험가맹법', 'main', 'open@all'),
               ('시험공정법', 'fallback', 'closed@decree'), ('시험공정법', 'main', 'closed@decree')], got
" "$tx/surcharges.jsonl" || record_failure "견본 과징금 사슬 (가중 50·30 닫힘, 100·30 은 증인으로 열림)"
grep -q "_within : ∀ b v₀ vs" "$tx/lean/KLawC/Surcharges.lean" && grep -q "_open : w" "$tx/lean/KLawC/Surcharges.lean" \
  || record_failure "과징금 사슬 정리 생성"
python3 -I -c "
import json, sys
ms = [json.loads(l) for l in open(sys.argv[1], encoding='utf-8')]
bad = sorted({(m['label'], m['check']) for m in ms if not m['ok']})
assert bad == [('제137조의2', 'local'), ('제137조의2', 'share'), ('제153조', 'local'), ('제97조의2', 'local'), ('제97조의2', 'national')], bad
assert sum(not m['ok'] for m in ms) == 8, ms
assert all(m['ok'] for m in ms if m['label'] == '제93조') and not any(m['label'] == '제113조의3' for m in ms), ms
p153 = [m for m in ms if m['label'] == '제153조']
assert [m['ok'] for m in p153] == [True, True, False, False] and all(m['how'] == 'position' for m in p153), p153
" "$tx/mirrors.jsonl" || record_failure "견본 국세 대응 (위치로 제153조 고용 한도 40%·30% 어긋남)"
grep -q "theorem kept_ok" "$tx/lean/KLawC/Mirrors.lean" && [ "$(grep -c "theorem unmatched_" "$tx/lean/KLawC/Mirrors.lean")" = 8 ] \
  || record_failure "국세 대응 정리 생성"
grep -q "theorem L000009_t0_ok" "$tx/lean/KLawC/Brackets/L000009.lean" && grep -q "theorem L000009_t1_jump_0" "$tx/lean/KLawC/Brackets/L000009.lean" \
  || record_failure "구간표 정리 생성"
phase_end

phase_start "6ba. 국세 개정의 지방세 반영 견본"
am="$tmp_root/amend"
mkdir -p "$am"
python3 ksem/klawc.py all --raw tests/samples/amend --out "$am" --no-sem > "$am/log.txt" 2>&1 \
  || { cat "$am/log.txt"; record_failure "개정 영향 견본 생성"; }
bash scripts/lake_gate.sh "$am/lean" "$am/lake.txt" KLawC/Shards || record_failure "개정 영향 생성 프로젝트"
python3 -I -c "
import json, sys
xs = [json.loads(l) for l in open(sys.argv[1], encoding='utf-8')]
assert [x['status'] for x in xs] == ['follows', 'stale', 'no_pair'], xs
" "$am/amend_impact.jsonl" || record_failure "개정 영향의 정확한 분류 집합"
grep -q "theorem new_relation_unmatched_0" "$am/lean/KLawC/AmendImpact.lean" \
  && grep -q "theorem mismatches_wf" "$am/lean/KLawC/AmendImpact.lean" \
  || record_failure "개정 영향 불대응 정리 생성"
phase_end

phase_start "6bc. 특칙·원칙 결의·보유 비율 요건 견본"
qu="$tmp_root/quorum"
mkdir -p "$qu"
python3 ksem/klawc.py all --raw tests/samples/sample_quorum --out "$qu" --no-sem > "$qu/log.txt" 2>&1 \
  || { cat "$qu/log.txt"; record_failure "비율 요건 견본 생성"; }
bash scripts/lake_gate.sh "$qu/lean" "$qu/lake.txt" KLawC/Shards || record_failure "비율 요건 생성 프로젝트"
python3 -I -c "
import json, sys
ps = [json.loads(l) for l in open(sys.argv[1], encoding='utf-8')]
assert [p['relation'] for p in ps] == ['narrower', 'same', 'wider', 'wider', 'apart'], ps
" "$qu/quorum.jsonl" || record_failure "견본 비율 요건 관계 (좁음·같음·넓음 2·비교 불가)"
[ "$(grep -c '^theorem' "$qu/lean/KLawC/Quorums.lean")" = 10 ] || record_failure "비율 요건 정리 생성"
phase_end

phase_start "6bb. 국세·지방세 세율표 함수 동치 견본"
eq="$tmp_root/equiv"
mkdir -p "$eq"
python3 ksem/klawc.py all --raw tests/samples/equiv --out "$eq" --no-sem > "$eq/log.txt" 2>&1 \
  || { cat "$eq/log.txt"; record_failure "세율표 함수 동치 견본 생성"; }
bash scripts/lake_gate.sh "$eq/lean" "$eq/lake.txt" KLawC/Shards || record_failure "세율표 함수 동치 생성 프로젝트"
python3 -I -c "
import json, sys
es = [json.loads(l) for l in open(sys.argv[1], encoding='utf-8')]
assert [(e['pair'], e['status']) for e in es] == [(0, 'ok'), (1, 'counterexample')] + [(i, 'hold') for i in range(2, 9)], es
assert es[0]['relation'] == 'R1' and es[0]['rows'] == 2, es[0]
assert es[1]['relation'] == 'R1' and es[1]['counterexample']['x'] == 10000001, es[1]
bs = [json.loads(l) for l in open(sys.argv[2], encoding='utf-8')]
faults = [(f['kind'], f.get('at')) for t in bs for f in t['faults']]
assert faults == [('bracketJump', 10000000)], faults
" "$eq/equiv.jsonl" "$eq/brackets.jsonl" || record_failure "동치 견본의 정확한 결과 집합"
grep -q "theorem pair_0_all" "$eq/lean/KLawC/Equivs/P00.lean" \
  && grep -q "theorem pair_1_counterexample" "$eq/lean/KLawC/Equivs/P01.lean" \
  && grep -q "theorem pair_1_not_all" "$eq/lean/KLawC/Equivs/P01.lean" \
  || record_failure "동치·반례 정리 생성"
phase_end

phase_start "6bc. 근로시간 상한 견본 (#213)"
hr="$tmp_root/hours"
mkdir -p "$hr"
python3 ksem/klawc.py all --raw tests/samples/sample_hours --out "$hr" --no-sem --date 20261209 > "$hr/log.txt" 2>&1 \
  || { cat "$hr/log.txt"; record_failure "근로시간 견본 생성"; }
bash scripts/lake_gate.sh "$hr/lean" "$hr/lake.txt" KLawC/Shards || record_failure "근로시간 견본 생성 프로젝트"
python3 -I -c "
import json, sys
rows = [json.loads(l) for l in open(sys.argv[1], encoding='utf-8')]
recs = {r['rec']['id']: r['rec'] for r in rows if 'rec' in r}
pairs = [r['pair'] for r in rows if 'pair' in r]
got = sorted((recs[p['cap']]['law_name'], p['verdict']) for p in pairs if p['verdict'] not in ('le',))
# 정상(근로시험법): 특칙이 연소자를 적용에서 빼므로 서로소. 결함(근로시험이법): 제외가 없어 특칙과 연소자 상한이 겹친다(inherit, C)
assert got == [('근로시험법', 'disj'), ('근로시험법', 'specialis'), ('근로시험이법', 'inherit'), ('근로시험이법', 'specialis')], got
assert [r['expired'] for r in recs.values() if r['art'] == 2000 and r['para'] == 4] == ['20201231', '20201231'], recs
assert not [r for r in rows if 'fail' in r], rows
" "$hr/hours.jsonl" || record_failure "근로시간 견본의 정확한 짝 판정"
grep -q "_disj : Scope.disj" "$hr/lean/KLawC/HoursChecks.lean" && grep -q "_psub : Scope.psub" "$hr/lean/KLawC/HoursChecks.lean" \
  && grep -q "_clash : clashAt" "$hr/lean/KLawC/HoursChecks.lean" || record_failure "근로시간 정리 생성"
phase_end

phase_start "6bc. 공소시효 표·법정형 견본 (#210)"
# 형사절차법·군사절차법 표가 모든 형에서 같다는 정리, 겹침·읽기 갈림 증인, 벌칙 기간. 깨진 사본(제4호 6년)은 반례를 낸다
lm="$tmp_root/limit"
mkdir -p "$lm"
python3 -I tests/test_klimit.py "$lm" > "$lm/log.txt" 2>&1 || { cat "$lm/log.txt"; record_failure "공소시효 표 견본"; }
for v in good bad; do
  bash scripts/lake_gate.sh "$lm/$v/lean" "$lm/$v-lake.txt" KLawC/Shards || record_failure "공소시효 표 생성 프로젝트 ($v)"
done
phase_end

phase_start "6c. 검사 모듈 견본 생성·빌드"
# tests/samples/sample_checks 는 F(적합 요건)·I(구간)·P(과태료 상한 초과)·R(한정어)·S(특별법)·T(법률유보)·V(원문 표지)를 낸다.
# C·K·Q 는 6단계 견본(sample), W·Z 는 test_benchmark 의 sample_ext 가 낸다. 조문 ↔ 접두어는 tests/samples/sample_checks/README.md
outc="$tmp_root/checks"
mkdir -p "$outc"
if ! python3 ksem/klawc.py all --raw tests/samples/sample_checks --out "$outc" > "$outc/log.txt" 2>&1; then
  tail -20 "$outc/log.txt"; record_failure "검사 모듈 견본 생성(klawc)"
elif ! bash scripts/lake_gate.sh "$outc/lean" "$outc/lake.txt" KLawC/Shards; then
  record_failure "검사 모듈 견본의 생성 프로젝트 (빌드·샤드별 감사)"
else
  got=$(ls "$outc/lean/KLawC/Checks/" 2>/dev/null | sed -nE 's/^([A-Z])[0-9]+\.lean$/\1/p' | sort -u | tr -d '\n')
  echo "Checks 접두어: $got"
  for p in F I P R S T V; do
    case "$got" in *"$p"*) ;; *) record_failure "견본에서 Checks/$p* 가 생성되지 않음"; continue;; esac
    # 빈 모듈이 아닌지: 그 접두어 파일마다 theorem 이 하나 이상 있어야 한다
    for f in "$outc/lean/KLawC/Checks/$p"[0-9]*.lean; do
      grep -q '^theorem ' "$f" || record_failure "$(basename "$f") 에 정리가 없음"
    done
  done
  # 시행일 계산(민법 제157조·제160조): law_K_eff.xml 의 어긋남이 Periods.lean 정리로 나와 빌드에 들어갔는지
  grep -q '^theorem p_000091_' "$outc/lean/KLawC/Periods.lean" 2>/dev/null || record_failure "견본에서 Periods.lean 정리가 생성되지 않음"
fi
# 부칙이 정한 조항별 효력 기한(#214): 기한이 지난 조항 둘의 날짜 비교가 커널에서 닫히는지
oute="$tmp_root/expiry"
mkdir -p "$oute"
if ! python3 ksem/klawc.py all --raw tests/samples/sample_expiry --out "$oute" --date 20261209 > "$oute/log.txt" 2>&1; then
  tail -20 "$oute/log.txt"; record_failure "효력 기한 견본 생성(klawc)"
elif ! bash scripts/lake_gate.sh "$oute/lean" "$oute/lake.txt" KLawC/Shards; then
  record_failure "효력 기한 견본의 생성 프로젝트 (빌드·샤드별 감사)"
else
  [ "$(grep -c '^theorem p_000214_.*before ⟨2020, 12, 31⟩ ⟨2026, 12, 9⟩ = true' "$oute/lean/KLawC/Periods.lean")" = 2 ] \
    || record_failure "효력 기한이 지난 조항의 날짜 정리 2개가 생성되지 않음"
fi
phase_end

phase_start "6d. Lean 게이트 변이 시험"
bash tests/test_check_gate.sh lean "$out/lean" || record_failure "게이트 변이 시험"
phase_end

phase_start "7. 시범판 빌드"
pl="$tmp_root/pilot.log"
(cd pilot && lake build > "$pl" 2>&1) || { tail -20 "$pl"; record_failure "pilot 빌드 종료 코드"; }
grep -q "Build completed successfully" "$pl" || record_failure "pilot 빌드 완료 줄 없음"
if grep -nE "^error|declaration uses 'sorry'" "$pl"; then
  record_failure "pilot 오류·sorry"
else
  rc=$?
  [ "$rc" -eq 1 ] || record_failure "pilot 오류 검색 명령 오류 (exit $rc)"
fi
phase_end

phase_start "7b. Farkas 인증서 Lean 재검사"
fk="$tmp_root/farkas"
mkdir -p "$fk"
python3 -I -c "
import sys; sys.path.insert(0, 'ksem'); import analysis as an
cons = [([1, 0], 3), ([-1, 1], -5), ([0, -1], 0)]
edges = [(0, 1, -10), (1, 0, 5)]; cyc = an.negative_cycle(2, edges)
print('import KLawC.Core.Farkas')
print(an.lean_farkas('gen_fm', cons, an.fourier_motzkin(cons, 2)))
print(an.lean_farkas('gen_bf', an.diff_to_lin(2, edges), [1 if k in cyc else 0 for k in range(2)]))
print('#print axioms gen_fm')
" > "$fk/Gen.lean" || record_failure "Farkas 인증서 생성"
if (cd lean && lake env lean "$fk/Gen.lean" 2>&1) > "$fk/out.txt"; then
  if grep -qE "error|sorryAx|trustCompiler|ofReduceBool" "$fk/out.txt" || ! grep -q "gen_fm" "$fk/out.txt"; then
    cat "$fk/out.txt"
    record_failure "Farkas 인증서 Lean 검증 결과"
  fi
else
  cat "$fk/out.txt"
  record_failure "Farkas Lean 명령 비정상 종료"
fi
phase_end

phase_start "7c. Datalog와 Lean 결과 대조"
gc="$tmp_root/datalog"
mkdir -p "$gc"
if ! python3 -I - > "$gc/Gen.lean" << 'PYEOF'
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
then
  record_failure "Datalog Lean 입력 생성"
elif (cd lean && lake env lean "$gc/Gen.lean" 2>&1) > "$gc/out.txt"; then
  if [ -s "$gc/out.txt" ] || ! grep -q "reach_same" "$gc/Gen.lean" || ! grep -q "isolated_same" "$gc/Gen.lean"; then
    cat "$gc/out.txt"
    record_failure "Datalog 와 Lean GraphCheck 결과 불일치"
  fi
else
  cat "$gc/out.txt"
  record_failure "Datalog Lean 명령 비정상 종료"
fi
phase_end

phase_start "8. REVIEW 태그 이슈 번호 검사"
if grep -rnP --include='*.lean' -e '-- REVIEW(?!: #\d+)' lean pilot; then
  record_failure "번호 없는 REVIEW 태그"
else
  rc=$?
  [ "$rc" -eq 1 ] || record_failure "REVIEW 태그 검사 명령 오류 (exit $rc)"
fi
phase_end

phase_start "9. Lean 경고 기록 (실패로 치지 않음, #26)"
# 커널·생성 프로젝트 빌드의 warning 줄을 모아 남긴다. 개발 서버는 이 파일로 경고를 이슈에 올릴 수 있다.
warnings_raw="$tmp_root/warnings.raw"
warnings_file=lean/.lake/warnings.txt
if : > "$warnings_raw" && : > "$warnings_file"; then
  for warning_log in lean/.lake/check.log "$out/lake.txt"; do
    [ -f "$warning_log" ] || continue
    if grep -hE '^warning:' "$warning_log" >> "$warnings_raw"; then
      :
    else
      rc=$?
      [ "$rc" -eq 1 ] || record_failure "Lean 경고 로그 검색 명령 오류 (exit $rc)"
    fi
  done
  if sort -u "$warnings_raw" > "$warnings_file"; then
    :
  else
    rc=$?
    record_failure "Lean 경고 로그 정렬 명령 오류 (exit $rc)"
  fi
else
  rc=$?
  record_failure "Lean 경고 로그 파일 초기화 오류 (exit $rc)"
fi
if [ -f "$warnings_file" ]; then
  echo "lean warnings: $(wc -l < "$warnings_file") ($warnings_file)"
  sed -n 1,20p "$warnings_file"
else
  echo "lean warnings: unavailable"
fi
phase_end

echo "== 단계별 실행 시간"
for i in "${!phase_names[@]}"; do
  printf '%-58s %ss\n' "${phase_names[$i]}" "${phase_durations[$i]}"
done
echo "총 실행 시간: $((SECONDS - script_started))s"
if [ "$fail" -ne 0 ]; then
  echo "검사 실패 ${#failures[@]}건:"
  printf ' - %s\n' "${failures[@]}"
  echo "CHECK FAILED"
  exit 1
fi
grep "axiom audit ok" lean/.lake/check.log | tail -1
echo "CHECK OK"

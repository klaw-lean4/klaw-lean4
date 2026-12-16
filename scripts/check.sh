#!/usr/bin/env bash
# 전체 검사 (Rust + Lean 단일 스택, Python 미사용). 종료 코드 0 = 깨끗함. CI 와 PR 전에 돌린다.
set -uo pipefail
cd "$(dirname "$0")/.."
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

phase_start "0. 셸 스크립트 구문 검사 (bash -n)"
for sh_file in scripts/*.sh tests/*.sh; do
  [ -f "$sh_file" ] || continue
  bash -n "$sh_file" || record_failure "셸 구문 오류: $sh_file"
done
phase_end

phase_start "1. Lean 소스의 금지 토큰"
banned='\bsorry\b|\badmit\b|native_decide|\+native|^\s*(@\[[^]]*\]\s*)?((private|protected|noncomputable)\s+)*axiom\b|implemented_by|@\[extern|\bunsafe\b|debug\.skipKernelTC|ofReduceBool|sorryAx|\bpartial\s+(def|instance|theorem|abbrev)\b|\bLean\.trustCompiler\b'
if grep -rnP --include='*.lean' --exclude='AuditCmd.lean' "$banned" lean pilot; then
  record_failure "Lean 금지 토큰"
else
  rc=$?
  [ "$rc" -eq 1 ] || record_failure "Lean 금지 토큰 검사 명령 오류 (exit $rc)"
fi

if grep -rnP --include='*.rs' 'native_decide|\+native|\bsorry\b|\bsorryAx\b|\badmit\b|\baxiom\b|\bopaque\b|\bunsafe\b|implemented_by|@\[extern|debug\.skipKernelTC|ofReduceBool|\bLean\.trustCompiler\b' rust/klaw-emit/src rust/klaw-tables/src rust/klaw-check/src \
  | grep -vP '^\S+:\d+:\s*//' \
  | grep -P 'format!|writeln!|write!|push_str|concat!'; then
  record_failure "Rust Lean 생성기가 금지 토큰을 낼 수 있음"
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

phase_start "4. Rust 워크스페이스·큐·도구 빌드 및 시험 (CHECK_JOBS=$check_jobs)"
bash tests/test_check_runner.sh || record_failure "검사 실행기 실패 누적 변이 시험"
if command -v cargo >/dev/null 2>&1; then
  cargo build --manifest-path rust/Cargo.toml --release -j "$check_jobs" || record_failure "Rust 릴리스 빌드"
  cargo test --manifest-path rust/Cargo.toml -j "$check_jobs" || record_failure "Rust 워크스페이스 단위 시험"
  cargo test --manifest-path ops/server/klaw-queue-rs/Cargo.toml -j "$check_jobs" || record_failure "Rust 큐(klaw-queue-rs) 단위 시험"
  cargo test --manifest-path ops/server/klaw-ops-rs/Cargo.toml -j "$check_jobs" || record_failure "Rust 서버 운영(klaw-ops-rs) 단위 시험"
  rust/target/release/klaw-tools sensitive-guard --self-test || record_failure "klaw-tools sensitive-guard 자체 시험"
  rust/target/release/klaw-tools skill-check || record_failure "klaw-tools skill-check"
  sent_out="$tmp_root/sentences.jsonl"
  if jq -c -R -s 'split("\n") | to_entries | .[] | select(.value | test("\\S")) | {id: (.key + 1), text: .value}' tests/sentences.txt \
    | rust/target/release/ksem-front run --jobs "$check_jobs" > "$sent_out"; then
    jq -s -e 'length > 0 and all(.[]; (.out | length > 0) and all(.out[]; (.fail == null) and (.ir | type == "array" and length > 0 and all(.[]; type == "object"))))' "$sent_out" >/dev/null \
      || { jq -s '[.[] | select((.out | length == 0) or any(.out[]; .fail != null or (.ir | type != "array" or length == 0 or any(.[]; type != "object"))))]' "$sent_out" | head -30; record_failure "tests/sentences.txt 문장 문법 회귀 (전수 파싱 또는 IR 객체 타입 실패)"; }
  else
    record_failure "tests/sentences.txt ksem-front 실행"
  fi
else
  record_failure "cargo 가 설치되어 있지 않음 (Rust 빌드·시험 필수)"
fi
KLAW_BUILD="rust/target/release/klaw-build"
phase_end

phase_start "5. Lean 커널 빌드 + 공리 감사"
mkdir -p lean/.lake
bash scripts/lake_gate.sh lean lean/.lake/check.log "" --replay KLawC || record_failure "Lean 커널"
phase_end

phase_start "6. 견본 + 헌재결정례 끝에서 끝까지 (Rust klaw-build + 공리 감사)"
out="$tmp_root/sample"
mkdir -p "$out"
"$KLAW_BUILD" all --raw tests/samples/sample --detc tests/samples/sample_detc --date 20261209 --out "$out" > "$out/log.txt" 2>&1 || { cat "$out/log.txt"; record_failure "기본 견본 생성"; }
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
jq -e '
  .roundtrip_checked > 0 and .roundtrip_checked == .roundtrip_ok and
  .faults == {
    "A/danglingArticle": 1,
    "A/danglingPara": 3,
    "A/deletedArticle": 1,
    "A/addendumDangling": 1,
    "M/repeatedWord": 1,
    "M/citeOrder": 1,
    "M/invalidDate": 1,
    "M/paraJump": 1,
    "M/unconstitutionalAmendedAfter": 1
  }
' "$out/summary.json" >/dev/null \
  || record_failure "기본 견본 왕복·결함 재현율/정밀도 및 헌재결정례(sample_detc) 대조"
phase_end

phase_start "6b. 세법 견본: 누진 구간표, 위임 한도, 위임 근거 대조, 국세↔지방 위치 대응"
tx="$tmp_root/tax"
mkdir -p "$tx"
"$KLAW_BUILD" all --raw tests/samples/sample_tax --out "$tx" --no-sem > "$tx/log.txt" 2>&1 \
  || { cat "$tx/log.txt"; record_failure "세법 견본 생성"; }
bash scripts/lake_gate.sh "$tx/lean" "$tx/lake.txt" KLawC/Shards || record_failure "구간표 생성 프로젝트"
jq -s -e '
  all(.[]; (.rows | length) > 0 and ((.failed // []) | length) == 0) and
  ([.[] | select(.form != "items")] | length == 2) and
  ([.[] | select(.form != "items") | (.faults // [])[] | [.kind, .grade, .at]] == [["bracketJump", "M", 200000000]]) and
  ([.[] | select(.form == "items") | [.para, .step, [(.faults // [])[] | [.kind, .grade, .at]]]] | sort_by(.[0]) ==
    [[1, false, []], [2, false, [["bracketJump", "M", 10000000]]], [3, true, [["bracketGap", "A", null]]], [4, true, []]])
' "$tx/brackets.jsonl" >/dev/null \
  || record_failure "견본 구간표 (상자 표: 정상 1개, 2억원 경계 불일치 1건 M / 각 호 꼴: 정상 2개, 1천만원 경계 불일치 M, 1천만원 빈 점 A)"
grep -q "theorem L000031_t0_ok" "$tx/lean/KLawC/Brackets/L000031.lean" && grep -q "theorem L000031_t2_gap_0" "$tx/lean/KLawC/Brackets/L000031.lean" \
  || record_failure "각 호 꼴 구간표 정리 생성"
jq -s -e '
  [.[] | select(.form != "assign") | [.what, .ok]] == [["비율", false], ["금액", true]]
' "$tx/caps.jsonl" >/dev/null \
  || record_failure "견본 위임 한도 (비율 40% > 한도 30% 1건만 위반)"
jq -s -e '
  [.[] | [.dec_name, .loc, .verdict, .grade, .spelling, .wit_loc]] == [
    ["시험세법 시행령", "제3조제1항", "exact", "", false, ""],
    ["시험세법 시행령", "제3조제2항", "exact", "", false, ""],
    ["시험위임법 시행령", "제2조제1항", "exact", "", false, ""],
    ["시험위임법 시행령", "제2조제2항제1호", "misplaced", "M", false, "제2조제2항제2호"],
    ["시험위임법 시행령", "제3조", "noDeleg", "A", false, ""],
    ["시험위임법 시행령", "제4조제1항", "drift", "", true, ""],
    ["시험위임법 시행령", "제4조제1항", "drift", "M", false, ""],
    ["시험위임법 시행규칙", "제4조제1항", "exact", "", false, ""],
    ["시험위임법 시행규칙", "제4조제2항", "noDeleg", "A", false, ""]
  ]
' "$tx/deleg.jsonl" >/dev/null \
  || record_failure "견본 위임 근거 대조 (일치 4, 다른 위치 1, 문언 차이 1, 표기 차이 1, 위임 문언 없음 2)"
[ "$(grep -c "by decide +kernel" "$tx/lean/KLawC/Delegs.lean")" = 4 ] && grep -q "noDeleg_sound d3 v3" "$tx/lean/KLawC/Delegs.lean" \
  || record_failure "위임 근거 대조 정리 생성"
jq -s -e '
  [.[] | select(.form == "assign") | [.what, .upper, .ok]] == [
    ["직장가입자의 보험료율", true, true],
    ["지역가입자의 보험료율", true, false],
    ["재해부담금의 금액", false, true],
    ["재해부담금의 금액", true, true]
  ]
' "$tx/caps.jsonl" >/dev/null \
  || record_failure "견본 따옴표 없는 위임 한도 ('법 …에 따른 W은 V로 한다', 지역 보험료율 7.19% > 5% 1건만 위반)"
grep -q "theorem over_0" "$tx/lean/KLawC/Caps.lean" && grep -q "theorem kept_ok" "$tx/lean/KLawC/Caps.lean" \
  || record_failure "위임 한도 정리 생성"
jq -s -e '
  [.[] | [.law_name, .which, .status]] | sort == [
    ["시험가맹법", "fallback", "open@all"],
    ["시험가맹법", "main", "open@all"],
    ["시험공정법", "fallback", "closed@decree"],
    ["시험공정법", "main", "closed@decree"]
  ]
' "$tx/surcharges.jsonl" >/dev/null \
  || record_failure "견본 과징금 사슬 (가중 50·30 닫힘, 100·30 은 증인으로 열림)"
grep -q "_within : ∀ b v₀ vs" "$tx/lean/KLawC/Surcharges.lean" && grep -q "_open : w" "$tx/lean/KLawC/Surcharges.lean" \
  || record_failure "과징금 사슬 정리 생성"
jq -s -e '
  ([.[] | select(.ok | not) | [.label, .check]] | unique) == [
    ["제137조의2", "local"], ["제137조의2", "share"], ["제153조", "local"], ["제97조의2", "local"], ["제97조의2", "national"]
  ] and
  ([.[] | select(.ok | not)] | length == 8) and
  all(.[] | select(.label == "제93조"); .ok) and
  ([.[] | select(.label == "제113조의3")] | length == 0) and
  ([.[] | select(.label == "제153조") | .ok] == [true, true, false, false]) and
  all(.[] | select(.label == "제153조"); .how == "position")
' "$tx/mirrors.jsonl" >/dev/null \
  || record_failure "견본 국세 대응 (위치로 제153조 고용 한도 40%·30% 어긋남)"
grep -q "theorem kept_ok" "$tx/lean/KLawC/Mirrors.lean" && [ "$(grep -c "theorem unmatched_" "$tx/lean/KLawC/Mirrors.lean")" = 8 ] \
  || record_failure "국세 대응 정리 생성"
grep -q "theorem L000009_t0_ok" "$tx/lean/KLawC/Brackets/L000009.lean" && grep -q "theorem L000009_t1_jump_0" "$tx/lean/KLawC/Brackets/L000009.lean" \
  || record_failure "구간표 정리 생성"
phase_end

phase_start "6ba. 국세 개정의 지방세 반영 견본"
am="$tmp_root/amend"
mkdir -p "$am"
"$KLAW_BUILD" all --raw tests/samples/amend --out "$am" --no-sem > "$am/log.txt" 2>&1 \
  || { cat "$am/log.txt"; record_failure "개정 영향 견본 생성"; }
bash scripts/lake_gate.sh "$am/lean" "$am/lake.txt" KLawC/Shards || record_failure "개정 영향 생성 프로젝트"
jq -s -e '[.[].status] == ["follows", "stale", "no_pair"]' "$am/amend_impact.jsonl" >/dev/null \
  || record_failure "개정 영향의 정확한 분류 집합"
grep -q "theorem new_relation_unmatched_0" "$am/lean/KLawC/AmendImpact.lean" \
  && grep -q "theorem mismatches_wf" "$am/lean/KLawC/AmendImpact.lean" \
  || record_failure "개정 영향 불대응 정리 생성"
phase_end

phase_start "6bb. 국세·지방세 세율표 함수 동치 견본"
eq="$tmp_root/equiv"
mkdir -p "$eq"
"$KLAW_BUILD" all --raw tests/samples/equiv --out "$eq" --no-sem > "$eq/log.txt" 2>&1 \
  || { cat "$eq/log.txt"; record_failure "세율표 함수 동치 견본 생성"; }
bash scripts/lake_gate.sh "$eq/lean" "$eq/lake.txt" KLawC/Shards || record_failure "세율표 함수 동치 생성 프로젝트"
jq -s -e '
  [.[] | [.pair, .status]] == [[0, "ok"], [1, "counterexample"], [2, "hold"], [3, "hold"], [4, "hold"], [5, "hold"], [6, "hold"], [7, "hold"], [8, "hold"]] and
  (.[0].relation == "R1" and .[0].rows == 2) and
  (.[1].relation == "R1" and .[1].counterexample.x == 10000001)
' "$eq/equiv.jsonl" >/dev/null \
  && jq -s -e '[.[] | (.faults // [])[] | [.kind, .at]] == [["bracketJump", 10000000]]' "$eq/brackets.jsonl" >/dev/null \
  || record_failure "동치 견본의 정확한 결과 집합"
grep -q "theorem pair_0_all" "$eq/lean/KLawC/Equivs/P00.lean" \
  && grep -q "theorem pair_1_counterexample" "$eq/lean/KLawC/Equivs/P01.lean" \
  && grep -q "theorem pair_1_not_all" "$eq/lean/KLawC/Equivs/P01.lean" \
  || record_failure "동치·반례 정리 생성"
phase_end

phase_start "6bc. 특칙·원칙 결의·보유 비율 요건 견본"
qu="$tmp_root/quorum"
mkdir -p "$qu"
"$KLAW_BUILD" all --raw tests/samples/sample_quorum --out "$qu" --no-sem > "$qu/log.txt" 2>&1 \
  || { cat "$qu/log.txt"; record_failure "비율 요건 견본 생성"; }
bash scripts/lake_gate.sh "$qu/lean" "$qu/lake.txt" KLawC/Shards || record_failure "비율 요건 생성 프로젝트"
jq -s -e '[.[].relation] == ["narrower", "same", "wider", "wider", "apart"]' "$qu/quorum.jsonl" >/dev/null \
  || record_failure "견본 비율 요건 관계 (좁음·같음·넓음 2·비교 불가)"
[ "$(grep -c '^theorem' "$qu/lean/KLawC/Quorums.lean")" = 10 ] || record_failure "비율 요건 정리 생성"
phase_end

phase_start "6bd. 근로시간 상한 견본 (#213)"
hr="$tmp_root/hours"
mkdir -p "$hr"
"$KLAW_BUILD" all --raw tests/samples/sample_hours --out "$hr" --no-sem --date 20261209 > "$hr/log.txt" 2>&1 \
  || { cat "$hr/log.txt"; record_failure "근로시간 견본 생성"; }
bash scripts/lake_gate.sh "$hr/lean" "$hr/lake.txt" KLawC/Shards || record_failure "근로시간 견본 생성 프로젝트"
jq -s -e '
  (reduce (.[] | select(has("rec")) | .rec) as $r ({}; .[$r.id | tostring] = $r)) as $recs |
  ([.[] | select(has("pair")) | .pair | select(.verdict != "le") | [$recs[.cap | tostring].law_name, .verdict]] | sort) == [
    ["근로시험법", "disj"], ["근로시험법", "specialis"], ["근로시험이법", "inherit"], ["근로시험이법", "specialis"]
  ] and
  ([.[] | select(has("rec")) | .rec | select(.art == 2000 and .para == 4) | .expired] == ["20201231", "20201231"]) and
  ([.[] | select(has("fail"))] | length == 0)
' "$hr/hours.jsonl" >/dev/null \
  || record_failure "근로시간 견본의 정확한 짝 판정"
grep -q "_disj : Scope.disj" "$hr/lean/KLawC/HoursChecks.lean" && grep -q "_psub : Scope.psub" "$hr/lean/KLawC/HoursChecks.lean" \
  && grep -q "_clash : clashAt" "$hr/lean/KLawC/HoursChecks.lean" || record_failure "근로시간 정리 생성"
phase_end

phase_start "6be. 공소시효 표·법정형 견본 (#210)"
lm="$tmp_root/limit"
mkdir -p "$lm"
"$KLAW_BUILD" all --raw tests/samples/sample_limit --out "$lm" --no-sem > "$lm/log.txt" 2>&1 \
  || { cat "$lm/log.txt"; record_failure "공소시효 견본 생성"; }
bash scripts/lake_gate.sh "$lm/lean" "$lm/lake.txt" KLawC/Shards || record_failure "공소시효 견본 생성 프로젝트"
jq -s -e '
  ([.[] | select(.kind == "table")] | length == 2) and
  ([.[] | select(.kind == "tableEquiv") | [.R1, .R2]] == [["same", "same"]]) and
  ([.[] | select(.kind == "override") | .vs_general] == ["longer"]) and
  ([.[] | select(.kind == "crime")] | length == 5) and
  ([.[] | select(.kind == "penaltyFail") | .reason] == ["refOther"])
' "$lm/limitation.jsonl" >/dev/null \
  || record_failure "공소시효 견본 결과 집합 (표 2·동치 1·특칙 1·범죄 5·보류 1)"
[ "$(grep -c '^theorem ' "$lm/lean/KLawC/Limitations.lean")" -ge 31 ] \
  || record_failure "공소시효 정리 생성 (31개 이상)"
phase_end

phase_start "6bf. 확장 견본·증분 동치·자치법규 문맥 연동 (sample_ext·sample_ordin)"
ext="$tmp_root/ext"
ext_inc="$tmp_root/ext_inc"
mkdir -p "$ext"
if ! "$KLAW_BUILD" all --raw tests/samples/sample_ext --out "$ext" --jobs "$check_jobs" > "$ext/log.txt" 2>&1; then
  tail -20 "$ext/log.txt"; record_failure "확장 견본 생성"
elif ! bash scripts/lake_gate.sh "$ext/lean" "$ext/lake.txt" KLawC/Shards; then
  record_failure "확장 견본 생성 프로젝트"
else
  jq -e '
    .laws == 5 and .refs_ok == 7 and
    .roundtrip_checked == 21 and .roundtrip_ok == 21 and
    .faults == {"A/danglingAnnex": 1, "A/danglingMok": 1, "A/deletedPara": 1}
  ' "$ext/summary.json" >/dev/null \
    || record_failure "확장 견본 결함 재현율·정밀도 (별표·목·삭제항)"
  cp -r "$ext" "$ext_inc"
  if ! "$KLAW_BUILD" all --raw tests/samples/sample_ext --out "$ext_inc" --incremental --jobs "$check_jobs" > "$ext_inc/log_inc.txt" 2>&1; then
    tail -20 "$ext_inc/log_inc.txt"; record_failure "확장 견본 증분 재실행"
  else
    diff -u <(jq -S . "$ext/summary.json") <(jq -S . "$ext_inc/summary.json") \
      || record_failure "확장 견본 전체 vs 증분 summary.json 동치"
    diff -u <(sort "$ext/faults.jsonl") <(sort "$ext_inc/faults.jsonl") \
      || record_failure "확장 견본 전체 vs 증분 faults.jsonl 동치"
  fi
fi
ord="$tmp_root/ordin"
mkdir -p "$ord"
if ! "$KLAW_BUILD" all --raw tests/samples/sample_ordin --context "$out" --out "$ord" --jobs "$check_jobs" > "$ord/log.txt" 2>&1; then
  tail -20 "$ord/log.txt"; record_failure "자치법규 문맥 연동 견본 생성"
elif ! bash scripts/lake_gate.sh "$ord/lean" "$ord/lake.txt" KLawC/Shards; then
  record_failure "자치법규 문맥 연동 생성 프로젝트"
else
  jq -e '
    .laws == 4 and .refs_ok == 3 and
    .roundtrip_checked == 7 and .roundtrip_ok == 7 and
    .faults == {"A/danglingArticle": 2}
  ' "$ord/summary.json" >/dev/null \
    || record_failure "자치법규 문맥 연동 결함 검증 (A/danglingArticle 2건)"
fi
ord_snap="$tmp_root/ordin_full_snap"
mkdir -p "$ord_snap/law/body" "$ord_snap/ordin/body"
cp tests/samples/sample/*.xml "$ord_snap/law/body/"
cp tests/samples/sample_ordin/*.xml "$ord_snap/ordin/body/"
ord_full_0="$tmp_root/ordin_full_0"
ord_full_2="$tmp_root/ordin_full_2"
if ! "$KLAW_BUILD" full --snap "$ord_snap" --out "$ord_full_0" --no-docs --no-trty --no-sem --no-lean --ordin-shard-max 0 --jobs "$check_jobs" > "$tmp_root/ordin_full_0.log" 2>&1 \
  || ! "$KLAW_BUILD" full --snap "$ord_snap" --out "$ord_full_2" --no-docs --no-trty --no-sem --no-lean --ordin-shard-max 2 --jobs "$check_jobs" > "$tmp_root/ordin_full_2.log" 2>&1; then
  record_failure "자치법규 full 비샤드·2샤드 실행 (#520)"
else
  jq -e '.laws == 9 and .roundtrip_checked == 7 and .roundtrip_ok == 7' "$ord_full_0/ordin/summary.json" >/dev/null \
    && jq -e '.laws == 9 and .roundtrip_checked == 7 and .roundtrip_ok == 7 and (.shards | length) == 2' "$ord_full_2/ordin/summary.json" >/dev/null \
    || record_failure "자치법규 full 비샤드·2샤드 roundtrip 동치 검증 (#520)"
fi
phase_end

phase_start "6bg. kind:id 충돌 법령 분리 (#410)"
kid_raw="$tmp_root/kind_id_raw"
kid_out="$tmp_root/kind_id_out"
mkdir -p "$kid_raw" "$kid_out"
cat > "$kid_raw/a_law.xml" <<'XML'
<?xml version="1.0" encoding="UTF-8"?>
<법령>
  <기본정보>
    <법령ID>001234</법령ID>
    <법령명_한글>시험기본법</법령명_한글>
    <법종구분>법률</법종구분>
    <시행일자>20260101</시행일자>
  </기본정보>
  <조문>
    <조문단위>
      <조문번호>1</조문번호>
      <조문내용>제1조(목적) 이 법은 시험을 목적으로 한다.</조문내용>
    </조문단위>
  </조문>
</법령>
XML
cat > "$kid_raw/b_admrul.xml" <<'XML'
<?xml version="1.0" encoding="UTF-8"?>
<법령>
  <기본정보>
    <법령ID>001234</법령ID>
    <법령명_한글>시험훈령</법령명_한글>
    <법종구분>훈령</법종구분>
    <시행일자>20260101</시행일자>
  </기본정보>
  <조문>
    <조문단위>
      <조문번호>1</조문번호>
      <조문내용>제1조(기준) 「시험기본법」 제1조에 따라 세부 기준을 정한다.</조문내용>
    </조문단위>
  </조문>
</법령>
XML
cat > "$kid_raw/c_notice.xml" <<'XML'
<?xml version="1.0" encoding="UTF-8"?>
<법령>
  <기본정보>
    <법령ID>001234</법령ID>
    <법령명_한글>시험고시</법령명_한글>
    <법종구분>고시</법종구분>
    <시행일자>20260101</시행일자>
  </기본정보>
  <조문>
    <조문단위>
      <조문번호>1</조문번호>
      <조문내용>제1조(적용) 「시험훈령」 제1조에 따라 적용한다.</조문내용>
    </조문단위>
  </조문>
</법령>
XML
if ! "$KLAW_BUILD" all --raw "$kid_raw" --out "$kid_out" --incremental --jobs "$check_jobs" > "$kid_out/log.txt" 2>&1; then
  tail -30 "$kid_out/log.txt"; record_failure "kind:id 충돌 견본 생성(klaw-build)"
elif ! bash scripts/lake_gate.sh "$kid_out/lean" "$kid_out/lake.txt" KLawC/Shards; then
  record_failure "kind:id 충돌 견본 Lean 빌드"
else
  jq -e '
    .laws == 3 and
    .duplicate_skipped_count == 0 and
    (.law_articles | keys | length) == 3 and
    (.law_articles | has("001234")) and
    (.refs_ok // 0) >= 2
  ' "$kid_out/summary.json" >/dev/null || record_failure "kind:id 충돌 summary.json 검증"
  jq -e '(.sha256 | keys | length) == 3' "$kid_out/state.json" >/dev/null \
    || record_failure "kind:id 충돌 state.json sha256 키 3개 유지"
  [ "$(find "$kid_out/sem" -maxdepth 1 -name '*.jsonl' | wc -l)" -eq 3 ] \
    || record_failure "kind:id 충돌 sem/*.jsonl 캐시 파일 3개 분리"
  "$KLAW_BUILD" all --raw "$kid_raw" --out "$kid_out" --incremental --jobs "$check_jobs" > "$kid_out/log2.txt" 2>&1 \
    || { tail -20 "$kid_out/log2.txt"; record_failure "kind:id 충돌 증분 재실행"; }
fi
phase_end

phase_start "6c. 검사 모듈 견본 생성·빌드"
outc="$tmp_root/checks"
mkdir -p "$outc"
if ! "$KLAW_BUILD" all --raw tests/samples/sample_checks --out "$outc" > "$outc/log.txt" 2>&1; then
  tail -20 "$outc/log.txt"; record_failure "검사 모듈 견본 생성(klaw-build)"
elif ! bash scripts/lake_gate.sh "$outc/lean" "$outc/lake.txt" KLawC/Shards --replay KLawC; then
  record_failure "검사 모듈 견본의 생성 프로젝트 (빌드·샤드별 감사)"
else
  got=$(ls "$outc/lean/KLawC/Checks/" 2>/dev/null | sed -nE 's/^([A-Z])[0-9]+\.lean$/\1/p' | sort -u | tr -d '\n')
  echo "Checks 접두어: $got"
  for p in F I P R S T V; do
    case "$got" in *"$p"*) ;; *) record_failure "견본에서 Checks/$p* 가 생성되지 않음"; continue;; esac
    for f in "$outc/lean/KLawC/Checks/$p"[0-9]*.lean; do
      grep -q '^theorem ' "$f" || record_failure "$(basename "$f") 에 정리가 없음"
    done
  done
  grep -q '^theorem p_000091_' "$outc/lean/KLawC/Periods.lean" 2>/dev/null || record_failure "견본에서 Periods.lean 정리가 생성되지 않음"
fi
oute="$tmp_root/expiry"
mkdir -p "$oute"
if ! "$KLAW_BUILD" all --raw tests/samples/sample_expiry --out "$oute" --date 20261209 > "$oute/log.txt" 2>&1; then
  tail -20 "$oute/log.txt"; record_failure "효력 기한 견본 생성(klaw-build)"
elif ! bash scripts/lake_gate.sh "$oute/lean" "$oute/lake.txt" KLawC/Shards --replay KLawC; then
  record_failure "효력 기한 견본의 생성 프로젝트 (빌드·샤드별 감사)"
else
  [ "$(grep -c '^theorem p_000214_.*before ⟨2020, 12, 31⟩ ⟨2026, 12, 9⟩ = true' "$oute/lean/KLawC/Periods.lean")" = 2 ] \
    || record_failure "효력 기한이 지난 조항의 날짜 정리 2개가 생성되지 않음"
fi
phase_end

phase_start "6d. Lean 게이트 변이 시험"
bash tests/test_check_gate.sh lean "$out/lean" || record_failure "게이트 변이 시험"
phase_end

phase_start "7. 시범판 빌드 + 공리 감사 + 커널 리플레이"
pl="$tmp_root/pilot.log"
bash scripts/lake_gate.sh pilot "$pl" "" --replay KLaw || record_failure "pilot 시범판 빌드·공리 감사·리플레이"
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

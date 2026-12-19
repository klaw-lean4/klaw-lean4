#!/usr/bin/env bash
set -uo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
tmp_root=$(mktemp -d) || { echo "mktemp 실패"; exit 1; }
[ -n "$tmp_root" ] && [ -d "$tmp_root" ] || { echo "mktemp 가 빈 경로를 냄"; exit 1; }
trap 'rm -rf "$tmp_root"' EXIT
check_jobs=2
fail=0
failures=()

record_failure() {
  fail=1
  failures+=("$*")
}

source "$root/scripts/check_runner.sh"
wait_checks

fallback_root="$tmp_root/fallback"
mkdir -p "$fallback_root"
(
  unset tmp_root check_jobs
  export TMPDIR="$fallback_root"
  source "$root/scripts/check_runner.sh"
  queue_check "runner defaults" bash -c 'printf "defaults ran\n"'
  wait_checks
) > "$tmp_root/defaults.log" 2>&1 || {
  cat "$tmp_root/defaults.log"
  echo "runner defaults failed with unset globals"
  exit 1
}
grep -q "PASS: runner defaults" "$tmp_root/defaults.log" || {
  cat "$tmp_root/defaults.log"
  echo "runner did not use defaults for unset globals"
  exit 1
}

fake_grep() {
  case "$1" in
    error) return 2 ;;
    no-match) return 1 ;;
  esac
}
fake_grep error | fake_grep no-match | fake_grep no-match
pipeline_status=("${PIPESTATUS[@]}")
record_pipeline_errors "injected grep pipeline" "${pipeline_status[@]}" \
  || { echo "pipeline command error was hidden"; exit 1; }
[ "${failures[0]}" = "injected grep pipeline (exit 2)" ] || {
  echo "unexpected pipeline failure: ${failures[0]}"
  exit 1
}
fail=0
failures=()
fake_grep no-match | fake_grep no-match | fake_grep no-match
pipeline_status=("${PIPESTATUS[@]}")
if record_pipeline_errors "no-match grep pipeline" "${pipeline_status[@]}"; then
  echo "no-match status was treated as a command error"
  exit 1
fi

# 상태가 없거나 숫자가 아니면 판정 자체가 깨진 것으로 기록해야 한다 (#776)
fail=0
failures=()
record_pipeline_errors "empty pipeline status" \
  || { echo "empty pipeline status was hidden"; exit 1; }
[ "$fail" -eq 1 ] || { echo "empty pipeline status did not set fail"; exit 1; }
# 인자 0개로 부르면 `set -u` 에서 `$1` 미바인딩으로 셸이 죽지 않고 실패로 기록해야 한다 (#873).
fail=0
failures=()
record_pipeline_errors || { echo "zero-arg pipeline status was hidden"; exit 1; }
[ "$fail" -eq 1 ] || { echo "zero-arg pipeline status did not set fail"; exit 1; }
printf '%s\n' "${failures[@]}" | grep -q "파이프라인 상태 없음" \
  || { echo "unexpected zero-arg failure: ${failures[*]}"; exit 1; }
fail=0
failures=()
record_pipeline_errors "non-numeric pipeline status" 0 abc 1 \
  || { echo "non-numeric pipeline status was hidden"; exit 1; }
[ "$fail" -eq 1 ] || { echo "non-numeric pipeline status did not set fail"; exit 1; }
printf '%s\n' "${failures[@]}" | grep -q "숫자가 아님" \
  || { echo "unexpected non-numeric failure: ${failures[*]}"; exit 1; }
fail=0
failures=()

{
  queue_check "runner success before failure" bash -c 'printf "first ran\n"'
  queue_check "runner injected failure" bash -c 'printf "injected output\n"; exit 7'
  queue_check "runner success after failure" bash -c 'printf "last ran\n"'
  wait_checks
  wait_checks
} > "$tmp_root/output.log" 2>&1

[ "$fail" -eq 1 ] || { echo "runner did not retain the failure"; exit 1; }
[ "${#failures[@]}" -eq 1 ] || { echo "runner failure count differs: ${#failures[@]}"; exit 1; }
[ "${failures[0]}" = "runner injected failure (exit 7)" ] || {
  echo "unexpected failure summary: ${failures[0]}"
  exit 1
}
grep -q "first ran" "$tmp_root/output.log" || { echo "first command output was lost"; exit 1; }
grep -q "injected output" "$tmp_root/output.log" || { echo "failed command output was lost"; exit 1; }
grep -q "last ran" "$tmp_root/output.log" || { echo "command after failure did not run"; exit 1; }

reset_state() {
  fail=0
  failures=()
}

# 1. queue_check 빈 명령·비숫자 check_jobs·예측 불가 로그 파일(심볼릭 링크 비추종)
reset_state
if queue_check "empty command"; then
  echo "empty queue_check command unexpectedly succeeded"; exit 1
fi
[ "$fail" -eq 1 ] || { echo "empty command was not recorded as failure"; exit 1; }

reset_state
check_jobs="abc"
queue_check "non-numeric jobs check" bash -c 'true' > /dev/null 2>&1
wait_checks > /dev/null 2>&1
check_jobs=2
[ "$fail" -eq 1 ] || { echo "non-numeric check_jobs was not rejected"; exit 1; }
printf '%s\n' "${failures[@]}" | grep -q "양의 정수" || { echo "unexpected check_jobs failure: ${failures[*]}"; exit 1; }

# 이름이 빈 queue_check 도 실패로 기록해야 한다.
reset_state
if queue_check "" bash -c 'true'; then
  echo "empty-name queue_check unexpectedly succeeded"; exit 1
fi
[ "$fail" -eq 1 ] || { echo "empty name was not recorded as failure"; exit 1; }

# 폴백 TMPDIR에 예측 가능 이름 심볼릭 링크를 심어도 절삭되지 않아야 한다.
# 서브셸은 check_runner.sh 를 다시 source 해 카운터가 0에서 시작하므로, 첫 로그의
# 예측 가능 이름은 check-$$-1.log 이다. 부모 카운터 값으로 심으면 이름이 어긋나
# 시험이 공허하게 통과한다 (#776). 가능한 카운터 값 전체에 로그·상태 파일 링크를 심는다.
sym_dir="$tmp_root/sym_fallback"
mkdir -p "$sym_dir"
victim="$tmp_root/victim.txt"
printf 'keep-me\n' > "$victim"
for n in 0 1 2 3 4 5 6 7 8; do
  ln -s "$victim" "$sym_dir/check-$$-$n.log"
  ln -s "$victim" "$sym_dir/check-$$-$n.status"
done
[ -e "$sym_dir/check-$$-$check_counter.log" ] || ln -s "$victim" "$sym_dir/check-$$-$check_counter.log"
# 서브셸의 출력과 종료 코드를 버리면 queue_check 자체가 실패해 대상 명령이 실행되지 않아도
# `$victim` 이 그대로 남아 통과한다 (#873). 실행 성공과 PASS 줄, 대상 명령의 출력을 모두 단언한다.
sym_log="$tmp_root/sym_fallback.log"
if ! (
  unset tmp_root check_jobs
  export TMPDIR="$sym_dir"
  source "$root/scripts/check_runner.sh"
  queue_check "mktemp safety" bash -c 'printf "overwrite\n"'
  wait_checks
) > "$sym_log" 2>&1; then
  cat "$sym_log"
  echo "mktemp safety subshell failed"
  exit 1
fi
grep -q "PASS: mktemp safety" "$sym_log" || {
  cat "$sym_log"
  echo "mktemp safety check did not report PASS"
  exit 1
}
grep -q "^overwrite$" "$sym_log" || {
  cat "$sym_log"
  echo "mktemp safety target command did not run"
  exit 1
}
[ "$(cat "$victim")" = "keep-me" ] || { echo "symlink target was truncated"; exit 1; }

# 동시성 상한(check_jobs)이 실제로 지켜지는지 본다 (#776).
# 각 작업이 flock 으로 현재 동시 실행 수를 세어 최대값을 남긴다.
conc_dir="$tmp_root/conc"
mkdir -p "$conc_dir"
printf '0\n' > "$conc_dir/cur"
printf '0\n' > "$conc_dir/max"
conc_task() {
  local cur max
  (
    flock -x 9
    cur=$(cat "$conc_dir/cur"); cur=$((cur + 1)); printf '%s\n' "$cur" > "$conc_dir/cur"
    max=$(cat "$conc_dir/max"); [ "$cur" -le "$max" ] || printf '%s\n' "$cur" > "$conc_dir/max"
  ) 9> "$conc_dir/lock"
  sleep 0.3
  (
    flock -x 9
    cur=$(cat "$conc_dir/cur"); printf '%s\n' "$((cur - 1))" > "$conc_dir/cur"
  ) 9> "$conc_dir/lock"
}
reset_state
check_jobs=2
{
  queue_check "conc 1" conc_task
  queue_check "conc 2" conc_task
  queue_check "conc 3" conc_task
  queue_check "conc 4" conc_task
  wait_checks
} > /dev/null 2>&1
[ "$fail" -eq 0 ] || { echo "concurrency tasks failed: ${failures[*]}"; exit 1; }
conc_max=$(cat "$conc_dir/max")
[ "$conc_max" -le 2 ] || { echo "check_jobs limit exceeded: max concurrency $conc_max"; exit 1; }
[ "$conc_max" -eq 2 ] || { echo "checks did not run in parallel: max concurrency $conc_max"; exit 1; }

# 상태 파일이 손상되면 성공으로 보지 않고 실패로 기록해야 한다 (#776).
reset_state
printf 'garbage\n' > "$tmp_root/bad_status"
printf 'log\n' > "$tmp_root/bad_status.log"
true &
pending_names=("corrupted status")
pending_pids=("$!")
pending_logs=("$tmp_root/bad_status.log")
pending_statuses=("$tmp_root/bad_status")
pending_count=1
wait_checks > /dev/null 2>&1
[ "$fail" -eq 1 ] || { echo "corrupted status file was treated as success"; exit 1; }
printf '%s\n' "${failures[@]}" | grep -q "corrupted status (exit 125)" \
  || { echo "unexpected corrupted-status failure: ${failures[*]}"; exit 1; }
reset_state

# 2. 문장 회귀 출력: 행 수 누락·중복 복제·id 불일치 거부
sent_dir="$tmp_root/sent"
mkdir -p "$sent_dir"
cat > "$sent_dir/in.jsonl" <<'EOF'
{"id":1,"text":"갑은 신고하여야 한다."}
{"id":2,"text":"을은 제출하여야 한다."}
{"id":3,"text":"병은 통지하여야 한다."}
EOF
valid_a='{"out":[{"fail":null,"ir":[{"mod":"OBL"}]}]}'
valid_b='{"out":[{"fail":null,"ir":[{"mod":"PRM"}]}]}'
valid_c='{"out":[{"fail":null,"ir":[{"mod":"PRH"}]}]}'

printf '%s\n' "$valid_a" > "$sent_dir/missing.jsonl"
reset_state
if check_sentences_output "$sent_dir/in.jsonl" "$sent_dir/missing.jsonl" > /dev/null 2>&1; then
  echo "missing sentence rows passed"; exit 1
fi
[ "$fail" -eq 1 ] || { echo "missing sentence failure not recorded"; exit 1; }

printf '%s\n%s\n%s\n' "$valid_a" "$valid_a" "$valid_a" > "$sent_dir/dup.jsonl"
reset_state
if check_sentences_output "$sent_dir/in.jsonl" "$sent_dir/dup.jsonl" > /dev/null 2>&1; then
  echo "duplicated identical sentence outputs passed"; exit 1
fi
[ "$fail" -eq 1 ] || { echo "duplicated output failure not recorded"; exit 1; }

cat > "$sent_dir/bad_id.jsonl" <<'EOF'
{"id":1,"out":[{"fail":null,"ir":[{"mod":"OBL"}]}]}
{"id":1,"out":[{"fail":null,"ir":[{"mod":"PRM"}]}]}
{"id":3,"out":[{"fail":null,"ir":[{"mod":"PRH"}]}]}
EOF
reset_state
if check_sentences_output "$sent_dir/in.jsonl" "$sent_dir/bad_id.jsonl" > /dev/null 2>&1; then
  echo "duplicate id sentence output passed"; exit 1
fi
[ "$fail" -eq 1 ] || { echo "duplicate id failure not recorded"; exit 1; }

printf '%s\n%s\n%s\n' "$valid_a" "$valid_b" "$valid_c" > "$sent_dir/ok.jsonl"
reset_state
check_sentences_output "$sent_dir/in.jsonl" "$sent_dir/ok.jsonl" || { echo "valid sentence output failed"; exit 1; }
[ "$fail" -eq 0 ] || { echo "valid sentence output set fail"; exit 1; }

# 3. 공리 감사 로그 부재·감사 줄 누락 거부
reset_state
if check_axiom_audit_log "$tmp_root/no_such_audit.log"; then
  echo "missing audit log passed"; exit 1
fi
[ "$fail" -eq 1 ] || { echo "missing audit log did not set fail"; exit 1; }

printf 'build done without audit line\n' > "$tmp_root/empty_audit.log"
reset_state
if check_axiom_audit_log "$tmp_root/empty_audit.log"; then
  echo "audit log without axiom line passed"; exit 1
fi
[ "$fail" -eq 1 ] || { echo "missing audit line did not set fail"; exit 1; }

printf 'info: KLawC/Audit.lean:15:0: axiom audit ok: 2129 declarations\n' > "$tmp_root/ok_audit.log"
reset_state
check_axiom_audit_log "$tmp_root/ok_audit.log" || { echo "valid audit log failed"; exit 1; }
printf '%s\n' "$axiom_audit_line" | grep -q "axiom audit ok: 2129" || { echo "unexpected axiom_audit_line: $axiom_audit_line"; exit 1; }

# 4. Rust 금지 토큰: 부재 디렉터리(exit 2) + 여러 줄 format! 적발 + 일반 비교 허용
rs_dir="$tmp_root/rs_emit"
mkdir -p "$rs_dir/bad" "$rs_dir/ok"
cat > "$rs_dir/bad/gen.rs" <<'EOF'
fn emit(name: &str) -> String {
    format!(
        "theorem {} : True := by\n  sorry\n",
        name
    )
}
EOF
cat > "$rs_dir/ok/safe.rs" <<'EOF'
fn classify(kind: &str) -> bool {
    // sorry in comment is fine
    let _ = format!("safe");
    let why = "opaque";
    kind == why
}
EOF
reset_state
if check_rust_banned_emit "$tmp_root/does_not_exist_dir" > /dev/null 2>&1; then
  echo "missing rust emit dir passed"; exit 1
fi
[ "$fail" -eq 1 ] || { echo "missing rust emit dir did not set fail"; exit 1; }

reset_state
if check_rust_banned_emit "$rs_dir/bad" > /dev/null 2>&1; then
  echo "multiline format! sorry passed"; exit 1
fi
[ "$fail" -eq 1 ] || { echo "multiline format! sorry did not set fail"; exit 1; }

reset_state
check_rust_banned_emit "$rs_dir/ok" || { echo "safe rust code failed banned emit check"; exit 1; }
[ "$fail" -eq 0 ] || { echo "safe rust code set fail"; exit 1; }

# 5. 중첩 .sh 구문 검사
sh_dir="$tmp_root/nested_sh"
mkdir -p "$sh_dir/sub"
printf '#!/usr/bin/env bash\necho ok\n' > "$sh_dir/top.sh"
printf '#!/usr/bin/env bash\nif true; then\n' > "$sh_dir/sub/broken.sh"
reset_state
if check_shell_syntax "$sh_dir" > /dev/null 2>&1; then
  echo "nested broken shell script passed"; exit 1
fi
[ "$fail" -eq 1 ] || { echo "nested broken shell script did not set fail"; exit 1; }
printf '#!/usr/bin/env bash\necho fixed\n' > "$sh_dir/sub/broken.sh"
reset_state
check_shell_syntax "$sh_dir" || { echo "valid nested shell scripts failed"; exit 1; }

# 6. 증분 동치 검사: 양쪽 faults.jsonl 부재 및 lean/sem 낡은 파일 거부
inc_a="$tmp_root/inc_a"
inc_b="$tmp_root/inc_b"
mkdir -p "$inc_a/lean/KLawC" "$inc_b/lean/KLawC" "$inc_a/sem" "$inc_b/sem"
printf '{"laws":1}\n' > "$inc_a/summary.json"
printf '{"laws":1}\n' > "$inc_b/summary.json"
reset_state
if check_incremental_equiv "$inc_a" "$inc_b" "$tmp_root/inc_w1" > /dev/null 2>&1; then
  echo "both-missing faults.jsonl passed"; exit 1
fi
[ "$fail" -eq 1 ] || { echo "missing faults.jsonl did not set fail"; exit 1; }

printf '{"k":1}\n' > "$inc_a/faults.jsonl"
printf '{"k":1}\n' > "$inc_b/faults.jsonl"
printf 'def a := 1\n' > "$inc_a/lean/KLawC/A.lean"
printf 'def a := 1\n' > "$inc_b/lean/KLawC/A.lean"
printf 'def stale := 2\n' > "$inc_b/lean/KLawC/Stale.lean"
printf '{}\n' > "$inc_a/sem/001.jsonl"
printf '{}\n' > "$inc_b/sem/001.jsonl"
reset_state
if check_incremental_equiv "$inc_a" "$inc_b" "$tmp_root/inc_w2" > /dev/null 2>&1; then
  echo "stale lean file in incremental output passed"; exit 1
fi
[ "$fail" -eq 1 ] || { echo "stale lean file did not set fail"; exit 1; }

rm -f "$inc_b/lean/KLawC/Stale.lean"
printf '{}\n' > "$inc_b/sem/stale.jsonl"
reset_state
if check_incremental_equiv "$inc_a" "$inc_b" "$tmp_root/inc_w3" > /dev/null 2>&1; then
  echo "stale sem file in incremental output passed"; exit 1
fi
rm -f "$inc_b/sem/stale.jsonl"
reset_state
check_incremental_equiv "$inc_a" "$inc_b" "$tmp_root/inc_w4" || { echo "identical incremental outputs failed"; exit 1; }

# 7. REVIEW 태그 표기 변형 거부
rev_dir="$tmp_root/rev"
mkdir -p "$rev_dir"
for bad_rev in '--REVIEW' '/- REVIEW -/' '-- REVIEW: #0' '-- REVIEW: #12abc'; do
  printf '%s\n' "$bad_rev" > "$rev_dir/Test.lean"
  reset_state
  if check_review_tags "$rev_dir" > /dev/null 2>&1; then
    echo "malformed REVIEW tag passed: $bad_rev"; exit 1
  fi
  [ "$fail" -eq 1 ] || { echo "malformed REVIEW tag did not set fail: $bad_rev"; exit 1; }
done
printf '%s\n' '-- REVIEW: #210 정상' > "$rev_dir/Test.lean"
reset_state
check_review_tags "$rev_dir" || { echo "valid REVIEW tag failed"; exit 1; }

# 8. install.sh 모순 플래그(exit 2) 및 lean-toolchain 부재 시 실패
rc=0
bash "$root/scripts/install.sh" --deps-only --no-deps > /dev/null 2>&1 || rc=$?
[ "$rc" -eq 2 ] || { echo "install.sh --deps-only --no-deps expected exit 2, got $rc"; exit 1; }

rc=0
bash "$root/scripts/install.sh" --deps-only --check > /dev/null 2>&1 || rc=$?
[ "$rc" -eq 2 ] || { echo "install.sh --deps-only --check expected exit 2, got $rc"; exit 1; }

inst_dir="$tmp_root/inst_empty_tc"
mkdir -p "$inst_dir/scripts" "$inst_dir/mock_bin"
cp "$root/scripts/install.sh" "$inst_dir/scripts/install.sh"
for tool in gcc jq cargo elan; do
  printf '#!/usr/bin/env bash\nexit 0\n' > "$inst_dir/mock_bin/$tool"
  chmod +x "$inst_dir/mock_bin/$tool"
done
rc=0
PATH="$inst_dir/mock_bin:$PATH" bash "$inst_dir/scripts/install.sh" --deps-only > /dev/null 2>&1 || rc=$?
[ "$rc" -ne 0 ] || { echo "install.sh --deps-only with missing lean-toolchain unexpectedly succeeded"; exit 1; }

# 9. ops/ 제외 분기(체크아웃 누락 실패 vs 아카이브·이미지 건너뜀) 및 최상위 설정(.gitignore·.gitattributes) 검증 (#786)
ops_missing_git_dir="$tmp_root/ops_missing_git_dir"
mkdir -p "$ops_missing_git_dir/.git"
reset_state
if run_ops_checks 1 "$ops_missing_git_dir" > /dev/null 2>&1; then
  echo "missing ops/ in .git directory checkout unexpectedly succeeded"; exit 1
fi
[ "$fail" -eq 1 ] || { echo "missing ops/ in .git directory checkout did not set fail"; exit 1; }

ops_missing_git_file="$tmp_root/ops_missing_git_file"
mkdir -p "$ops_missing_git_file"
printf 'gitdir: /tmp/fake-wt\n' > "$ops_missing_git_file/.git"
reset_state
if run_ops_checks 1 "$ops_missing_git_file" > /dev/null 2>&1; then
  echo "missing ops/ in worktree .git file checkout unexpectedly succeeded"; exit 1
fi
[ "$fail" -eq 1 ] || { echo "missing ops/ in worktree .git file checkout did not set fail"; exit 1; }

ops_archive_dir="$tmp_root/ops_archive_dir"
mkdir -p "$ops_archive_dir"
reset_state
ops_skip_msg=$(run_ops_checks 1 "$ops_archive_dir") || { echo "archive/image skip returned nonzero"; exit 1; }
[ "$fail" -eq 0 ] || { echo "archive/image skip unexpectedly set fail"; exit 1; }
printf '%s\n' "$ops_skip_msg" | grep -q "건너뜀" || { echo "missing explicit skip message: $ops_skip_msg"; exit 1; }

# 10. 최상위 설정 가드(.gitignore·.gitattributes·.dockerignore·.gemini) — #786, #898
reset_state
check_top_config "$root" || { echo "top config guard returned nonzero"; exit 1; }
[ "$fail" -eq 0 ] || { echo "top config guard failed on repo: ${failures[*]}"; exit 1; }

top_fixture() {
  local d=$1
  mkdir -p "$d/.gemini"
  cp "$root/.gemini/styleguide.md" "$d/.gemini/styleguide.md"
  cp "$root/.gemini/config.yaml" "$d/.gemini/config.yaml"
  cp "$root/.dockerignore" "$d/.dockerignore"
  cp "$root/.gitignore" "$d/.gitignore"
  cp "$root/.gitattributes" "$d/.gitattributes"
}
top_dir="$tmp_root/top_ok"
top_fixture "$top_dir"
reset_state
top_log=$(check_top_config "$top_dir")
[ "$fail" -eq 0 ] || { echo "top config fixture failed: ${failures[*]}"; exit 1; }
printf '%s\n' "$top_log" | grep -q "건너뜀" || { echo "top config fixture must print explicit skip: $top_log"; exit 1; }

reset_state
top_dir="$tmp_root/top_no_guide"
top_fixture "$top_dir"
rm "$top_dir/.gemini/styleguide.md"
if check_top_config "$top_dir" > /dev/null 2>&1; then
  echo "check_top_config returned 0 on missing styleguide"; exit 1
fi
[ "$fail" -eq 1 ] || { echo "missing styleguide was not caught"; exit 1; }

reset_state
top_dir="$tmp_root/top_drafts"
top_fixture "$top_dir"
sed 's/include_drafts: false/include_drafts: true/' "$top_dir/.gemini/config.yaml" > "$top_dir/.gemini/config.yaml.tmp" \
  && mv "$top_dir/.gemini/config.yaml.tmp" "$top_dir/.gemini/config.yaml"
if check_top_config "$top_dir" > /dev/null 2>&1; then
  echo "check_top_config returned 0 on include_drafts: true"; exit 1
fi
[ "$fail" -eq 1 ] || { echo "include_drafts: true was not caught"; exit 1; }

reset_state
top_dir="$tmp_root/top_assets"
top_fixture "$top_dir"
printf "  - 'assets/**'\n" >> "$top_dir/.gemini/config.yaml"
if check_top_config "$top_dir" > /dev/null 2>&1; then
  echo "check_top_config returned 0 on assets/** ignore"; exit 1
fi
[ "$fail" -eq 1 ] || { echo "assets/** ignore pattern was not caught"; exit 1; }

reset_state
top_dir="$tmp_root/top_ops"
top_fixture "$top_dir"
grep -vx 'ops' "$root/.dockerignore" > "$top_dir/.dockerignore"
if check_top_config "$top_dir" > /dev/null 2>&1; then
  echo "check_top_config returned 0 on missing ops line"; exit 1
fi
[ "$fail" -eq 1 ] || { echo "missing ops line in .dockerignore was not caught"; exit 1; }

reset_state
top_dir="$tmp_root/top_ops_neg"
top_fixture "$top_dir"
printf '!ops\n' >> "$top_dir/.dockerignore"
if check_top_config "$top_dir" > /dev/null 2>&1; then
  echo "check_top_config returned 0 on !ops negation"; exit 1
fi
[ "$fail" -eq 1 ] || { echo "!ops negation in .dockerignore was not caught"; exit 1; }

reset_state
top_dir="$tmp_root/top_broken_git"
top_fixture "$top_dir"
mkdir -p "$top_dir/.git"
if check_top_config "$top_dir" > /dev/null 2>&1; then
  echo "check_top_config returned 0 on broken .git directory"; exit 1
fi
[ "$fail" -eq 1 ] || { echo "broken .git directory was not caught"; exit 1; }

reset_state
top_dir="$tmp_root/top_scope"
top_fixture "$top_dir"
grep -v 'scripts/check_runner.sh' "$root/.gemini/styleguide.md" > "$top_dir/.gemini/styleguide.md"
check_top_config "$top_dir" > /dev/null 2>&1
[ "$fail" -eq 1 ] || { echo "styleguide without check_runner.sh scope was not caught"; exit 1; }

reset_state
top_dir="$tmp_root/top_gitignore"
top_fixture "$top_dir"
grep -vx '\*\*/target/' "$root/.gitignore" > "$top_dir/.gitignore"
check_top_config "$top_dir" > /dev/null 2>&1
[ "$fail" -eq 1 ] || { echo "missing **/target/ in .gitignore was not caught"; exit 1; }

reset_state
top_dir="$tmp_root/top_gitignore_env"
top_fixture "$top_dir"
grep -vx '\.env' "$root/.gitignore" > "$top_dir/.gitignore"
check_top_config "$top_dir" > /dev/null 2>&1
[ "$fail" -eq 1 ] || { echo "missing .env in .gitignore was not caught"; exit 1; }

reset_state
top_dir="$tmp_root/top_gitattributes"
top_fixture "$top_dir"
grep -vx 'ops/ export-ignore' "$root/.gitattributes" > "$top_dir/.gitattributes"
check_top_config "$top_dir" > /dev/null 2>&1
[ "$fail" -eq 1 ] || { echo "missing ops/ export-ignore in .gitattributes was not caught"; exit 1; }
reset_state

# #917: 선택 시간 제한 초과와 abort 정리.
(
  set -uo pipefail
  sub_tmp=$(mktemp -d) || exit 1
  tmp_root=$sub_tmp
  trap 'rm -rf "$sub_tmp"' EXIT
  fail=0
  failures=()
  record_failure() { fail=1; failures+=("$*"); }
  check_jobs=2
  source "$root/scripts/check_runner.sh"
  check_job_timeout=1
  started=$SECONDS
  queue_check "slow check" bash -c 'sleep 5 & wait'
  wait_checks
  [ "$fail" -eq 1 ] || { echo "timeout check did not fail"; exit 1; }
  printf '%s\n' "${failures[@]}" | grep -q 'slow check (exit 124)' \
    || { echo "unexpected timeout failure: ${failures[*]}"; exit 1; }
  [ $((SECONDS - started)) -lt 4 ] || { echo "timeout check took too long"; exit 1; }

  fail=0
  failures=()
  check_job_timeout=bad
  if queue_check "bad timeout" true; then echo "non-numeric timeout was accepted"; exit 1; fi
  [ "$fail" -eq 1 ] || { echo "bad timeout was not recorded"; exit 1; }

  fail=0
  failures=()
  unset check_job_timeout
  queue_check "abort me" bash -c 'sleep 30 & wait'
  abort_pending_checks
  [ "${pending_count:-0}" -eq 0 ] || { echo "pending checks not cleared"; exit 1; }
  [ "$fail" -eq 0 ] || { echo "abort recorded a failure: ${failures[*]}"; exit 1; }
  for leftover in "$sub_tmp"/*; do
    case "$leftover" in
      *check-log.*|*check-status.*) echo "abort left temp file: $leftover"; exit 1 ;;
    esac
  done

  # #917 대조: TERM 을 무시하는 후손도 abort·타임아웃 뒤에 남으면 안 된다.
  pid_dead() {
    local stat rest state
    if [ -r "/proc/$1/stat" ]; then
      { stat=$(<"/proc/$1/stat"); } 2>/dev/null || return 0
      rest=${stat##*) }
      state=${rest%% *}
      [ "$state" = "Z" ] || [ "$state" = "X" ]
    else
      ! kill -0 "$1" 2>/dev/null
    fi
  }
  wait_pidfile() {
    local i
    for i in $(seq 1 50); do
      [ -s "$1" ] && return 0
      sleep 0.1
    done
    return 1
  }
  assert_grandchild_dead() {
    local label=$1 pidfile=$2 pid
    pid=$(<"$pidfile")
    if ! pid_dead "$pid"; then
      kill -KILL "$pid" 2>/dev/null || :
      echo "$label left TERM-ignoring grandchild alive (pid $pid)"
      exit 1
    fi
  }

  fail=0
  failures=()
  queue_check "abort term-ignoring" bash -c \
    '(trap "" TERM; exec sleep 30) & echo $! > "$1"; wait' _ "$sub_tmp/abort_gc.pid"
  wait_pidfile "$sub_tmp/abort_gc.pid" || { echo "abort grandchild pidfile missing"; exit 1; }
  abort_pending_checks
  [ "${pending_count:-0}" -eq 0 ] || { echo "pending checks not cleared after abort"; exit 1; }
  assert_grandchild_dead "abort_pending_checks" "$sub_tmp/abort_gc.pid"

  fail=0
  failures=()
  check_job_timeout=1
  queue_check "timeout term-ignoring" bash -c \
    '(trap "" TERM; exec sleep 30) & echo $! > "$1"; wait' _ "$sub_tmp/timeout_gc.pid"
  wait_checks
  [ "$fail" -eq 1 ] || { echo "term-ignoring timeout check did not fail"; exit 1; }
  printf '%s\n' "${failures[@]}" | grep -q 'timeout term-ignoring (exit 124)' \
    || { echo "unexpected term-ignoring timeout failure: ${failures[*]}"; exit 1; }
  assert_grandchild_dead "queue_check timeout" "$sub_tmp/timeout_gc.pid"
  unset check_job_timeout

  # #917 대조(INV-03·10): SIGKILL 마감 뒤에도 그룹이 남으면 침묵 성공이 아니라
  # 경고와 실패여야 하고, 그룹이 비면 성공이어야 한다. 실제 SIGKILL 생존 프로세스는
  # 만들 수 없어 대기 판정을 주입해 가른다.
  (
    _check_kill_job() { :; }
    _check_wait_group_gone() { return 1; }
    if _check_terminate_group 424242 2>"$sub_tmp/term_survive.log"; then
      echo "surviving group was reported as success"
      exit 1
    fi
    grep -q 'SIGKILL 후에도' "$sub_tmp/term_survive.log" || {
      echo "surviving group warning missing"
      exit 1
    }
    _check_wait_group_gone() { return 0; }
    _check_terminate_group 424242 || {
      echo "gone group was reported as failure"
      exit 1
    }
  ) || exit 1
) || exit 1

echo "check runner mutations ok"

#!/usr/bin/env bash
set -uo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
tmp_root=$(mktemp -d)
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
echo "check runner mutations ok"

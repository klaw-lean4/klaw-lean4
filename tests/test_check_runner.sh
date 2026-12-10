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
{
  queue_check "runner success before failure" bash -c 'printf "first ran\n"'
  queue_check "runner injected failure" bash -c 'printf "injected output\n"; exit 7'
  queue_check "runner success after failure" bash -c 'printf "last ran\n"'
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

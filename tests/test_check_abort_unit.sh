#!/usr/bin/env bash
# 단위 시험: scripts/check.sh 에 인라인된 abort_pending_checks / cleanup_check 안전망 검증.
# - 양성 1: 빈 pending 상태에서 set -u 멱등 통과 및 tmp_log 삭제
# - 양성 2 (INV-07/INV-10): set -euo pipefail 호출자 EXIT 경로(cleanup_check)에서
#   /proc 스캔 도중 타 프로세스 소멸 경합이 있어도 중단되지 않고, SIGTERM 무시 후손 포함
#   프로세스 그룹 회수 및 log/status/.timed_out 마커를 모두 정리하며 exit 0 보존
# - 음성 (INV-03/INV-10): SIGKILL 후에도 생존 후손 잔존 시 침묵 통과하지 않고 exit 1 승격
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

SNIPPET="$TMP_DIR/inlined_subset.sh"
awk '/^pending_names=\(\)$/{p=1} /^trap cleanup_check EXIT$/{exit} p{print}' "$ROOT/scripts/check.sh" > "$SNIPPET"
if [ ! -s "$SNIPPET" ]; then
  echo "FAIL: scripts/check.sh 인라인 구간 추출 실패 (INV-03)" >&2
  exit 1
fi

# 1. 양성 대조: 빈 pending 상태에서 cleanup_check 가 exit 0 보존 + tmp_log 삭제
tmp_log1="$TMP_DIR/main1.log"
printf 'ok\n' > "$tmp_log1"
(
  set -euo pipefail
  # shellcheck disable=SC1090
  source "$SNIPPET"
  for fn in _check_group_has_live _check_kill_job _check_terminate_group abort_pending_checks cleanup_check; do
    declare -F "$fn" >/dev/null || { echo "FAIL: 필수 인라인 함수 누락: $fn" >&2; exit 1; }
  done
  tmp_log="$tmp_log1"
  ( exit 0 )
  cleanup_check
)
if [ -e "$tmp_log1" ]; then
  echo "FAIL: cleanup_check 가 tmp_log 를 삭제하지 않음" >&2
  exit 1
fi

# 2. 양성 대조(INV-07): set -euo pipefail + 단명 프로세스 경합 하 프로세스 그룹 회수 및 .timed_out 정리
log_f="$TMP_DIR/job1.log"
st_f="$TMP_DIR/job1.status"
to_f="${st_f}.timed_out"
pgid_f="$TMP_DIR/job1.pgid"
printf 'log\n' > "$log_f"
printf '124 5\n' > "$st_f"
printf '1\n' > "$to_f"

(
  for _ in $(seq 1 40); do
    ( : ) &
    sleep 0.03
  done
  wait
) >/dev/null 2>&1 &
churn_pid=$!

(
  set -euo pipefail
  # shellcheck disable=SC1090
  source "$SNIPPET"
  set -m
  (
    trap '' TERM
    bash -c "trap '' TERM; sleep 30" >/dev/null 2>&1 &
    wait
  ) >/dev/null 2>&1 &
  pgid=$!
  set +m
  printf '%s\n' "$pgid" > "$pgid_f"
  sleep 0.2
  set +e
  _check_group_has_live "$pgid" 0
  live_rc=$?
  set -e
  if [ "$live_rc" -ne 0 ]; then
    echo "FAIL: 시험용 프로세스 그룹($pgid) 미기동 (INV-03)" >&2
    exit 1
  fi
  pending_names=("stubborn_job")
  pending_pids=("$pgid")
  pending_logs=("$log_f")
  pending_statuses=("$st_f")
  pending_count=1
  ( exit 0 )
  cleanup_check
)
wait "$churn_pid" 2>/dev/null || :

pgid="$(cat "$pgid_f")"
if kill -0 -- "-$pgid" 2>/dev/null; then
  kill -KILL -- "-$pgid" 2>/dev/null || :
  echo "FAIL: cleanup_check 후에도 프로세스 그룹($pgid) 생존" >&2
  exit 1
fi
for f in "$log_f" "$st_f" "$to_f"; do
  if [ -e "$f" ]; then
    echo "FAIL: 임시 파일 미정리: $f" >&2
    exit 1
  fi
done

# 3. 음성 대조(INV-03/INV-10): SIGKILL 후에도 후손 잔존 시 rc=1 fail-closed 및 cleanup_check 승격
log2="$TMP_DIR/job2.log"
st2="$TMP_DIR/job2.status"
to2="${st2}.timed_out"
touch "$log2" "$st2" "$to2"

set +e
err_out="$(
  (
    set -euo pipefail
    # shellcheck disable=SC1090
    source "$SNIPPET"
    _check_kill_job() { :; }
    _check_wait_group_gone() { return 1; }
    pending_names=("unreaped_job")
    pending_pids=("999999")
    pending_logs=("$log2")
    pending_statuses=("$st2")
    pending_count=1
    ( exit 0 )
    cleanup_check
  ) 2>&1
)"
neg_rc=$?
set -e

if [ "$neg_rc" -ne 1 ]; then
  echo "FAIL: 후손 잔존 시 cleanup_check 가 exit 1 로 닫히지 않음 (got $neg_rc)" >&2
  exit 1
fi
case "$err_out" in
  *"SIGKILL 후에도 프로세스 그룹(pgid=999999)에 생존 후손"* ) ;;
  * ) echo "FAIL: 기대 경고 메시지 누락: $err_out" >&2; exit 1 ;;
esac
case "$err_out" in
  *"ERROR: 백그라운드 검사 후손 정리 실패"* ) ;;
  * ) echo "FAIL: cleanup_check 오류 승격 메시지 누락: $err_out" >&2; exit 1 ;;
esac
for f in "$log2" "$st2" "$to2"; do
  if [ -e "$f" ]; then
    echo "FAIL: 실패 경로 임시 파일 미정리: $f" >&2
    exit 1
  fi
done

echo "test_check_abort_unit: ALL OK"

#!/usr/bin/env bash
# 단위 시험: scripts/check.sh 에 인라인된 abort_pending_checks / cleanup_check 안전망 검증.
# 정본 klaw-infra ops/check_runner.sh (klaw-infra#50 @ 560886ba) 의 호출자 계약
# (record_failure + 상태 변수)과 동기화된 동작을 양성·음성 대조로 확인한다.
# - 양성 1: 빈 pending 상태에서 set -u 멱등 통과, tmp_log 삭제, 인라인 함수 전부 정의
# - 양성 2 (INV-07/INV-10): set -euo pipefail 호출자 EXIT 경로(cleanup_check)에서
#   /proc 스캔 도중 타 프로세스 소멸 경합이 있어도 중단되지 않고, SIGTERM 무시 후손 포함
#   프로세스 그룹 회수 및 log/status/.timed_out 마커를 모두 정리하며, 정본
#   abort_pending_checks 가 record_failure("<name> (exit N)") 로 실패를 기록해
#   exit 0 이 1 로 승격된다(침묵 통과 금지).
# - 음성 (INV-03/INV-10): SIGKILL 후에도 생존 후손 잔존 시 침묵 통과하지 않고 exit 1 승격
# - 양성 3: 종료 코드 보존(EXIT rc=7, TERM rc=143)과 정리 실패 승격(rm 실패 시 0→1, 4 유지)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

SNIPPET="$TMP_DIR/inlined_subset.sh"
if ! grep -q '^# BEGIN inlined subset$' "$ROOT/scripts/check.sh" \
  || ! grep -q '^# END inlined subset$' "$ROOT/scripts/check.sh"; then
  echo "FAIL: scripts/check.sh 인라인 구간 마커(# BEGIN/END inlined subset) 누락 (INV-03)" >&2
  exit 1
fi
awk '/^# BEGIN inlined subset$/{p=1;next} /^# END inlined subset$/{exit} p{print}' "$ROOT/scripts/check.sh" > "$SNIPPET"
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
  for fn in _check_group_has_live _check_group_live_pids _check_wait_group_gone \
            _check_kill_job _check_terminate_group abort_pending_checks \
            record_failure cleanup_check; do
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

# 2. 양성 대조(INV-07/INV-10): set -euo pipefail + 단명 프로세스 경합 하 프로세스 그룹 회수,
#    .timed_out 정리 및 정본 abort 실패 기록(record_failure → exit 0→1 승격)
log_f="$TMP_DIR/job1.log"
st_f="$TMP_DIR/job1.status"
to_f="${st_f}.timed_out"
pgid_f="$TMP_DIR/job1.pgid"
churn_stop="$TMP_DIR/churn.stop"
churn_marker="$TMP_DIR/cleanup.started"
churn_count_f="$TMP_DIR/churn.count"
err2_f="$TMP_DIR/job1.stderr"
printf 'log\n' > "$log_f"
printf '124 5\n' > "$st_f"
printf '1\n' > "$to_f"

# /proc churn (validNB-3): 고정 간격 sleep 지터 대신, cleanup_check 가 끝날 때까지
# 짧은 수명의 프로세스를 쉬지 않고 생성·회수한다. cleanup 시작 표식(churn_marker)
# 이후의 반복 수를 세어 churn 이 실제 정리(스캔) 구간과 겹쳤는지 단언한다.
(
  n=0
  overlap=0
  while [ ! -e "$churn_stop" ]; do
    if [ -e "$churn_marker" ]; then overlap=$((overlap + 1)); fi
    ( : ) &
    wait "$!" 2>/dev/null || :
    n=$((n + 1))
  done
  printf '%s %s\n' "$n" "$overlap" > "$churn_count_f"
) >/dev/null 2>&1 &
churn_runner_pid=$!

set +e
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
    exit 2
  fi
  pending_names=("stubborn_job")
  pending_pids=("$pgid")
  pending_logs=("$log_f")
  pending_statuses=("$st_f")
  pending_count=1
  touch "$churn_marker"
  ( exit 0 )
  cleanup_check
) 2>"$err2_f"
cleanup2_rc=$?
set -e
touch "$churn_stop"
wait "$churn_runner_pid" 2>/dev/null || :
read -r churn_n churn_overlap < "$churn_count_f"

if [ "$cleanup2_rc" -ne 1 ]; then
  echo "FAIL: 중단된 pending 작업의 실패 기록이 exit 0→1 로 승격되지 않음 (got $cleanup2_rc)" >&2
  exit 1
fi
if ! grep -q 'ERROR: stubborn_job (exit 124)' "$err2_f"; then
  echo "FAIL: 정본 abort 실패 기록(stubborn_job (exit 124)) 누락: $(cat "$err2_f")" >&2
  exit 1
fi
if ! grep -q 'ERROR: 백그라운드 검사가 중단되어 실패로 기록되었습니다' "$err2_f"; then
  echo "FAIL: cleanup_check 실패 기록 승격 메시지 누락: $(cat "$err2_f")" >&2
  exit 1
fi
if [ "${churn_overlap:-0}" -lt 20 ]; then
  echo "FAIL: /proc churn 이 cleanup 스캔 구간과 충분히 겹치지 않음 (overlap=$churn_overlap total=$churn_n)" >&2
  exit 1
fi

pgid="$(cat "$pgid_f")"
set +e
(
  # 스캔 중 소멸 경합으로 셸이 죽지 않게 set +e 에서 좀비를 제외한 생존 여부만 본다 (BLK-2).
  set +e
  # shellcheck disable=SC1090
  source "$SNIPPET"
  _check_wait_group_gone "$pgid" 0 20
)
group_gone_rc=$?
set -e
if [ "$group_gone_rc" -ne 0 ]; then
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
case "$err_out" in
  *"ERROR: unreaped_job (aborted, exit 125)"* ) ;;
  * ) echo "FAIL: 정본 abort 실패 기록(unreaped_job (aborted, exit 125)) 누락: $err_out" >&2; exit 1 ;;
esac
for f in "$log2" "$st2" "$to2"; do
  if [ -e "$f" ]; then
    echo "FAIL: 실패 경로 임시 파일 미정리: $f" >&2
    exit 1
  fi
done

# 4. 양성 대조: 종료 코드 보존(EXIT rc=7, TERM rc=143)과 정리 오류 승격
# 4a. EXIT 트랩 경로: exit 7 보존 + tmp_log 삭제
tmp_log7="$TMP_DIR/exit7.log"
printf 'x\n' > "$tmp_log7"
set +e
(
  set -euo pipefail
  # shellcheck disable=SC1090
  source "$SNIPPET"
  trap cleanup_check EXIT
  tmp_log="$tmp_log7"
  exit 7
) 2>"$TMP_DIR/exit7.err"
rc7=$?
set -e
if [ "$rc7" -ne 7 ]; then
  echo "FAIL: EXIT 종료 코드 보존 실패 (got $rc7, want 7): $(cat "$TMP_DIR/exit7.err")" >&2
  exit 1
fi
if [ -e "$tmp_log7" ]; then
  echo "FAIL: EXIT 경로 tmp_log 미삭제" >&2
  exit 1
fi

# 4b. TERM 트랩 경로: exit 143 보존 + tmp_log 삭제
tmp_log143="$TMP_DIR/term143.log"
printf 'x\n' > "$tmp_log143"
ready_f="$TMP_DIR/term143.ready"
cat > "$TMP_DIR/sigterm_child.sh" <<EOF
#!/usr/bin/env bash
set -euo pipefail
# shellcheck disable=SC1090
source "$SNIPPET"
tmp_log="$tmp_log143"
trap cleanup_check EXIT
trap 'exit 143' TERM
: > "$ready_f"
while :; do sleep 1; done
EOF
bash "$TMP_DIR/sigterm_child.sh" &
sig_pid=$!
for _ in $(seq 1 100); do
  [ -e "$ready_f" ] && break
  sleep 0.05
done
kill -TERM "$sig_pid" 2>/dev/null || :
set +e
wait "$sig_pid"
rc143=$?
set -e
if [ "$rc143" -ne 143 ]; then
  echo "FAIL: TERM 종료 코드 보존 실패 (got $rc143, want 143)" >&2
  exit 1
fi
if [ -e "$tmp_log143" ]; then
  echo "FAIL: TERM 경로 tmp_log 미삭제" >&2
  exit 1
fi

# 4c. 중단된 pending 작업이 실패로 기록돼도 기존 비영 종료 코드(3)는 보존
log3="$TMP_DIR/job3.log"
st3="$TMP_DIR/job3.status"
to3="${st3}.timed_out"
printf 'log\n' > "$log3"
printf '9 1\n' > "$st3"
printf '1\n' > "$to3"
set +e
(
  set -euo pipefail
  # shellcheck disable=SC1090
  source "$SNIPPET"
  _check_kill_job() { :; }
  _check_wait_group_gone() { return 0; }
  pending_names=("aborted3")
  pending_pids=("999998")
  pending_logs=("$log3")
  pending_statuses=("$st3")
  pending_count=1
  trap cleanup_check EXIT
  ( exit 3 )
) 2>"$TMP_DIR/exit3.err"
rc3=$?
set -e
if [ "$rc3" -ne 3 ]; then
  echo "FAIL: 실패 기록 시 기존 종료 코드 3 보존 실패 (got $rc3): $(cat "$TMP_DIR/exit3.err")" >&2
  exit 1
fi
if ! grep -q 'ERROR: aborted3 (exit 9)' "$TMP_DIR/exit3.err"; then
  echo "FAIL: abort 실패 기록(aborted3 (exit 9)) 누락: $(cat "$TMP_DIR/exit3.err")" >&2
  exit 1
fi
for f in "$log3" "$st3" "$to3"; do
  if [ -e "$f" ]; then
    echo "FAIL: 성공 정리 경로 임시 파일 미정리: $f" >&2
    exit 1
  fi
done

# 4d. 임시 로그 삭제 실패(rm -f — 디렉터리 대상) 시 st=0→1 승격 / st=4 보존
ro_target="$TMP_DIR/rm_fail_dir"
mkdir -p "$ro_target"
set +e
(
  set -euo pipefail
  # shellcheck disable=SC1090
  source "$SNIPPET"
  tmp_log="$ro_target"
  ( exit 0 )
  cleanup_check
) 2>"$TMP_DIR/rmfail0.err"
rc_rm0=$?
(
  set -euo pipefail
  # shellcheck disable=SC1090
  source "$SNIPPET"
  tmp_log="$ro_target"
  ( exit 4 )
  cleanup_check
) 2>"$TMP_DIR/rmfail4.err"
rc_rm4=$?
set -e
if [ "$rc_rm0" -ne 1 ]; then
  echo "FAIL: rm 실패 시 st=0→1 승격 실패 (got $rc_rm0)" >&2
  exit 1
fi
if ! grep -q 'ERROR: 임시 로그 삭제 실패' "$TMP_DIR/rmfail0.err"; then
  echo "FAIL: rm 실패 오류 메시지 누락: $(cat "$TMP_DIR/rmfail0.err")" >&2
  exit 1
fi
if [ "$rc_rm4" -ne 4 ]; then
  echo "FAIL: rm 실패 시 기존 종료 코드 4 보존 실패 (got $rc_rm4)" >&2
  exit 1
fi
if [ ! -d "$ro_target" ]; then
  echo "FAIL: rm 실패 대상 디렉터리가 사라짐" >&2
  exit 1
fi

echo "test_check_abort_unit: ALL OK"

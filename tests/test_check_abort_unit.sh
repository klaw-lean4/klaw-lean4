#!/usr/bin/env bash
# 단위 시험: scripts/check.sh 에 인라인된 abort_pending_checks / cleanup_check 안전망 검증.
# 정본 klaw-infra ops/check_runner.sh (klaw-infra develop @ 2fb011bd, klaw-infra#50 @ b0bd5e85) 의 호출자 계약
# (record_failure + 상태 변수)과 동기화된 동작을 양성·음성 대조로 확인한다.
# - 양성 1: 빈 pending 상태에서 set -u 멱등 통과, tmp_log 삭제, 인라인 함수 전부 정의
# - 양성 2 (INV-07/INV-10): set -euo pipefail 호출자 EXIT 경로(cleanup_check)에서
#   /proc 스캔 도중 타 프로세스 소멸 경합이 있어도 중단되지 않고, SIGTERM 무시 후손 포함
#   프로세스 그룹 회수 및 log/status/.timed_out 마커를 모두 정리하며, 정본
#   abort_pending_checks 가 record_failure("<name> (exit N)") 로 실패를 기록해
#   exit 0 이 1 로 승격된다(침묵 통과 금지).
# - 음성 (INV-03/INV-10): SIGKILL 후에도 생존 후손 잔존 시 침묵 통과하지 않고 exit 1 승격
# - 양성 3: 종료 코드 보존(EXIT rc=7, TERM rc=143)과 정리 실패 승격(rm 실패 시 0→1, 4 유지)
# - 동작 양성·음성 5d~5f (#1161 validNB-1): 6a 해시 대조와 무관하게 fail-closed 기본 함수들의 동작을 고정한다.
#   5d _check_wait_group_gone(생존 그룹 rc=1 / 대기 창 내 소멸 rc=0), 5e _check_terminate_group(TERM→KILL 에스컬레이션 회수),
#   5f _check_kill_job(리더 종료 후 같은 그룹 후손 회수).
# - 정본 갱신 절차: klaw-infra ops/check_runner.sh 가 바뀌면 새 정본을 scripts/check.sh 에 동기화한 뒤
#   KLAW_INFRA_CHECK_RUNNER=<정본 파일> bash tests/test_check_abort_unit.sh 로 6a(바이트 일치)와 1~5f(동작 대조)를
#   모두 통과시켜야 한다. 6a 의 해시 핀만 갱신하는 것으로는 동작 회귀(5d~5f)가 통과하지 않는다.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# mktemp 실패·빈 경로·비디렉터리를 검사하지 않으면 TMP_DIR 이 비거나 잘못돼 "$TMP_DIR/..." 가 / 절대경로나 비디렉터리 대상이 된다 (#917).
TMP_DIR="$(mktemp -d)" || { echo "FAIL: mktemp 실패" >&2; exit 1; }
[ -n "$TMP_DIR" ] || { echo "FAIL: mktemp 가 빈 경로를 냄" >&2; exit 1; }
[ -d "$TMP_DIR" ] || { echo "FAIL: mktemp 경로가 디렉터리가 아님: $TMP_DIR" >&2; exit 1; }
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

# 3b. 음성·양성 격리 대조(M12a/M12b 마스킹 해소): _check_failure_recorded=0 상태에서
#     abort_pending_checks 단독 비영 반환(abort_rc=1) 시 cleanup_check(scripts/check.sh:261)가
#     (3b-1) exit 0→1 승격(후손 정리 실패 메시지만 출력)과 (3b-2) 기존 비영 종료 코드(exit 4→4) 보존을 수행해야 한다.
tmp_log_3b1="$TMP_DIR/sec3b1.log"
tmp_log_3b2="$TMP_DIR/sec3b2.log"
printf 'ok\n' > "$tmp_log_3b1"
printf 'ok\n' > "$tmp_log_3b2"
set +e
err_3b1="$(
  (
    set -euo pipefail
    # shellcheck disable=SC1090
    source "$SNIPPET"
    abort_pending_checks() { return 1; }
    _check_failure_recorded=0
    tmp_log="$tmp_log_3b1"
    trap cleanup_check EXIT
    exit 0
  ) 2>&1
)"
rc_3b1=$?
err_3b2="$(
  (
    set -euo pipefail
    # shellcheck disable=SC1090
    source "$SNIPPET"
    abort_pending_checks() { return 1; }
    _check_failure_recorded=0
    tmp_log="$tmp_log_3b2"
    trap cleanup_check EXIT
    exit 4
  ) 2>&1
)"
rc_3b2=$?
set -e
if [ "$rc_3b1" -ne 1 ]; then
  echo "FAIL: 3b-1 abort_rc!=0 단독 경로에서 st=0→1 승격 실패 (got $rc_3b1, want 1): $err_3b1" >&2
  exit 1
fi
case "$err_3b1" in
  *"ERROR: 백그라운드 검사 후손 정리 실패"* ) ;;
  * ) echo "FAIL: 3b-1 후손 정리 실패 오류 메시지 누락: $err_3b1" >&2; exit 1 ;;
esac
case "$err_3b1" in
  *"ERROR: 백그라운드 검사가 중단되어 실패로 기록되었습니다"* )
    echo "FAIL: 3b-1 _check_failure_recorded=0 인데 실패 기록 메시지가 출력됨: $err_3b1" >&2
    exit 1
    ;;
esac
if [ -e "$tmp_log_3b1" ] || [ -e "$tmp_log_3b2" ]; then
  echo "FAIL: 3b tmp_log 미삭제" >&2
  exit 1
fi
if [ "$rc_3b2" -ne 4 ]; then
  echo "FAIL: 3b-2 abort_rc!=0 단독 경로에서 기존 비영 종료 코드 4 보존 실패 (got $rc_3b2, want 4): $err_3b2" >&2
  exit 1
fi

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

# 5. 신호 경계 음성 대조(INV-03/INV-10):
# 5a. set -u 하에서 pending 배열이 부분 갱신(pending_pids 에는 있으나 나머지 배열이 짧거나 비어 있는 중간 상태)일 때
#     abort_pending_checks 가 unbound variable 크래시 없이 커밋된 슬롯만 안전 회수한다.
# 5b. _check_runner_done_pids 에 이미 등록된 완료 작업은 중복 실패로 덮어쓰지 않고 건너뛴다.
# 5c. queue_check 의 pending_pids 커밋 직전 신호 경계(_check_runner_inflight_pid 만 설정된 상태)에서도
#     실제 프로세스 그룹을 끝까지 회수(고아 누수 0), 임시 파일을 정리하고 exit 0→1 로 승격한다.
log5a="$TMP_DIR/job5a.log"
st5a="$TMP_DIR/job5a.status"
to5a="${st5a}.timed_out"
printf 'log\n' > "$log5a"
printf '0 1\n' > "$st5a"

set +e
(
  set -euo pipefail
  # shellcheck disable=SC1090
  source "$SNIPPET"
  _check_kill_job() { :; }
  _check_wait_group_gone() { return 0; }
  # 인덱스 0 은 정상 커밋, 인덱스 1 은 pending_pids 만 있고 pending_statuses 가 누락된 반쪽 상태 모사
  pending_names=("committed_job")
  pending_logs=("$log5a")
  pending_statuses=("$st5a")
  pending_pids=("999991" "999992")
  pending_count=2
  ( exit 0 )
  cleanup_check
) 2>"$TMP_DIR/sec5a.err"
rc5a=$?
set -e
if [ "$rc5a" -ne 1 ]; then
  echo "FAIL: 5a 부분 배열 경계에서 cleanup_check 가 크래시 없이 exit 1 로 닫히지 않음 (got $rc5a): $(cat "$TMP_DIR/sec5a.err")" >&2
  exit 1
fi
if grep -qi 'unbound variable' "$TMP_DIR/sec5a.err"; then
  echo "FAIL: 5a 부분 배열 경계에서 unbound variable 발생: $(cat "$TMP_DIR/sec5a.err")" >&2
  exit 1
fi
if ! grep -q 'ERROR: committed_job (aborted, exit 125)' "$TMP_DIR/sec5a.err"; then
  echo "FAIL: 5a 커밋 슬롯 abort 기록 누락: $(cat "$TMP_DIR/sec5a.err")" >&2
  exit 1
fi
if [ -e "$log5a" ] || [ -e "$st5a" ] || [ -e "$to5a" ]; then
  echo "FAIL: 5a 커밋 슬롯 임시 파일 미정리" >&2
  exit 1
fi

# 5b. _check_runner_done_pids 에 등록된 완료 PASS 작업은 abort_pending_checks 가 실패로 덮어쓰지 않음
log5b="$TMP_DIR/job5b.log"
st5b="$TMP_DIR/job5b.status"
printf 'ok\n' > "$log5b"
printf '0 1\n' > "$st5b"
set +e
(
  set -euo pipefail
  # shellcheck disable=SC1090
  source "$SNIPPET"
  _check_kill_job() { echo "UNEXPECTED_KILL:$1" >&2; }
  pending_names=("already_done_pass")
  pending_logs=("$log5b")
  pending_statuses=("$st5b")
  pending_pids=("999993")
  pending_count=1
  _check_runner_done_pids=" 999993 "
  ( exit 0 )
  cleanup_check
) 2>"$TMP_DIR/sec5b.err"
rc5b=$?
set -e
if [ "$rc5b" -ne 0 ]; then
  echo "FAIL: 5b 이미 완료된 작업(_check_runner_done_pids)이 실패로 오판됨 (got $rc5b): $(cat "$TMP_DIR/sec5b.err")" >&2
  exit 1
fi
if [ -s "$TMP_DIR/sec5b.err" ]; then
  echo "FAIL: 5b 완료 작업에 불필요한 kill/오류 출력 발생: $(cat "$TMP_DIR/sec5b.err")" >&2
  exit 1
fi
rm -f "$log5b" "$st5b"

# 5b-2. 혼합 큐(done={A}, pending={A, B!=A}) 대조(M6 마스킹 방지): B의 실패 기록(rc=1)이 A의 doneskip 누락을 가리지 못하게
#       A에는 kill·실패 기록이 전혀 없고 B만 회수·기록되는지 검증한다.
log5b2_a="$TMP_DIR/job5b2_a.log"
st5b2_a="$TMP_DIR/job5b2_a.status"
log5b2_b="$TMP_DIR/job5b2_b.log"
st5b2_b="$TMP_DIR/job5b2_b.status"
printf 'ok\n' > "$log5b2_a"
printf '0 1\n' > "$st5b2_a"
printf 'pending\n' > "$log5b2_b"
printf '0 0\n' > "$st5b2_b"
set +e
(
  set -euo pipefail
  # shellcheck disable=SC1090
  source "$SNIPPET"
  _check_kill_job() { echo "KILL_CALLED:$1:$2" >&2; }
  _check_wait_group_gone() { return 0; }
  pending_names=("already_done_a" "live_pending_b")
  pending_logs=("$log5b2_a" "$log5b2_b")
  pending_statuses=("$st5b2_a" "$st5b2_b")
  pending_pids=("999993" "999994")
  pending_count=2
  _check_runner_done_pids=" 999993 "
  ( exit 0 )
  cleanup_check
) 2>"$TMP_DIR/sec5b2.err"
rc5b2=$?
set -e
if [ "$rc5b2" -ne 1 ]; then
  echo "FAIL: 5b-2 혼합 큐에서 미완료 B 작업이 exit 1 로 기록되지 않음 (got $rc5b2): $(cat "$TMP_DIR/sec5b2.err")" >&2
  exit 1
fi
if grep -qE 'KILL_CALLED:999993:|already_done_a' "$TMP_DIR/sec5b2.err"; then
  echo "FAIL: 5b-2 혼합 큐에서 완료된 A 작업(doneskip)이 중복 kill/실패 기록됨: $(cat "$TMP_DIR/sec5b2.err")" >&2
  exit 1
fi
if ! grep -q 'KILL_CALLED:999994:TERM' "$TMP_DIR/sec5b2.err" || ! grep -q 'ERROR: live_pending_b (aborted, exit 125)' "$TMP_DIR/sec5b2.err"; then
  echo "FAIL: 5b-2 혼합 큐에서 미완료 B 작업 회수/실패 기록 누락: $(cat "$TMP_DIR/sec5b2.err")" >&2
  exit 1
fi
rm -f "$log5b2_a" "$st5b2_a" "$log5b2_b" "$st5b2_b"

# 5b-3. inflight 경계 doneskip 대조(scripts/check.sh:208 해시 핀 마스킹 방지): _check_runner_inflight_pid 가
#       이미 _check_runner_done_pids 에 등록된 경우 6a/6c 해시 대조 없이 동작만으로도 kill/실패 오판을 차단해야 한다.
log5b3="$TMP_DIR/job5b3.log"
st5b3="$TMP_DIR/job5b3.status"
printf 'ok\n' > "$log5b3"
printf '0 1\n' > "$st5b3"
set +e
(
  set -euo pipefail
  # shellcheck disable=SC1090
  source "$SNIPPET"
  _check_kill_job() { echo "UNEXPECTED_INFLIGHT_KILL:$1" >&2; }
  _check_wait_group_gone() { return 0; }
  pending_names=()
  pending_logs=()
  pending_statuses=()
  pending_pids=()
  pending_count=0
  _check_runner_done_pids=" 999995 "
  _check_runner_inflight_pid="999995|${log5b3}|${st5b3}|already_done_inflight"
  ( exit 0 )
  cleanup_check
) 2>"$TMP_DIR/sec5b3.err"
rc5b3=$?
set -e
if [ "$rc5b3" -ne 0 ] || [ -s "$TMP_DIR/sec5b3.err" ]; then
  echo "FAIL: 5b-3 이미 완료된 inflight 작업(_check_runner_done_pids)이 실패로 오판됨 (rc=$rc5b3): $(cat "$TMP_DIR/sec5b3.err")" >&2
  exit 1
fi
rm -f "$log5b3" "$st5b3"

# 5c. _check_runner_inflight_pid 만 설정되고 pending_pids 미커밋인 신호 경계 고아 회수 실측
log5c="$TMP_DIR/job5c.log"
st5c="$TMP_DIR/job5c.status"
to5c="${st5c}.timed_out"
pgid5c_f="$TMP_DIR/job5c.pgid"
printf 'inflight\n' > "$log5c"
printf '0 0\n' > "$st5c"
printf '1\n' > "$to5c"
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
  inf_pgid=$!
  set +m
  printf '%s\n' "$inf_pgid" > "$pgid5c_f"
  sleep 0.2
  # pending_names/logs 만 올라가고 pending_pids 커밋 직전에 신호가 끼어든 상태
  pending_names=("inflight_orphan_job")
  pending_logs=("$log5c")
  pending_pids=()
  pending_statuses=()
  pending_count=0
  _check_runner_inflight_pid="${inf_pgid}|${log5c}|${st5c}|inflight_orphan_job"
  ( exit 0 )
  cleanup_check
) 2>"$TMP_DIR/sec5c.err"
rc5c=$?
set -e
if [ "$rc5c" -ne 1 ]; then
  echo "FAIL: 5c inflight 미커밋 경계 작업이 exit 0→1 로 승격되지 않음 (got $rc5c): $(cat "$TMP_DIR/sec5c.err")" >&2
  exit 1
fi
if grep -qi 'unbound variable' "$TMP_DIR/sec5c.err"; then
  echo "FAIL: 5c inflight 경계에서 unbound variable 발생: $(cat "$TMP_DIR/sec5c.err")" >&2
  exit 1
fi
if ! grep -q 'ERROR: inflight_orphan_job (aborted, exit 125)' "$TMP_DIR/sec5c.err"; then
  echo "FAIL: 5c inflight 작업 abort 실패 기록 누락: $(cat "$TMP_DIR/sec5c.err")" >&2
  exit 1
fi
inf_pgid="$(cat "$pgid5c_f")"
set +e
(
  set +e
  # shellcheck disable=SC1090
  source "$SNIPPET"
  _check_wait_group_gone "$inf_pgid" 0 20
)
inf_gone_rc=$?
set -e
if [ "$inf_gone_rc" -ne 0 ]; then
  kill -KILL -- "-$inf_pgid" 2>/dev/null || :
  echo "FAIL: 5c inflight 프로세스 그룹($inf_pgid) 고아 누수 발생" >&2
  exit 1
fi
for f in "$log5c" "$st5c" "$to5c"; do
  if [ -e "$f" ]; then
    echo "FAIL: 5c inflight 임시 파일 미정리: $f" >&2
    exit 1
  fi
done

# 5d. _check_wait_group_gone 동작 양성·음성 대조(INV-03/INV-10, #1161 validNB-1):
#     6a 해시 핀 갱신만으로는 통과하던 정본 회귀(항상 return 0, 대기 루프 미실행)를
#     해시 대조 없이 동작만으로 잡는다. cleanup_check 와 같은 호출 맥락(set +e)에서 부른다
#     (bash 5.2 set -e /proc 스캔 소멸 경합 보호).
# 5d-1. 음성: TERM 을 무시하는 생존 프로세스 그룹은 유예(0.5초)가 지나도 rc=1 로 생존을 보고해야 한다.
pgid5d_f="$TMP_DIR/job5d.pgid"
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
  printf '%s\n' "$pgid" > "$pgid5d_f"
  sleep 0.2
  set +e
  _check_wait_group_gone "$pgid" 0 5
  rc=$?
  set -e
  exit "$rc"
) 2>"$TMP_DIR/sec5d1.err"
rc5d1=$?
set -e
pgid5d="$(cat "$pgid5d_f")"
if [ "$rc5d1" -ne 1 ]; then
  kill -KILL -- "-$pgid5d" 2>/dev/null || :
  echo "FAIL: 5d-1 생존 프로세스 그룹을 _check_wait_group_gone 이 소멸로 오판 (got $rc5d1, want 1): $(cat "$TMP_DIR/sec5d1.err")" >&2
  exit 1
fi
kill -KILL -- "-$pgid5d" 2>/dev/null || :
set +e
(
  set -euo pipefail
  # shellcheck disable=SC1090
  source "$SNIPPET"
  set +e
  _check_wait_group_gone "$pgid5d" 0 20
) 2>/dev/null
rc5d_cleanup=$?
set -e
if [ "$rc5d_cleanup" -ne 0 ]; then
  echo "FAIL: 5d-1 시험 그룹($pgid5d)이 SIGKILL 뒤에도 소멸로 보고되지 않음 (got $rc5d_cleanup)" >&2
  exit 1
fi

# 5d-2. 양성: 0.3초 뒤 스스로 끝나는 그룹은 즉시 오판하지 않고 대기 창 안에서 소멸을 기다려 rc=0 을 반환해야 한다.
set +e
(
  set -euo pipefail
  # shellcheck disable=SC1090
  source "$SNIPPET"
  set -m
  ( sleep 0.3 ) >/dev/null 2>&1 &
  pgid=$!
  set +m
  set +e
  _check_wait_group_gone "$pgid" 0 20
  rc=$?
  set -e
  exit "$rc"
) 2>"$TMP_DIR/sec5d2.err"
rc5d2=$?
set -e
if [ "$rc5d2" -ne 0 ]; then
  echo "FAIL: 5d-2 대기 창 안에 소멸하는 프로세스 그룹을 기다리지 못함 (got $rc5d2, want 0): $(cat "$TMP_DIR/sec5d2.err")" >&2
  exit 1
fi

# 5e. _check_terminate_group 양성 대조(INV-03/INV-10): TERM 을 무시하는 그룹에 대해 TERM→유예→KILL 로
#     에스컬레이션해 실제로 회수(rc=0)해야 한다(KILL 에스컬레이션 제거·조기 성공 회귀를 동작으로 잡는다).
pgid5e_f="$TMP_DIR/job5e.pgid"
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
  printf '%s\n' "$pgid" > "$pgid5e_f"
  sleep 0.2
  set +e
  _check_terminate_group "$pgid"
  rc=$?
  set -e
  exit "$rc"
) 2>"$TMP_DIR/sec5e.err"
rc5e=$?
set -e
pgid5e="$(cat "$pgid5e_f")"
if [ "$rc5e" -ne 0 ]; then
  kill -KILL -- "-$pgid5e" 2>/dev/null || :
  echo "FAIL: 5e _check_terminate_group 이 TERM 무시 그룹을 KILL 로 회수하지 못함 (got $rc5e): $(cat "$TMP_DIR/sec5e.err")" >&2
  exit 1
fi
set +e
(
  set -euo pipefail
  # shellcheck disable=SC1090
  source "$SNIPPET"
  set +e
  _check_wait_group_gone "$pgid5e" 0 20
) 2>/dev/null
rc5e_gone=$?
set -e
if [ "$rc5e_gone" -ne 0 ]; then
  kill -KILL -- "-$pgid5e" 2>/dev/null || :
  echo "FAIL: 5e _check_terminate_group 이 rc=0 을 반환했으나 프로세스 그룹($pgid5e) 잔존" >&2
  exit 1
fi

# 5f. _check_kill_job 양성 대조(INV-03/INV-10): 리더가 이미 종료했어도 같은 프로세스 그룹의 생존
#     후손에게 신호가 가야 한다(그룹 신호 폴백 제거 회귀를 동작으로 잡는다).
leader5f_f="$TMP_DIR/job5f.pgid"
ready5f_f="$TMP_DIR/job5f.ready"
set +e
(
  set -euo pipefail
  # shellcheck disable=SC1090
  source "$SNIPPET"
  export READY5F_F="$ready5f_f"
  set -m
  (
    bash -c 'printf %s "$$" > "$READY5F_F"; exec sleep 30' </dev/null >/dev/null 2>&1 &
    # 고정 sleep 대신 후손이 실제로 떴다는 준비 파일을 기다린 뒤 리더가 종료한다.
    for _ in $(seq 1 100); do
      [ -e "$READY5F_F" ] && break
      sleep 0.1
    done
    [ -e "$READY5F_F" ]
  ) </dev/null >/dev/null 2>&1 &
  leader=$!
  set +m
  printf '%s\n' "$leader" > "$leader5f_f"
  # 고정 sleep 대신 리더 종료(소멸/좀비)와 후손 생존(같은 그룹, 좀비 아님)을
  # 함께 폴링해 시험 성립 조건을 결정론적으로 확인한다. 여기서
  # _check_group_has_live 를 쓰면 안 된다: set -e 아래에서 /proc 스캔 중
  # 사라지는 프로세스의 stat 읽기 실패가 서브셸을 종료시키는 플레이크가 된다.
  setup_ok=0
  desc=""
  for _ in $(seq 1 100); do
    if [ -z "$desc" ] && [ -s "$READY5F_F" ]; then
      desc="$(cat "$READY5F_F" 2>/dev/null || :)"
    fi
    leader_state=""
    leader_pgrp=""
    if [ -r "/proc/$leader/stat" ]; then
      leader_stat="$(cat "/proc/$leader/stat" 2>/dev/null || :)"
      leader_rest="${leader_stat##*) }"
      leader_state="${leader_rest%% *}"
      leader_rest="${leader_rest#* }"
      leader_rest="${leader_rest#* }"
      leader_pgrp="${leader_rest%% *}"
    fi
    desc_state=""
    desc_pgrp=""
    if [ -n "$desc" ] && [ -r "/proc/$desc/stat" ]; then
      desc_stat="$(cat "/proc/$desc/stat" 2>/dev/null || :)"
      desc_rest="${desc_stat##*) }"
      desc_state="${desc_rest%% *}"
      desc_rest="${desc_rest#* }"
      desc_rest="${desc_rest#* }"
      desc_pgrp="${desc_rest%% *}"
    fi
    leader_gone=0
    case "$leader_state" in
      "") leader_gone=1 ;;
      Z|X) [ "$leader_pgrp" = "$leader" ] && leader_gone=1 ;;
    esac
    if [ "$leader_gone" -eq 1 ] && [ "$desc_pgrp" = "$leader" ]; then
      case "$desc_state" in
        ""|Z|X) ;;
        *) setup_ok=1; break ;;
      esac
    fi
    sleep 0.1
  done
  if [ "$setup_ok" -ne 1 ]; then
    exit 3
  fi
  set +e
  _check_kill_job "$leader" TERM
  _check_wait_group_gone "$leader" 0 50
  rc=$?
  set -e
  exit "$rc"
) 2>"$TMP_DIR/sec5f.err"
rc5f=$?
set -e
leader5f="$(cat "$leader5f_f")"
if [ "$rc5f" -eq 3 ]; then
  kill -KILL -- "-$leader5f" 2>/dev/null || :
  echo "FAIL: 5f 시험용 리더 종료 후 후손이 그룹에 남아 있지 않음(시험 성립 실패)" >&2
  exit 1
fi
if [ "$rc5f" -ne 0 ]; then
  echo "5f 잔존 그룹 구성원(pgid=$leader5f):" >&2
  ps -eo pid,ppid,pgid,stat,comm 2>/dev/null | awk -v g="$leader5f" '$3 == g' >&2 || :
  kill -KILL -- "-$leader5f" 2>/dev/null || :
  echo "FAIL: 5f 리더 종료 후 _check_kill_job 이 같은 그룹 후손을 회수하지 못함 (got $rc5f): $(cat "$TMP_DIR/sec5f.err")" >&2
  exit 1
fi

# 6. 정본 7개 블록(상태 초기화 + 인라인 6함수) 바이트 일치 및 드리프트 감지 대조(INV-03/INV-10, #1161 validNB-1)
verify_canonical_7blocks() {
  local target_check_sh="$1"
  local ext_runner="${2:-}"
  python3 - "$target_check_sh" "$ext_runner" <<'PY'
import hashlib, pathlib, re, sys

check_path = pathlib.Path(sys.argv[1])
ext_path_raw = sys.argv[2]
txt = check_path.read_text(encoding="utf-8")

EXPECTED_INFRA_REV = "2fb011bdaef98a0e04354af7eeca860ba8d28a85"
EXPECTED_COMBINED = "d19e6ce02df4ef20a733ec8ca3847cb1903ddbf759064fb1e955c26958badc30"
EXPECTED_BLOCKS = [
    ("__init__", "0afd65aa1e9c1e909ca678742b52b1ed02b631cb1bc61a93b01c25115c40f5f8"),
    ("_check_group_has_live", "4f6eade912dfadb57e7d50e6beea09795c4dd8828e5dff117659435d2e46e85b"),
    ("_check_group_live_pids", "fc1e408d9edf2facdd49e66435ab9cdf591391ad59ed4321872793c561c339e6"),
    ("_check_wait_group_gone", "a4b3b6c1ce8a066c17349e5c9e18a4a12bc53185018feb3867b15eab68426d50"),
    ("_check_kill_job", "bf687d97c9b6cd3f935a19ae9718ee5fdb3de75d3d2eb9194e0255c84bd97ad2"),
    ("_check_terminate_group", "ec4358d725b3d795f553e0df93f4358a2cedf2876c54076c4575153658c5d2a0"),
    ("abort_pending_checks", "a5f19fad85210504cf08f587e3f19daf4c0592e222693be43bb125e5e38e6b0a"),
]

rev_m = re.search(r"^# CANONICAL_INFRA_REV:\s*([0-9a-f]{40})$", txt, re.M)
sha_m = re.search(r"^# CANONICAL_7BLOCKS_SHA256:\s*([0-9a-f]{64})$", txt, re.M)
if not rev_m or rev_m.group(1) != EXPECTED_INFRA_REV:
    print(f"FAIL: CANONICAL_INFRA_REV mismatch or missing (want {EXPECTED_INFRA_REV})", file=sys.stderr)
    sys.exit(1)
if not sha_m or sha_m.group(1) != EXPECTED_COMBINED:
    print(f"FAIL: CANONICAL_7BLOCKS_SHA256 header mismatch or missing (want {EXPECTED_COMBINED})", file=sys.stderr)
    sys.exit(1)

sub_m = re.search(r"^# BEGIN inlined subset\n(.*?)^# END inlined subset\n", txt, re.M | re.S)
if not sub_m:
    print("FAIL: BEGIN/END inlined subset markers missing", file=sys.stderr)
    sys.exit(1)
subset = sub_m.group(1)

def extract_block(src: str, name: str) -> str:
    if name == "__init__":
        m = re.search(r'(if \[ -z "\$\{_check_runner_loaded:-\}" \]; then\n.*?\nfi\n)', src, re.S)
    else:
        m = re.search(rf'(^{re.escape(name)}\(\) \{{\n.*?^\}}\n)', src, re.M | re.S)
    if not m:
        print(f"FAIL: canonical block missing: {name}", file=sys.stderr)
        sys.exit(1)
    return m.group(1)

ext_txt = None
if ext_path_raw:
    ep = pathlib.Path(ext_path_raw)
    if not ep.is_file():
        print(f"FAIL: KLAW_INFRA_CHECK_RUNNER not found: {ext_path_raw}", file=sys.stderr)
        sys.exit(1)
    ext_txt = ep.read_text(encoding="utf-8")

concat = []
for name, want_sha in EXPECTED_BLOCKS:
    blk = extract_block(subset, name)
    got_sha = hashlib.sha256(blk.encode("utf-8")).hexdigest()
    if got_sha != want_sha:
        print(f"FAIL: block {name} drifted from canonical SHA-256 (got {got_sha}, want {want_sha})", file=sys.stderr)
        sys.exit(1)
    if ext_txt is not None:
        ext_blk = extract_block(ext_txt, name)
        if blk != ext_blk:
            print(f"FAIL: block {name} differs byte-for-byte from external check_runner.sh", file=sys.stderr)
            sys.exit(1)
    concat.append(f"=== {name} ===\n{blk}")

combined = hashlib.sha256("".join(concat).encode("utf-8")).hexdigest()
if combined != EXPECTED_COMBINED:
    print(f"FAIL: combined 7-block SHA-256 mismatch (got {combined}, want {EXPECTED_COMBINED})", file=sys.stderr)
    sys.exit(1)
PY
}

# 6a. 양성: 현재 scripts/check.sh 의 7개 블록이 병합된 정본(2fb011bd) 해시( 및 지정 시 외부 정본 파일)와 100% 바이트 일치
verify_canonical_7blocks "$ROOT/scripts/check.sh" "${KLAW_INFRA_CHECK_RUNNER:-}"

# 6b. 음성 1: scripts/check.sh 인라인 7개 블록 중 1바이트라도 변이되면 즉시 실패(exit 1)해야 한다
mut_check_sh="$TMP_DIR/check_mutated_block.sh"
sed 's/tries=${3:-20}/tries=${3:-21}/' "$ROOT/scripts/check.sh" > "$mut_check_sh"
set +e
verify_canonical_7blocks "$mut_check_sh" "" 2>"$TMP_DIR/sec6b.err"
rc6b=$?
set -e
if [ "$rc6b" -eq 0 ]; then
  echo "FAIL: 6b 인라인 블록 1바이트 변이가 정본 바이트 일치 검사를 통과함" >&2
  exit 1
fi

# 6c. 음성 2 & 양성 2: 외부 정본 파일(ops/check_runner.sh 모사본)의 비인라인 함수(wait_checks)만 이동한 경우는 통과(rc=0),
#     7개 대상 블록 중 하나가 이동하면 즉시 실패(rc!=0)해야 한다.
fake_runner_ok="$TMP_DIR/fake_check_runner_ok.sh"
{
  printf '#!/usr/bin/env bash\n'
  printf '%s\n' 'wait_checks() { _check_runner_waiting=1; return 0; }'
  cat "$SNIPPET"
} > "$fake_runner_ok"
verify_canonical_7blocks "$ROOT/scripts/check.sh" "$fake_runner_ok"

fake_runner_drift="$TMP_DIR/fake_check_runner_drift.sh"
sed 's/pending_count=0/pending_count=0 # drift/' "$fake_runner_ok" > "$fake_runner_drift"
set +e
verify_canonical_7blocks "$ROOT/scripts/check.sh" "$fake_runner_drift" 2>"$TMP_DIR/sec6c.err"
rc6c=$?
set -e
if [ "$rc6c" -eq 0 ]; then
  echo "FAIL: 6c 외부 정본 7개 블록 이동(드리프트)이 감지되지 않음" >&2
  exit 1
fi

# 7. mktemp 가드 음성 대조(INV-10): PATH 앞에 가짜 mktemp 를 두고 이 스크립트를
# 자식 모드로 다시 불러 mktemp 실패·빈 경로·비디렉터리에서 가드가 각각의 진단으로 조기
# fail-closed 하고 기존 파일을 훼손하지 않는지 확인한다. 이 대조가 없으면 가드를 지우거나
# 약화해도 어떤 시험도 실패하지 않는다. 자식 인자는 재귀를 막는다.
if [ "${1:-}" != "--mktemp-negative-control-child" ]; then
  : > "$TMP_DIR/not-a-dir"
  for mode in fail empty nondir; do
    stub="$TMP_DIR/mktemp-stub-$mode"
    mkdir -p "$stub"
    case "$mode" in
      fail) printf '%s\n' '#!/usr/bin/env bash' 'exit 1' > "$stub/mktemp" ;;
      empty) printf '%s\n' '#!/usr/bin/env bash' 'exit 0' > "$stub/mktemp" ;;
      nondir) printf '%s\n' '#!/usr/bin/env bash' 'printf "%s\n" "$MKTEMP_STUB_NONDIR"' > "$stub/mktemp" ;;
    esac
    chmod +x "$stub/mktemp"
    set +e
    out=$(MKTEMP_STUB_NONDIR="$TMP_DIR/not-a-dir" PATH="$stub:$PATH" bash "${BASH_SOURCE[0]}" --mktemp-negative-control-child 2>&1)
    rc=$?
    set -e
    if [ "$rc" -ne 1 ]; then
      echo "FAIL: mktemp $mode 음성 대조 종료코드 불일치 (expected 1, got $rc)" >&2
      exit 1
    fi
    case "$mode" in
      fail) want='FAIL: mktemp 실패' ;;
      empty) want='FAIL: mktemp 가 빈 경로를 냄' ;;
      nondir) want="FAIL: mktemp 경로가 디렉터리가 아님: $TMP_DIR/not-a-dir" ;;
    esac
    if ! grep -Fq -- "$want" <<<"$out"; then
      echo "FAIL: mktemp $mode 가드 진단 누락 ('$want'): $out" >&2
      exit 1
    fi
  done
  if [ ! -f "$TMP_DIR/not-a-dir" ]; then
    echo "FAIL: mktemp nondir 가드가 기존 파일을 삭제함" >&2
    exit 1
  fi
fi

echo "test_check_abort_unit: ALL OK"

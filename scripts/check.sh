#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

# 백그라운드 검사 정리(abort_pending_checks, #917). 대기 중 검사가 있을 때
# 신호·EXIT 경로에서 후손까지 정리하는 안전망이다.
# check_runner.sh 정본은 klaw-infra 저장소의 ops/check_runner.sh 다
# (klaw-infra#31 결정). 이 저장소에는 사본을 두지 않으며, 아래 코드는
# check.sh 실행 경로상 필수한 최소 부분집합만 정본에서 인라인한 것이다.
# 동기화 기준 정본: klaw-lean4/klaw-infra develop
#   2fb011bdaef98a0e04354af7eeca860ba8d28a85 (klaw-infra#50 병합 head b0bd5e8554836c7b5f8019e99536af03b35fed4c) 의 ops/check_runner.sh
# CANONICAL_INFRA_REV: 2fb011bdaef98a0e04354af7eeca860ba8d28a85
# CANONICAL_7BLOCKS_SHA256: d19e6ce02df4ef20a733ec8ca3847cb1903ddbf759064fb1e955c26958badc30
# 인라인 함수 6개: _check_group_has_live, _check_group_live_pids,
#   _check_wait_group_gone, _check_kill_job, _check_terminate_group,
#   abort_pending_checks.
# 정본의 해당 부분이 바뀌면 이 부분집합도 함께 동기화한다.
# 동기화 뒤에는 `bash tests/test_check_abort_unit.sh` (정본 파일 대조: KLAW_INFRA_CHECK_RUNNER=<경로>)의
# 6a 바이트 일치와 1~5f 동작 양성·음성 대조를 모두 통과시켜야 한다(해시 핀 갱신만으로는 불통과).
#
# 정본 abort_pending_checks 는 정본 헤더의 호출자 계약대로 record_failure 와
# 상태 변수(_check_runner_waiting, _check_runner_aborted_pids,
# _check_runner_done_pids, _check_runner_inflight_pid)를 요구한다.
# check.sh 는 queue_check/wait_checks 없이 이 부분집합만 쓰므로 pending_* 는
# 늘 비어 있지만, 정본 함수를 바이트 일치로 유지하기 위해 아래 최소 호환
# 정의를 둔다: record_failure 는 실패를 stderr 로 남기고
# _check_failure_recorded 를 1 로 세워, cleanup_check 가 종료 코드를 0→1 로
# 승격한다(INV-03, 중단된 검사가 침묵 통과하지 않게).

# BEGIN inlined subset
# 상태 초기화는 정본과 동일하게 최초 1회만 한다(재-source 시 pending 보존).
if [ -z "${_check_runner_loaded:-}" ]; then
  pending_names=()
  pending_pids=()
  pending_logs=()
  pending_statuses=()
  _check_runner_waiting=0
  _check_runner_aborted_pids=" "
  _check_runner_done_pids=" "
  _check_runner_inflight_pid=""
  check_counter=0
  pending_count=0
  _check_runner_loaded=1
fi

# 정본 abort_pending_checks 가 부르는 record_failure 의 최소 호환 정의.
_check_failure_recorded=0
record_failure() {
  printf 'ERROR: %s\n' "$1" >&2
  _check_failure_recorded=1
}

# 프로세스 그룹에 살아 있는(좀비 제외) 구성원이 남았는지 본다 (#917).
# $1=pgid, $2=제외할 pid(작업 리더 자신 등, 기본 0). /proc 가 없으면 그룹 존재
# 확인으로 폴백한다(그 경우 제외 pid 만 남은 그룹도 살아 있다고 볼 수 있다).
_check_group_has_live() {
  local pgid=$1 exclude=${2:-0} d pid stat rest state pgrp
  if [ -d /proc ]; then
    for d in /proc/[0-9]*; do
      pid=${d#/proc/}
      [ "$pid" = "$exclude" ] && continue
      { stat=$(<"$d/stat"); } 2>/dev/null || continue
      # comm 은 괄호 안에 공백·괄호를 품을 수 있어 마지막 ') ' 뒤부터 읽는다:
      # state ppid pgrp ...
      rest=${stat##*) }
      state=${rest%% *}
      rest=${rest#* }
      rest=${rest#* }
      pgrp=${rest%% *}
      if [ "$pgrp" = "$pgid" ]; then
        case "$state" in
          Z|X) ;;
          *) return 0 ;;
        esac
      fi
    done
    return 1
  fi
  kill -0 -- "-$pgid" 2>/dev/null
}

# 그룹에 살아 있는 구성원 pid 목록을 공백으로 이어 출력한다 (#917).
# $1=pgid, $2=제외할 pid. 명령 치환 서브셸 자신도 제외한다.
_check_group_live_pids() {
  local pgid=$1 exclude=${2:-0} d pid stat rest state pgrp out=""
  if [ -d /proc ]; then
    for d in /proc/[0-9]*; do
      pid=${d#/proc/}
      [ "$pid" = "$exclude" ] && continue
      [ "$pid" = "${BASHPID:-0}" ] && continue
      { stat=$(<"$d/stat"); } 2>/dev/null || continue
      rest=${stat##*) }
      state=${rest%% *}
      rest=${rest#* }
      rest=${rest#* }
      pgrp=${rest%% *}
      if [ "$pgrp" = "$pgid" ]; then
        case "$state" in
          Z|X) ;;
          *) out="$out $pid" ;;
        esac
      fi
    done
    printf '%s\n' "${out# }"
    return 0
  fi
  printf '\n'
}

# 그룹이 빌 때까지 최대 $3*0.1초 기다린다 (#917).
_check_wait_group_gone() {
  local pgid=$1 exclude=${2:-0} tries=${3:-20} i
  for ((i = 0; i < tries; i++)); do
    _check_group_has_live "$pgid" "$exclude" || return 0
    sleep 0.1
  done
  ! _check_group_has_live "$pgid" "$exclude"
}

# 작업 리더 pid 로 신호를 보낸다. 리더가 자기 그룹의 리더일 때만 그룹 전체에
# 보내고, 아니면(남의 그룹에 속한 pid) 그 pid 에만 보낸다 (#917).
_check_kill_job() {
  local pid=$1 sig=$2 stat rest pgrp
  if [ -r "/proc/$pid/stat" ]; then
    { stat=$(<"/proc/$pid/stat"); } 2>/dev/null || stat=""
    if [ -n "$stat" ]; then
      rest=${stat##*) }
      rest=${rest#* }
      rest=${rest#* }
      pgrp=${rest%% *}
      if [ "$pgrp" != "$pid" ]; then
        kill -"$sig" "$pid" 2>/dev/null || :
        return 0
      fi
    fi
  fi
  # 리더가 이미 죽었어도 같은 그룹의 후손이 남을 수 있어 그룹 신호를 먼저 시도한다.
  kill -"$sig" -- "-$pid" 2>/dev/null || kill -"$sig" "$pid" 2>/dev/null || :
}

# 그룹에 TERM 을 보내고 유예 뒤에도 남으면 KILL 한다 (#917).
# SIGKILL 마감 뒤에도 남으면 침묵 성공으로 덮지 않고 경고와 함께 실패한다 (INV-03).
_check_terminate_group() {
  local pid=$1
  _check_kill_job "$pid" TERM
  if ! _check_wait_group_gone "$pid" 0 20; then
    _check_kill_job "$pid" KILL
    if ! _check_wait_group_gone "$pid" 0 20; then
      printf '[경고] SIGKILL 후에도 프로세스 그룹(pgid=%s)에 생존 후손이 남아 있습니다\n' "$pid" >&2
      return 1
    fi
  fi
}

# 대기 중인 백그라운드 검사를 모두 끝내고 임시 파일을 지운다 (#917).
# 호출자의 신호·EXIT 정리에서 부를 수 있게 남겨 둔다. 각 작업은 queue_check 가
# 자기 프로세스 그룹으로 띄우므로, 그룹 TERM→유예→KILL 로 후손까지 정리한다.
abort_pending_checks() {
  local i n pid rc=0 job_rc job_elapsed inflight=""
  local -a snap_names=() snap_pids=() snap_logs=() snap_statuses=()
  inflight=${_check_runner_inflight_pid:-}
  _check_runner_inflight_pid=""
  # pending_pids 가 항상 가장 마지막에 append 되고 가장 먼저 비워지므로,
  # pending_pids 기준 커밋된 항목만 스냅샷하고 _check_runner_done_pids 에
  # 이미 등록된 완료 작업은 건너뛴다 (중간 상태 unbound variable 및 이중 기록 차단, INV-03).
  n=${#pending_pids[@]}
  local a_pid a_name a_log a_status
  for ((i = 0; i < n; i++)); do
    a_pid=${pending_pids[$i]-}
    a_name=${pending_names[$i]-}
    a_log=${pending_logs[$i]-}
    a_status=${pending_statuses[$i]-}
    [ -n "$a_pid" ] && [ -n "${pending_statuses[$i]+x}" ] || break
    if [ "$a_pid" = "$inflight" ]; then
      inflight=""
    fi
    case "${_check_runner_done_pids:- }" in
      *" ${a_pid} "*) continue ;;
    esac
    snap_names+=("$a_name")
    snap_pids+=("$a_pid")
    snap_logs+=("$a_log")
    snap_statuses+=("$a_status")
  done
  # 전역 pending_pids 와 pending_count 를 먼저 비워, 정리 도중 신호가 다시 들어와 abort 가
  # 재진입해도 같은 작업을 중복 처리하거나 소멸한 배열을 참조해 죽지 않는다.
  pending_pids=()
  pending_count=0
  pending_names=()
  pending_logs=()
  pending_statuses=()
  if [ -n "$inflight" ]; then
    local inf_pid=${inflight%%|*} inf_rest=${inflight#*|} inf_log inf_status inf_name found_inf=0
    inf_log=${inf_rest%%|*}
    inf_rest=${inf_rest#*|}
    inf_status=${inf_rest%%|*}
    inf_name=${inf_rest#*|}
    for i in "${!snap_pids[@]}"; do
      if [ "${snap_pids[$i]}" = "$inf_pid" ]; then
        found_inf=1
        break
      fi
    done
    if [ "$found_inf" -eq 0 ]; then
      case "${_check_runner_done_pids:- }" in
        *" ${inf_pid} "*) ;;
        *)
          snap_names+=("$inf_name")
          snap_pids+=("$inf_pid")
          snap_logs+=("$inf_log")
          snap_statuses+=("$inf_status")
          ;;
      esac
    fi
  fi
  _check_runner_done_pids=" "
  for i in "${!snap_pids[@]}"; do
    _check_kill_job "${snap_pids[$i]}" TERM
  done
  for i in "${!snap_pids[@]}"; do
    pid=${snap_pids[$i]}
    if ! _check_wait_group_gone "$pid" 0 20; then
      _check_kill_job "$pid" KILL
      if ! _check_wait_group_gone "$pid" 0 20; then
        printf '[경고] SIGKILL 후에도 프로세스 그룹(pgid=%s)에 생존 후손이 남아 있습니다\n' "$pid" >&2
        rc=1
      fi
    fi
    wait "$pid" 2>/dev/null || :
    # wait_checks 밖에서 abort_pending_checks 가 호출돼도 이미 실패했거나 중단된
    # 작업이 침묵 통과(fail=0)로 사라지지 않게 실패를 기록한다 (INV-03).
    if [ -r "${snap_statuses[$i]}" ] && read -r job_rc job_elapsed < "${snap_statuses[$i]}" \
      && [[ "$job_rc" =~ ^[0-9]+$ ]] && [ "$job_rc" -ne 0 ]; then
      record_failure "${snap_names[$i]} (exit $job_rc)"
    else
      record_failure "${snap_names[$i]} (aborted, exit 125)"
    fi
    if [ "${_check_runner_waiting:-0}" -gt 0 ]; then
      _check_runner_aborted_pids="${_check_runner_aborted_pids:- }${pid} "
    fi
    rm -f "${snap_logs[$i]}" "${snap_statuses[$i]}" "${snap_statuses[$i]}.timed_out"
  done
  return "$rc"
}

# 임시 로그는 오류·신호로 빠지든 항상 정리하고, 정리 실패는 성공으로 덮지 않는다 (#917).
tmp_log=""
cleanup_check() {
  local st=$? abort_rc=0
  # bash 5.2 의 set -e 하에서는 abort_pending_checks 의 /proc 스캔 도중 대상
  # 프로세스가 소멸하면 $(<"/proc/<pid>/stat") 가 셸을 즉시 비정상 종료하므로,
  # abort_pending_checks 호출 구간에만 errexit 를 끈다 (validNB-1).
  set +e
  abort_pending_checks
  abort_rc=$?
  set -e
  if [ "$abort_rc" -ne 0 ]; then
    echo "ERROR: 백그라운드 검사 후손 정리 실패" >&2
    if [ "$st" -eq 0 ]; then st=1; fi
  fi
  if [ "${_check_failure_recorded:-0}" -ne 0 ]; then
    echo "ERROR: 백그라운드 검사가 중단되어 실패로 기록되었습니다" >&2
    if [ "$st" -eq 0 ]; then st=1; fi
  fi
  if [ -n "$tmp_log" ]; then
    if ! rm -f -- "$tmp_log"; then
      echo "ERROR: 임시 로그 삭제 실패: $tmp_log" >&2
      if [ "$st" -eq 0 ]; then st=1; fi
    fi
  fi
  exit "$st"
}
# END inlined subset

trap cleanup_check EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP

echo "[check] 1. bash -n on scripts/"
for sh in scripts/*.sh; do
  [ -f "$sh" ] && bash -n "$sh"
done

echo "[check] 2. Lean banned tokens / opaque / import check"
if grep -rnE "(^\s*(axiom|opaque)\s+|\b(sorry|admit)\b|implemented_by)" lean/KLawC/ lean/KLawC.lean 2>/dev/null | grep -vE "^[^:]+:[0-9]+:\s*--"; then
  echo "ERROR: banned Lean token found in lean/" >&2
  exit 1
fi

echo "[check] 3. cargo build --locked --workspace"
cargo build --locked --workspace

echo "[check] 4. cargo test --locked --workspace"
cargo test --locked --workspace

echo "[check] 4b. bash tests/test_lake_gate_unit.sh"
bash tests/test_lake_gate_unit.sh

echo "[check] 4c. bash tests/test_check_abort_unit.sh"
bash tests/test_check_abort_unit.sh
echo "[check] 4d. bash tests/test_bootstrap.sh"
bash tests/test_bootstrap.sh

echo "[check] 4e. python3 tests/test_render_readme_results.py"
python3 tests/test_render_readme_results.py
echo "[check] 4f. python3 tests/test_repos_bump.py"
python3 tests/test_repos_bump.py
echo "[check] 4g. python3 tests/test_aggregate_findings.py"
python3 tests/test_aggregate_findings.py
echo "[check] 4h. python3 scripts/test_remote_build_worker.py"
python3 scripts/test_remote_build_worker.py

echo "[check] 5. Lean build (lean/)"
if [ -x scripts/lake_gate.sh ]; then
  tmp_log="$(mktemp)" || { echo "ERROR: 임시 로그 생성 실패" >&2; exit 1; }
  [ -n "$tmp_log" ] && [ -f "$tmp_log" ] || { echo "ERROR: mktemp 가 빈 경로를 냄" >&2; exit 1; }
  bash scripts/lake_gate.sh lean "$tmp_log"
  rm -f -- "$tmp_log" || { echo "ERROR: 임시 로그 삭제 실패: $tmp_log" >&2; exit 1; }
  tmp_log=""
else
  (cd lean && lake build)
fi

echo "[check] 6. Pilot Lean build (pilot/)"
if [ -d pilot ]; then
  (cd pilot && lake build)
fi

echo "[check] 7. supply-chain-check (매니페스트·잠금 고정, #921)"
cargo run --locked --quiet --bin klaw-tools -- supply-chain-check --root .

echo "[check] 7b. license-notices (크레이트 라이선스 고지 생성, #921)"
notices_tmp="$(mktemp)"
if [ -z "$notices_tmp" ] || [ ! -f "$notices_tmp" ]; then
  echo "ERROR: license-notices 임시 파일 생성 실패" >&2
  exit 1
fi
cargo run --locked --quiet --bin klaw-tools -- license-notices --root . --out "$notices_tmp"
if [ ! -s "$notices_tmp" ] || ! grep -q '^| 패키지 | 버전 | 라이선스 | 출처 |' "$notices_tmp"; then
  echo "ERROR: license-notices 생성 결과가 비어 있거나 표 형식이 아님" >&2
  rm -f -- "$notices_tmp"
  exit 1
fi
rm -f -- "$notices_tmp"

echo "[check] 8. bash tests/test_install_pin.sh"
bash tests/test_install_pin.sh

echo "[check] 9. PR governance workflow and install guard contract"
bash tests/test_pr_governance_workflow.sh
echo "CHECK OK"

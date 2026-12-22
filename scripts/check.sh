#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

# 백그라운드 검사 정리(abort_pending_checks, #917). 대기 중 검사가 있을 때
# 신호·EXIT 경로에서 후손까지 정리하는 안전망이다.
# check_runner.sh 정본은 klaw-infra 저장소의 ops/check_runner.sh 다
# (klaw-infra#31 결정). 이 저장소에는 사본을 두지 않으며, 아래 코드는
# check.sh 실행 경로상 필수한 최소 부분집합만 정본에서 인라인한 것이다.
# 정본의 해당 부분이 바뀌면 이 부분집합도 함께 동기화한다.
pending_names=()
pending_pids=()
pending_logs=()
pending_statuses=()
pending_count=0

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
# 호출자의 신호·EXIT 정리에서 부를 수 있게 남겨 둔다. 정본의 queue_check 가
# 각 작업을 자기 프로세스 그룹으로 띄우므로, 그룹 TERM→유예→KILL 로 후손까지 정리한다.
abort_pending_checks() {
  local i pid rc=0
  for i in "${!pending_pids[@]}"; do
    _check_kill_job "${pending_pids[$i]}" TERM
  done
  for i in "${!pending_pids[@]}"; do
    pid=${pending_pids[$i]}
    if ! _check_wait_group_gone "$pid" 0 20; then
      _check_kill_job "$pid" KILL
      if ! _check_wait_group_gone "$pid" 0 20; then
        printf '[경고] SIGKILL 후에도 프로세스 그룹(pgid=%s)에 생존 후손이 남아 있습니다\n' "$pid" >&2
        rc=1
      fi
    fi
    wait "$pid" 2>/dev/null || :
    rm -f "${pending_logs[$i]}" "${pending_statuses[$i]}" "${pending_statuses[$i]}.timed_out"
  done
  pending_names=()
  pending_pids=()
  pending_logs=()
  pending_statuses=()
  pending_count=0
  return "$rc"
}

# 임시 로그는 오류·신호로 빠지든 항상 정리하고, 정리 실패는 성공으로 덮지 않는다 (#917).
tmp_log=""
cleanup_check() {
  local st=$?
  # bash 5.2 의 set -e 하에서는 if ! ... 안에서도 $(<"/proc/<pid>/stat") 대상이
  # 스캔 도중 소멸하면 셸이 즉시 비정상 종료하므로 EXIT 정리 진입 시 errexit 를 끈다.
  set +e
  if ! abort_pending_checks; then
    echo "ERROR: 백그라운드 검사 후손 정리 실패" >&2
    [ "$st" -eq 0 ] && st=1
  fi
  if [ -n "$tmp_log" ]; then
    if ! rm -f -- "$tmp_log"; then
      echo "ERROR: 임시 로그 삭제 실패: $tmp_log" >&2
      [ "$st" -eq 0 ] && st=1
    fi
  fi
  exit "$st"
}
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

echo "[check] 8. bash tests/test_install_pin.sh"
bash tests/test_install_pin.sh

echo "[check] 9. PR governance workflow and install guard contract"
bash tests/test_pr_governance_workflow.sh
echo "CHECK OK"

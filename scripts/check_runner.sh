pending_names=()
pending_pids=()
pending_logs=()
pending_statuses=()
check_counter=0
pending_count=0

record_pipeline_errors() {
  # 인자 0개로 불려도 `set -u` 에서 `$1` 미바인딩으로 셸이 죽지 않게 기본 이름을 쓴다 (#873).
  local label=${1:-record_pipeline_errors} status
  if [ "$#" -gt 0 ]; then shift; fi
  # 상태가 없거나 숫자가 아니면 파이프라인 판정 자체가 깨진 것이므로 침묵 통과시키지 않는다 (#776).
  if [ "$#" -eq 0 ]; then
    record_failure "$label (파이프라인 상태 없음)"
    return 0
  fi
  for status in "$@"; do
    if ! [[ "$status" =~ ^[0-9]+$ ]]; then
      record_failure "$label (파이프라인 상태가 숫자가 아님: $status)"
      return 0
    fi
    if [ "$status" -ge 2 ]; then
      record_failure "$label (exit $status)"
      return 0
    fi
  done
  return 1
}

wait_checks() {
  local i rc elapsed
  if [ "$pending_count" -gt 0 ]; then
    for i in "${!pending_pids[@]}"; do
      wait "${pending_pids[$i]}" || :
      # 리더가 강제 종료돼 후손만 남은 경우까지 그룹째 정리한다 (#917).
      if _check_group_has_live "${pending_pids[$i]}" 0; then
        _check_terminate_group "${pending_pids[$i]}" \
          || record_failure "${pending_names[$i]} (SIGKILL 후에도 후손 잔존)"
      fi
      if [ -r "${pending_statuses[$i]}" ] && read -r rc elapsed < "${pending_statuses[$i]}" \
        && [[ "$rc" =~ ^[0-9]+$ ]] && [[ "$elapsed" =~ ^[0-9]+$ ]]; then
        :
      else
        rc=125
        elapsed=unknown
      fi
      echo "--- ${pending_names[$i]} ---"
      [ ! -s "${pending_logs[$i]}" ] || cat "${pending_logs[$i]}"
      if [ "$rc" -eq 0 ]; then
        echo "PASS: ${pending_names[$i]} (${elapsed}s)"
        rm -f "${pending_logs[$i]}" "${pending_statuses[$i]}"
      else
        record_failure "${pending_names[$i]} (exit $rc)"
        if [ "${CHECK_KEEP_TMP:-0}" != "1" ]; then
          rm -f "${pending_logs[$i]}" "${pending_statuses[$i]}"
        fi
      fi
    done
  fi
  pending_names=()
  pending_pids=()
  pending_logs=()
  pending_statuses=()
  pending_count=0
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
    rm -f "${pending_logs[$i]}" "${pending_statuses[$i]}"
  done
  pending_names=()
  pending_pids=()
  pending_logs=()
  pending_statuses=()
  pending_count=0
  return "$rc"
}

queue_check() {
  local name=${1:-} log status base_dir jobs
  if [ "$#" -lt 2 ] || [ -z "$name" ]; then
    record_failure "${name:-queue_check}: 실행할 명령이 없음"
    return 1
  fi
  shift
  base_dir=${tmp_root:-${TMPDIR:-/tmp}}
  jobs=${check_jobs:-2}
  if ! [[ "$jobs" =~ ^[1-9][0-9]*$ ]]; then
    record_failure "check_jobs 는 양의 정수여야 합니다 (현재: $jobs)"
    jobs=1
  fi
  # 선택 시간 제한(초). 비어 있으면 제한 없음 (#917).
  local timeout_s=${check_job_timeout:-}
  if [ -n "$timeout_s" ]; then
    if ! [[ "$timeout_s" =~ ^[1-9][0-9]*$ ]]; then
      record_failure "check_job_timeout 는 양의 정수여야 합니다 (현재: $timeout_s)"
      return 1
    fi
    if ! command -v timeout >/dev/null 2>&1; then
      record_failure "$name: check_job_timeout 을 쓰려면 timeout 명령이 필요합니다"
      return 1
    fi
  fi
  if ! log=$(mktemp "$base_dir/check-log.XXXXXX") || ! status=$(mktemp "$base_dir/check-status.XXXXXX"); then
    rm -f "${log:-}" "${status:-}"
    record_failure "$name: 임시 로그 파일 생성 실패"
    return 1
  fi
  check_counter=$((check_counter + 1))
  # 작업을 자기 프로세스 그룹으로 띄워 abort·타임아웃 때 후손까지 신호가 닿게
  # 한다 (#917). set -m 인 동안 백그라운드 작업이 새 그룹 리더가 되고, 호출자의
  # 모니터 모드는 원래대로 되돌린다. 셸 함수 명령도 그대로 실행할 수 있다.
  local was_monitor=0 job_pid
  case $- in
    *m*) was_monitor=1 ;;
  esac
  set -m
  (
    # 호출자의 정리 트랩이 작업 서브셸에서 실행되지 않게 지운다 (#917).
    trap - EXIT INT TERM HUP
    local started=$SECONDS rc leader=${BASHPID:-$$}
    if [ -n "$timeout_s" ]; then
      # --foreground 가 없으면 timeout 이 명령을 별도 프로세스 그룹으로 띄워
      # 그룹 정리가 후손에 닿지 않는다. 같은 그룹에 두고, 직접 자식에게만 가는
      # timeout 신호 뒤의 후손 정리는 아래 그룹 TERM→KILL 이 맡는다 (#917).
      timeout --foreground --kill-after=2 "$timeout_s" "$@" > "$log" 2>&1 < /dev/null
      rc=$?
    elif "$@" > "$log" 2>&1; then
      rc=0
    else
      rc=$?
    fi
    # 명령이 끝났어도 같은 그룹에 후손이 남으면 정리한다. timeout 은 직접 자식에게만
    # 신호를 보내므로, TERM 무시 후손은 여기서 그룹 TERM→유예→KILL 로 끊는다 (#917).
    if _check_group_has_live "$leader" "$leader"; then
      trap '' TERM
      kill -TERM -- "-$leader" 2>/dev/null || :
      if ! _check_wait_group_gone "$leader" "$leader" 20; then
        if [ ! -d /proc ]; then
          # 후손 pid 를 가릴 수 없는 환경에서는 상태를 먼저 기록하고 그룹째 끊는다.
          printf '%s %s\n' "$rc" "$((SECONDS - started))" > "$status"
          kill -KILL -- "-$leader" 2>/dev/null || :
          exit "$rc"
        fi
        # 리더까지 KILL 하면 부모 셸이 작업 종료 알림을 찍으므로, 남은 후손
        # pid 만 골라 KILL 한다. 그 사이 새로 생긴 후손은 반복해 확인한다.
        local attempt leftover_pids
        for attempt in 1 2 3; do
          leftover_pids=$(_check_group_live_pids "$leader" "$leader")
          [ -n "$leftover_pids" ] || break
          # shellcheck disable=SC2086
          kill -KILL $leftover_pids 2>/dev/null || :
          _check_wait_group_gone "$leader" "$leader" 20 && break
        done
      fi
    fi
    printf '%s %s\n' "$rc" "$((SECONDS - started))" > "$status"
    exit "$rc"
  ) &
  job_pid=$!
  if [ "$was_monitor" -eq 0 ]; then
    set +m
  fi
  pending_names+=("$name")
  pending_pids+=("$job_pid")
  pending_logs+=("$log")
  pending_statuses+=("$status")
  pending_count=$((pending_count + 1))
  if [ "$pending_count" -ge "$jobs" ]; then wait_checks; fi
}

check_shell_syntax() {
  local sh_files sh_file
  if [ "$#" -eq 0 ]; then
    record_failure "셸 구문 검사 대상 디렉터리가 없음"
    return 1
  fi
  if ! sh_files=$(find "$@" -type f -name '*.sh' | sort); then
    record_failure "셸 스크립트 목록 검색 실패"
    return 1
  fi
  if [ -z "$sh_files" ]; then
    record_failure "검사할 셸 스크립트가 없음"
    return 1
  fi
  local had_err=0
  while IFS= read -r sh_file; do
    [ -n "$sh_file" ] || continue
    if ! bash -n "$sh_file"; then
      record_failure "셸 구문 오류: $sh_file"
      had_err=1
    fi
  done <<< "$sh_files"
  return "$had_err"
}

check_rust_banned_emit() {
  local d hits_file rs_banned rc found
  if [ "$#" -eq 0 ]; then
    record_failure "Rust Lean 생성기 금지 토큰 검사 대상이 없음"
    return 1
  fi
  for d in "$@"; do
    if [ ! -d "$d" ]; then
      record_failure "Rust Lean 생성기 금지 토큰 검사 대상 디렉터리 없음: $d"
      return 1
    fi
  done
  rs_banned='native_decide|\+native|\bsorry\b|\bsorryAx\b|\badmit\b|\baxiom\b|\bopaque\b|\bunsafe\b|implemented_by|@\[extern|debug\.skipKernelTC|ofReduceBool|\bLean\.trustCompiler\b'
  hits_file=$(mktemp "${tmp_root:-${TMPDIR:-/tmp}}/rs-banned.XXXXXX") || {
    record_failure "Rust Lean 생성기 금지 토큰 검사 임시 파일 생성 실패"
    return 1
  }
  grep -rnP --include='*.rs' "$rs_banned" "$@" > "$hits_file"
  rc=$?
  if [ "$rc" -eq 1 ]; then
    rm -f "$hits_file"
    return 0
  elif [ "$rc" -ne 0 ]; then
    rm -f "$hits_file"
    record_failure "Rust Lean 생성기 금지 토큰 검사 명령 오류 (exit $rc)"
    return 1
  fi
  found=$(awk '
    function trim_comment(s) {
      sub(/\/\/.*$/, "", s)
      sub(/[[:space:]]+$/, "", s)
      return s
    }
    function check_hit(file, lno,    lines, n, line, i, cur, prev, hits_macro) {
      n = 0
      while ((getline line < file) > 0) {
        lines[++n] = line
      }
      close(file)
      if (lno < 1 || lno > n) return 0
      cur = lines[lno]
      if (cur ~ /^[[:space:]]*\/\//) return 0
      if (cur ~ /(format!|writeln!|write!|push_str|concat!)/) {
        printf "%s:%d:%s\n", file, lno, cur
        return 1
      }
      for (i = lno - 1; i >= 1 && i >= lno - 25; i--) {
        prev = lines[i]
        if (prev ~ /^[[:space:]]*\/\//) continue
        prev = trim_comment(prev)
        if (prev == "") continue
        if (prev ~ /;[[:space:]]*$/ || prev ~ /^[[:space:]]*\}[[:space:]]*$/ || prev ~ /^[[:space:]]*(pub[[:space:]]+)?fn[[:space:]]/) {
          break
        }
        if (prev ~ /(format!|writeln!|write!|push_str|concat!)[[:space:]]*\(/) {
          printf "%s:%d:%s\n", file, lno, cur
          return 1
        }
      }
      return 0
    }
    {
      # 세 번째 인자를 받는 match() 는 gawk 확장이라 mawk·BSD awk 에서 문법 오류가 난다.
      # "파일:줄:내용" 을 index/substr 로 나눠 POSIX awk 에서도 같은 결과가 나오게 한다.
      rec = $0
      c1 = index(rec, ":")
      if (c1 == 0) next
      fname = substr(rec, 1, c1 - 1)
      tail = substr(rec, c1 + 1)
      c2 = index(tail, ":")
      if (c2 == 0) next
      lstr = substr(tail, 1, c2 - 1)
      if (lstr !~ /^[0-9]+$/) next
      check_hit(fname, lstr + 0)
    }
  ' "$hits_file")
  rc=$?
  rm -f "$hits_file"
  if [ "$rc" -ne 0 ]; then
    record_failure "Rust Lean 생성기 금지 토큰 문맥 분석 오류 (exit $rc)"
    return 1
  fi
  if [ -n "$found" ]; then
    printf '%s\n' "$found"
    record_failure "Rust Lean 생성기가 금지 토큰을 낼 수 있음"
    return 1
  fi
  return 0
}

check_sentences_output() {
  local sent_in=$1 sent_out=$2
  if [ ! -f "$sent_in" ] || [ ! -f "$sent_out" ]; then
    record_failure "tests/sentences.txt 입출력 파일 없음"
    return 1
  fi
  if jq -s -e --slurpfile exp "$sent_in" '
    ($exp | length) > 0 and
    length == ($exp | length) and
    (if any(.[]; has("id")) then
      all(.[]; has("id")) and
      ([.[].id] | sort) == ([$exp[].id] | sort) and
      ([.[].id] | unique | length) == ($exp | length)
    else true end) and
    (if ($exp | map(.text) | unique | length) > 1 then
      (unique | length) > 1
    else true end) and
    all(.[];
      type == "object" and
      (.err == null) and
      (.out | type == "array" and length > 0) and
      all(.out[]; (.fail == null) and (.ir | type == "array" and length > 0 and all(.[]; type == "object")))
    )
  ' "$sent_out" >/dev/null 2>&1; then
    return 0
  fi
  jq -s --slurpfile exp "$sent_in" '{
    expected_count: ($exp | length),
    actual_count: length,
    invalid_rows: [.[] | select(type != "object" or .err != null or (.out | type != "array" or length == 0) or any(.out[]; .fail != null or (.ir | type != "array" or length == 0 or any(.[]; type != "object"))))] | .[0:10]
  }' "$sent_out" 2>/dev/null | head -30 || true
  record_failure "tests/sentences.txt 문장 문법 회귀 (행 수·중복·전수 파싱 또는 IR 객체 타입 실패)"
  return 1
}

check_incremental_equiv() {
  local full_dir=$1 inc_dir=$2 work_tmp=$3
  local had_err=0
  mkdir -p "$work_tmp"
  if [ ! -f "$full_dir/summary.json" ] || [ ! -f "$inc_dir/summary.json" ]; then
    record_failure "확장 견본 전체 vs 증분 summary.json 파일 부재"
    had_err=1
  elif ! jq -S . "$full_dir/summary.json" > "$work_tmp/sum_full.json" \
    || ! jq -S . "$inc_dir/summary.json" > "$work_tmp/sum_inc.json" \
    || ! diff -u "$work_tmp/sum_full.json" "$work_tmp/sum_inc.json"; then
    record_failure "확장 견본 전체 vs 증분 summary.json 동치"
    had_err=1
  fi
  if [ ! -f "$full_dir/faults.jsonl" ] || [ ! -f "$inc_dir/faults.jsonl" ]; then
    record_failure "확장 견본 전체 vs 증분 faults.jsonl 파일 부재"
    had_err=1
  elif ! LC_ALL=C sort "$full_dir/faults.jsonl" > "$work_tmp/faults_full.jsonl" \
    || ! LC_ALL=C sort "$inc_dir/faults.jsonl" > "$work_tmp/faults_inc.jsonl" \
    || ! diff -u "$work_tmp/faults_full.jsonl" "$work_tmp/faults_inc.jsonl"; then
    record_failure "확장 견본 전체 vs 증분 faults.jsonl 동치"
    had_err=1
  fi
  if [ ! -d "$full_dir/lean/KLawC" ] || [ ! -d "$inc_dir/lean/KLawC" ]; then
    record_failure "확장 견본 전체 vs 증분 lean/KLawC 디렉터리 부재"
    had_err=1
  elif ! diff -ru "$full_dir/lean/KLawC" "$inc_dir/lean/KLawC"; then
    record_failure "확장 견본 전체 vs 증분 lean/KLawC 동치"
    had_err=1
  fi
  if [ ! -d "$full_dir/sem" ] || [ ! -d "$inc_dir/sem" ]; then
    record_failure "확장 견본 전체 vs 증분 sem 디렉터리 부재"
    had_err=1
  elif ! diff -ru --exclude='_rec*' "$full_dir/sem" "$inc_dir/sem"; then
    record_failure "확장 견본 전체 vs 증분 sem 동치"
    had_err=1
  fi
  return "$had_err"
}

check_review_tags() {
  local rc
  if grep -rnP --include='*.lean' -e '(--|/-)\s*REVIEW(?!(:\s*#[1-9]\d*(?![0-9A-Za-z_])))' "$@"; then
    record_failure "번호 없는 REVIEW 태그"
    return 1
  else
    rc=$?
    if [ "$rc" -ne 1 ]; then
      record_failure "REVIEW 태그 검사 명령 오류 (exit $rc)"
      return 1
    fi
  fi
  return 0
}

check_axiom_audit_log() {
  local log_file=$1 line rc
  axiom_audit_line=""
  if [ ! -r "$log_file" ]; then
    record_failure "Lean 커널 공리 감사 로그 없음 ($log_file)"
    return 1
  fi
  line=$(grep "axiom audit ok" "$log_file" | tail -1)
  rc=${PIPESTATUS[0]}
  if [ "$rc" -ne 0 ] || [ -z "$line" ]; then
    record_failure "Lean 커널 공리 감사 줄 없음 ($log_file)"
    return 1
  fi
  axiom_audit_line=$line
  return 0
}

check_top_config() {
  # 최상위 설정 가드 (#786, #898). git 없이도 확인되는 정적 규칙과, checkout 에서만
  # 하는 git 동작 검사를 나눈다. git 검사를 건너뛰어도 이유를 메시지로 남긴다.
  local root=${1:-.} styleguide config dockerignore gitignore gitattributes line pat ignored_path kept_path bundle_path had_err=0 rc attr_out
  fail_top() {
    record_failure "$1"
    had_err=1
  }
  styleguide="$root/.gemini/styleguide.md"
  if [ ! -s "$styleguide" ]; then
    fail_top ".gemini/styleguide.md 가 없거나 비어 있음"
  else
    for token in 'scripts/check.sh' 'scripts/check_runner.sh' 'tests/test_check_runner.sh' '.dockerignore' '.gitignore' '.gitattributes' '.gemini/'; do
      if ! grep -qF -- "$token" "$styleguide"; then
        fail_top ".gemini/styleguide.md 에 사람 승인 범위 '$token' 누락"
      fi
    done
  fi
  config="$root/.gemini/config.yaml"
  if [ ! -s "$config" ]; then
    fail_top ".gemini/config.yaml 가 없거나 비어 있음"
  else
    if ! grep -Eq '^[[:space:]]*include_drafts:[[:space:]]*false([[:space:]]*(#.*)?)?$' "$config"; then
      fail_top ".gemini/config.yaml 에 include_drafts: false 가 없음"
    fi
    if grep -Eq '^[[:space:]]*include_drafts:[[:space:]]*true([[:space:]]*(#.*)?)?$' "$config"; then
      fail_top ".gemini/config.yaml 의 include_drafts 가 true 임"
    fi
    if grep -Eq '^[[:space:]]*disable:[[:space:]]*true([[:space:]]*(#.*)?)?$' "$config"; then
      fail_top ".gemini/config.yaml 의 code_review.disable 이 true 임"
    fi
    if grep -Eq '^[[:space:]]*-[[:space:]]*["'\'']?(\*\*/)?assets(/|\*|["'\'']|[[:space:]]|$)' "$config"; then
      fail_top ".gemini/config.yaml ignore_patterns 가 assets 를 제외함"
    fi
  fi
  dockerignore="$root/.dockerignore"
  if [ ! -s "$dockerignore" ]; then
    fail_top ".dockerignore 가 없거나 비어 있음"
  else
    for line in ops site; do
      if ! grep -Eq "^/?${line}/?[[:space:]]*$" "$dockerignore"; then
        fail_top ".dockerignore 에 '$line' 제외 줄이 없음"
      fi
      if grep -Eq "^!/?${line}(/|[[:space:]]|$)" "$dockerignore"; then
        fail_top ".dockerignore 에 '$line' 제외 해제(!) 줄이 있음"
      fi
    done
  fi
  gitignore="$root/.gitignore"
  if [ ! -s "$gitignore" ]; then
    fail_top ".gitignore 가 없거나 비어 있음"
  else
    for pat in '**/target/' '.env' '.env.*' '!.env.example' '.klaw-emit.lock'; do
      if ! grep -Fqx -- "$pat" "$gitignore"; then
        fail_top ".gitignore 에 '$pat' 규칙이 없음"
      fi
    done
  fi
  gitattributes="$root/.gitattributes"
  if [ ! -s "$gitattributes" ]; then
    fail_top ".gitattributes 가 없거나 비어 있음"
  else
    for pat in 'ops/ export-ignore' '* text=auto eol=lf'; do
      if ! grep -Fqx -- "$pat" "$gitattributes"; then
        fail_top ".gitattributes 에 '$pat' 규칙이 없음"
      fi
    done
  fi
  if [ -e "$root/.git" ] && command -v git >/dev/null 2>&1; then
    for ignored_path in \
      "target/" \
      "crates/klaw-build/target/" \
      ".env" \
      ".env.local" \
      "crates/klaw-build/.env.local" \
      "lean/.klaw-emit.lock"; do
      git -C "$root" check-ignore -q "$ignored_path" \
        || fail_top "최상위 .gitignore: $ignored_path 가 무시되지 않음"
    done
    for kept_path in ".env.example" "crates/klaw-build/.env.example"; do
      git -C "$root" check-ignore -q "$kept_path"
      rc=$?
      if [ "$rc" -eq 0 ]; then
        fail_top "최상위 .gitignore: $kept_path 가 무시됨"
      elif [ "$rc" -ne 1 ]; then
        fail_top "최상위 .gitignore: $kept_path 검사 명령 오류 (exit $rc)"
      fi
    done
    git -C "$root" check-attr export-ignore -- ops/ | grep -q 'export-ignore: set$' \
      || fail_top "최상위 .gitattributes: ops/ 에 export-ignore 가 없음"
    for bundle_path in \
      "scripts/check.sh" \
      "Cargo.toml" \
      "lean/KLawC.lean" \
      ".claude/skills/README.md" \
      "THIRD_PARTY_NOTICES.md"; do
      if ! attr_out=$(git -C "$root" check-attr export-ignore -- "$bundle_path"); then
        fail_top "최상위 .gitattributes: $bundle_path 검사 명령 오류"
      elif printf '%s\n' "$attr_out" | grep -q 'export-ignore: set$'; then
        fail_top "최상위 .gitattributes: $bundle_path 가 export-ignore 됨"
      fi
    done
    git -C "$root" check-attr eol -- scripts/check.sh | grep -q 'eol: lf$' \
      || fail_top "최상위 .gitattributes: scripts/check.sh 에 eol=lf 가 없음"
    git -C "$root" check-attr eol -- assets/logo.svg | grep -q 'eol: lf$' \
      || fail_top "최상위 .gitattributes: assets/logo.svg 에 eol=lf 가 없음"
    git -C "$root" check-attr binary -- assets/logo.png | grep -q 'binary: set$' \
      || fail_top "최상위 .gitattributes: *.png 에 binary 표시가 없음"
  else
    echo "최상위 설정 git 검증(.gitignore·.gitattributes 동작)을 건너뜀: .git 또는 git 없음 (소스 묶음·이미지 환경)"
  fi
  unset -f fail_top
  return "$had_err"
}

run_ops_checks() {
  local jobs=${1:-${check_jobs:-2}} base_dir=${2:-.}
  if [ -d "$base_dir/ops" ]; then
    cargo test --manifest-path "$base_dir/ops/server/klaw-queue-rs/Cargo.toml" -j "$jobs" || record_failure "Rust 큐(klaw-queue-rs) 단위 시험"
    cargo test --manifest-path "$base_dir/ops/server/klaw-ops-rs/Cargo.toml" -j "$jobs" || record_failure "Rust 서버 운영(klaw-ops-rs) 단위 시험"
    cargo test --manifest-path "$base_dir/ops/remote/Cargo.toml" -j "$jobs" || record_failure "Rust 원격 워커(klaw-remote) 단위 시험"
    bash "$base_dir/ops/server/tests/test_copilot_runner.sh" || record_failure "copilot-runner 셸 회귀 시험"
    bash "$base_dir/ops/server/tests/test_install_915.sh" || record_failure "install.sh 멱등성 셸 회귀 시험"
  elif [ -e "$base_dir/.git" ]; then
    record_failure "ops/ 가 저장소 체크아웃에 없음 (운영 도구 시험 불가)"
    return 1
  else
    echo "ops/ 없음: 소스 묶음·이미지 환경으로 보고 운영 도구 시험 4건을 건너뜀"
  fi
}

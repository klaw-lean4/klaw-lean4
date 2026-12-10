pending_names=()
pending_pids=()
pending_logs=()
pending_statuses=()
check_counter=0
pending_count=0

record_pipeline_errors() {
  local label=$1 status
  shift
  for status in "$@"; do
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
      else
        record_failure "${pending_names[$i]} (exit $rc)"
      fi
    done
  fi
  pending_names=()
  pending_pids=()
  pending_logs=()
  pending_statuses=()
  pending_count=0
}

queue_check() {
  local name=$1 log status base_dir jobs
  shift
  base_dir=${tmp_root:-${TMPDIR:-/tmp}}
  jobs=${check_jobs:-2}
  log="$base_dir/check-$$-$check_counter.log"
  status="$base_dir/check-$$-$check_counter.status"
  check_counter=$((check_counter + 1))
  (
    local started=$SECONDS rc
    if "$@" > "$log" 2>&1; then rc=0; else rc=$?; fi
    printf '%s %s\n' "$rc" "$((SECONDS - started))" > "$status"
    exit "$rc"
  ) &
  pending_names+=("$name")
  pending_pids+=("$!")
  pending_logs+=("$log")
  pending_statuses+=("$status")
  pending_count=$((pending_count + 1))
  if [ "$pending_count" -ge "$jobs" ]; then wait_checks; fi
}

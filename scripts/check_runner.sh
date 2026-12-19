pending_names=()
pending_pids=()
pending_logs=()
pending_statuses=()
check_counter=0
pending_count=0

record_pipeline_errors() {
  local label=$1 status
  shift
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

# 대기 중인 백그라운드 검사를 모두 끝내고 임시 파일을 지운다 (#917).
# 호출자의 신호·EXIT 정리에서 부를 수 있게 남겨 둔다.
abort_pending_checks() {
  local i pid
  for i in "${!pending_pids[@]}"; do
    pid=${pending_pids[$i]}
    kill -TERM -- "-$pid" 2>/dev/null || kill -TERM "$pid" 2>/dev/null || :
  done
  for i in "${!pending_pids[@]}"; do
    wait "${pending_pids[$i]}" 2>/dev/null || :
    rm -f "${pending_logs[$i]}" "${pending_statuses[$i]}"
  done
  pending_names=()
  pending_pids=()
  pending_logs=()
  pending_statuses=()
  pending_count=0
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
  (
    local started=$SECONDS rc
    if [ -n "$timeout_s" ]; then
      timeout --kill-after=5 "$timeout_s" "$@" > "$log" 2>&1
      rc=$?
    elif "$@" > "$log" 2>&1; then
      rc=0
    else
      rc=$?
    fi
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
    for pat in '**/target/' '.env.*' '!.env.example'; do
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
      "rust/target/" \
      "ops/remote/target/" \
      "ops/server/klaw-ops-rs/target/" \
      "ops/server/klaw-queue-rs/target/" \
      "ops/server/klaw-queue-rs/Cargo.lock" \
      ".env" \
      ".env.local" \
      "rust/.env.local"; do
      git -C "$root" check-ignore -q "$ignored_path" \
        || fail_top "최상위 .gitignore: $ignored_path 가 무시되지 않음"
    done
    for kept_path in ".env.example" "rust/.env.example"; do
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
      "rust/Cargo.toml" \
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
    git -C "$root" check-attr binary -- site/assets/img/og.png | grep -q 'binary: set$' \
      || fail_top "최상위 .gitattributes: site/assets/img/og.png 에 binary 표시가 없음"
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

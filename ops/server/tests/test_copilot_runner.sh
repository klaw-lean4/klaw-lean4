#!/usr/bin/env bash
# copilot-runner 셸 시험 (#698): build 입력 검증, 등록 원자성·사전 검사, pause 가 유휴 컨테이너에 닿음,
# 완료 신호 파일 없이 러너 종료 코드가 컨테이너 종료 코드가 됨. 실제 컨테이너·네트워크는 쓰지 않는다:
# docker·curl 을 가짜로 PATH 앞에 두고, 컨테이너 안의 entrypoint.sh 는 임시 홈에서 직접 돌린다.
set -u
HERE="$(cd "$(dirname "$0")" && pwd)"
SRC="$HERE/../copilot-runner"
T="$(mktemp -d)"
trap 'rm -rf "$T"' EXIT
fail=0
bad() { echo "FAIL $*"; fail=1; }

mkdir -p "$T/bin"

cat > "$T/bin/docker" <<'SH'
#!/usr/bin/env bash
set -u
D="${FAKE_DIR:?}"; L="$D/log"
printf 'docker %s\n' "$*" >> "$L"
sub="${1:-}"; shift || true
case "$sub" in
  build) printf '%s\n' "$*" > "$D/build.args"; [ -e "$D/build_fail" ] && exit 1; exit 0 ;;
  image) [ -e "$D/image_missing" ] && { echo "Error response from daemon: No such image" >&2; exit 1; }; exit 0 ;;
  inspect) exit 0 ;;
  top) [ -e "$D/busy" ] && printf 'runner 100 1 0 00:00 ? 00:00:00 /home/runner/bin/Runner.Worker spawnclient\n'; exit 0 ;;
  rm) exit 0 ;;
  stop)
    printf 'x\n' >> "$D/stops"
    [ -s "$D/run.pid" ] && kill -TERM "$(cat "$D/run.pid")" 2>/dev/null
    for _ in $(seq 100); do
      [ -s "$D/run.pid" ] || break
      kill -0 "$(cat "$D/run.pid")" 2>/dev/null || break
      sleep 0.1
    done
    exit 0 ;;
  run)
    cmd=""; for a in "$@"; do cmd="$a"; done
    if [ "$cmd" = "register" ]; then
      printf '%s\n' "$*" > "$D/register.args"
      cat > "$D/register.stdin"
      [ -e "$D/register_fail" ] && exit 1
      v="${FAKE_CREDS:?}/v-test"
      install -d -m 700 "$v"
      printf '{"agentName":"t"}\n' > "$v/.runner"; printf 'cred\n' > "$v/.credentials"; printf 'rsa\n' > "$v/.credentials_rsaparams"
      printf 'name labels group\n' > "$v/registered"
      ln -sfn "$(basename "$v")" "${FAKE_CREDS}/current"
      exit 0
    fi
    printf '%s\n' "$*" > "$D/run.args"
    printf 'x\n' >> "$D/starts"
    sleep "${FAKE_RUN_SLEEP:-60}" & sp=$!
    printf '%s\n' "$sp" > "$D/run.pid"
    wait "$sp"
    : > "$D/run.pid"
    [ -e "$D/run_fail" ] && exit "$(cat "$D/run_fail")"
    exit 0 ;;
esac
exit 0
SH

cat > "$T/bin/curl" <<'SH'
#!/usr/bin/env bash
set -u
D="${FAKE_DIR:?}"
printf 'curl %s\n' "$*" >> "$D/log"
if [ -e "$D/curl_fail" ]; then echo "curl: (7) Failed to connect" >&2; exit 7; fi
cat "$D/curl_body" 2>/dev/null || true
exit 0
SH
chmod +x "$T/bin/docker" "$T/bin/curl"

export PATH="$T/bin:$PATH"

mkroot() {  # $1 저장소 루트에 runner.sh 만 놓는다
  mkdir -p "$1/ops/server/copilot-runner"
  cp "$SRC/runner.sh" "$1/ops/server/copilot-runner/runner.sh"
}
write_tc() { mkdir -p "$(dirname "$1")"; printf 'leanprover/lean4:%s\n' "$2" > "$1"; }

newcase() {  # $1 이름. CASE·FAKE_DIR·HOME_DIR·CONF 를 새로 만든다
  CASE="$T/case-$1"
  rm -rf "$CASE"
  mkdir -p "$CASE/fake" "$CASE/home/.config/klaw"
  FAKE_DIR="$CASE/fake"
  HOME_DIR="$CASE/home"
  CONF="$HOME_DIR/.config/klaw/copilot-runner.env"
  : > "$CONF"
  : > "$FAKE_DIR/log"
}
conf() { printf '%s\n' "$@" >> "$CONF"; }
rr() {  # rr <실행 파일> [인자...] — HOME·FAKE_* 를 시험용으로 두고 돌린다
  HOME="$HOME_DIR" FAKE_DIR="$FAKE_DIR" FAKE_CREDS="${FAKE_CREDS:-}" \
    "$@" > "$CASE/out" 2> "$CASE/err"
  RC=$?
}
want_rc() { [ "$RC" -eq "$1" ] || bad "$2: 종료 코드 $RC (기대 $1) — $(tr '\n' ' ' < "$CASE/err")"; }
want_err() { grep -q -- "$1" "$CASE/err" || bad "$2: 표준 오류에 '$1' 없음 — $(tr '\n' ' ' < "$CASE/err")"; }
want_out() { grep -q -- "$1" "$CASE/out" || bad "$2: 표준 출력에 '$1' 없음 — $(tr '\n' ' ' < "$CASE/out")"; }
n_calls() { grep -c "^docker $1" "$FAKE_DIR/log" 2>/dev/null || true; }

seed_creds() {  # $1 CREDS 경로, $2 버전 이름
  install -d -m 700 "$1/v$2"
  printf '{"agentName":"%s"}\n' "$2" > "$1/v$2/.runner"; printf 'cred\n' > "$1/v$2/.credentials"; printf 'rsa\n' > "$1/v$2/.credentials_rsaparams"
  printf '%s\n' "$2" > "$1/v$2/registered"
  ln -sfn "v$2" "$1/current"
}

R="$T/repo"
mkroot "$R"

# ---- build: 버전 조회 실패는 진단과 함께 멈춘다
newcase b1
write_tc "$R/lean/lean-toolchain" v4.35.0
write_tc "$R/pilot/lean-toolchain" v4.36.0
: > "$FAKE_DIR/curl_fail"
rr "$R/ops/server/copilot-runner/runner.sh" build
want_rc 1 "build 버전 조회 실패"
want_err "조회 실패" "build 버전 조회 실패"
[ "$(n_calls build)" = "0" ] || bad "build 버전 조회 실패인데 docker build 를 불렀음"

# ---- build: tag_name 이 없는 응답(rate limit)은 null 이 아니라 실패로 드러난다
newcase b2
printf '%s\n' '{"message":"API rate limit exceeded for 1.2.3.4"}' > "$FAKE_DIR/curl_body"
rr "$R/ops/server/copilot-runner/runner.sh" build
want_rc 1 "build tag_name 없음"
want_err "tag_name 없음" "build tag_name 없음"
[ "$(n_calls build)" = "0" ] || bad "tag_name 이 없는데 docker build 를 불렀음"

# ---- build: 툴체인 파일 한쪽이 없으면 그 파일 이름과 함께 멈춘다
newcase b3
printf '%s\n' '{"tag_name":"v2.339.1"}' > "$FAKE_DIR/curl_body"
rm -f "$R/pilot/lean-toolchain"
rr "$R/ops/server/copilot-runner/runner.sh" build
want_rc 1 "build 툴체인 한쪽 없음"
want_err "pilot/lean-toolchain" "build 툴체인 한쪽 없음"
[ "$(n_calls build)" = "0" ] || bad "툴체인이 빠졌는데 docker build 를 불렀음"

# ---- build: 두 툴체인과 확인한 버전이 그대로 build 인자로 간다
newcase b4
write_tc "$R/pilot/lean-toolchain" v4.35.0
write_tc "$R/lean/lean-toolchain" v4.36.0
printf '%s\n' '{"tag_name":"v2.339.1"}' > "$FAKE_DIR/curl_body"
rr "$R/ops/server/copilot-runner/runner.sh" build
want_rc 0 "build 정상"
want_err "RUNNER_VERSION=2.339.1 LEAN_TOOLCHAINS=v4.35.0 v4.36.0" "build 정상 인자"
grep -q "RUNNER_VERSION=2.339.1" "$FAKE_DIR/build.args" || bad "버전이 build 인자에 없음: $(cat "$FAKE_DIR/build.args")"
grep -q "LEAN_TOOLCHAINS=v4.35.0 v4.36.0" "$FAKE_DIR/build.args" || bad "툴체인이 build 인자에 없음: $(cat "$FAKE_DIR/build.args")"

# ---- build: RUNNER_VERSION 을 주면 네트워크 없이 빌드한다
newcase b5
: > "$FAKE_DIR/curl_fail"
RUNNER_VERSION=v2.300.0 rr "$R/ops/server/copilot-runner/runner.sh" build
want_rc 0 "build RUNNER_VERSION 지정"
grep -q "RUNNER_VERSION=2.300.0" "$FAKE_DIR/build.args" || bad "지정한 버전이 build 인자에 없음"

# ---- build: 여분 인자는 조용히 무시하지 않는다
newcase b6
rr "$R/ops/server/copilot-runner/runner.sh" build --fast
want_rc 2 "build 여분 인자"

# ---- register: 토큰은 표준 입력으로만 가고, RUNNER_GROUP 이 컨테이너로 전달된다
newcase g1
FAKE_CREDS="$CASE/creds"
conf "CREDS=$CASE/creds" "IMAGE=img:test" "RUNNER_NAME=test-runner" "RUNNER_LABELS=klaw-copilot" "RUNNER_GROUP=klaw-team"
rr "$R/ops/server/copilot-runner/runner.sh" register "TOKEN-abc123"
want_rc 0 "register 정상"
want_out "등록함: test-runner" "register 정상"
grep -q "TOKEN-abc123" "$FAKE_DIR/log" && bad "등록 토큰이 docker 인자(프로세스 목록·inspect)에 남음"
[ "$(cat "$FAKE_DIR/register.stdin" 2>/dev/null)" = "TOKEN-abc123" ] || bad "등록 토큰이 표준 입력으로 가지 않음"
grep -q -- "-e RUNNER_GROUP=klaw-team" "$FAKE_DIR/register.args" || bad "RUNNER_GROUP 이 컨테이너로 가지 않음"
grep -q -- "-v $CASE/creds:/creds " "$FAKE_DIR/register.args" || bad "CREDS 가 읽기·쓰기로 붙지 않음: $(cat "$FAKE_DIR/register.args")"

# ---- register: 실패하면 이전 등록 정보를 그대로 두고 안내한다
newcase g2
FAKE_CREDS="$CASE/creds"
seed_creds "$CASE/creds" old
conf "CREDS=$CASE/creds" "IMAGE=img:test"
: > "$FAKE_DIR/register_fail"
rr "$R/ops/server/copilot-runner/runner.sh" register "TOKEN-x"
want_rc 2 "register 실패"
want_err "이전 등록 정보는 그대로" "register 실패"
[ "$(readlink "$CASE/creds/current")" = "vold" ] || bad "등록 실패인데 current 가 바뀜: $(readlink "$CASE/creds/current")"

# ---- loop: 등록 정보 세 파일 중 하나만 없어도 재등록 안내와 함께 멈춘다
newcase l1
seed_creds "$CASE/creds" ok
rm -f "$CASE/creds/vok/.credentials_rsaparams"
conf "CREDS=$CASE/creds" "IMAGE=img:test"
rr "$R/ops/server/copilot-runner/runner.sh" loop
want_rc 1 "loop 부분 등록"
want_err "다시 등록" "loop 부분 등록"
[ "$(n_calls run)" = "0" ] || bad "부분 등록인데 컨테이너를 띄움"

# ---- loop: 등록이 중간에 끊겨 표시가 없는 상태도 통과시키지 않는다
newcase l2
seed_creds "$CASE/creds" ok
rm -f "$CASE/creds/vok/registered"
conf "CREDS=$CASE/creds" "IMAGE=img:test"
rr "$R/ops/server/copilot-runner/runner.sh" loop
want_rc 1 "loop 등록 표시 없음"
want_err "다시 등록" "loop 등록 표시 없음"
[ "$(n_calls run)" = "0" ] || bad "등록 표시가 없는데 컨테이너를 띄움"

# ---- loop: 이미지가 없으면 30초 재시도로 숨기지 않고 멈춘다
newcase l3
seed_creds "$CASE/creds" ok
conf "CREDS=$CASE/creds" "IMAGE=img:test"
: > "$FAKE_DIR/image_missing"
rr "$R/ops/server/copilot-runner/runner.sh" loop
want_rc 1 "loop 이미지 없음"
want_err "이미지가 없습니다" "loop 이미지 없음"
[ "$(n_calls run)" = "0" ] || bad "이미지가 없는데 컨테이너를 띄움"

# ---- loop: 떠 있는 유휴 컨테이너에도 pause 가 닿는다
newcase l4
seed_creds "$CASE/creds" ok
PAUSE_FILE="$CASE/queue.lock.pause"
conf "CREDS=$CASE/creds" "IMAGE=img:test" "QUEUE_LOCK=$CASE/queue.lock" \
     "COPILOT_POLL_SEC=0.2" "COPILOT_PAUSE_SEC=0.2" "COPILOT_RETRY_SEC=0.2" "COPILOT_FAIL_MAX=3"
HOME="$HOME_DIR" FAKE_DIR="$FAKE_DIR" FAKE_CREDS="" FAKE_RUN_SLEEP=600 \
  "$R/ops/server/copilot-runner/runner.sh" loop > "$CASE/out" 2> "$CASE/err" &
LOOP=$!
for _ in $(seq 200); do [ -s "$FAKE_DIR/starts" ] && break; sleep 0.1; done
[ -s "$FAKE_DIR/starts" ] || bad "pause 시험: 컨테이너가 뜨지 않음"
before="$(n_calls run)"
: > "$PAUSE_FILE"
for _ in $(seq 200); do [ -s "$FAKE_DIR/stops" ] && break; sleep 0.1; done
[ -s "$FAKE_DIR/stops" ] || bad "일시정지 표시가 떠도 유휴 컨테이너를 멈추지 않음"
sleep 1
[ "$(n_calls run)" = "$before" ] || bad "일시정지 동안 새 컨테이너를 띄움"
rm -f "$PAUSE_FILE"
for _ in $(seq 200); do [ "$(n_calls run)" -gt "$before" ] && break; sleep 0.1; done
[ "$(n_calls run)" -gt "$before" ] || bad "일시정지가 풀려도 새 컨테이너를 띄우지 않음"
kill -TERM "$LOOP" 2>/dev/null
wait "$LOOP" 2>/dev/null
grep -q "일시정지 표시를 봤습니다" "$CASE/err" || bad "일시정지 처리 기록이 없음"

# ---- loop: QUEUE_LOCK 이 copilot-runner.env 에 없어도 queue.env 의 값을 klaw-queue 와 같은 규칙으로 읽는다 (#903)
newcase l4q
seed_creds "$CASE/creds" ok
mkdir -p "$CASE/shared" "$HOME_DIR/.local/bin"
printf '#!/bin/sh\nexit 0\n' > "$CASE/shared/klaw-queue"
chmod 755 "$CASE/shared/klaw-queue"
ln -sf "$CASE/shared/klaw-queue" "$HOME_DIR/.local/bin/klaw-queue"
rm -f "$HOME_DIR/.config/klaw/queue.env"
printf '# 공용 queue 설정(PATH 에 ~/.local/bin 이 없어도 심링크로 찾고 리터럴 $ 보존)\nQUEUE_LOCK=$HOME/queue$.lock # 줄 끝 주석\r\n' > "$CASE/shared/queue.env"
PAUSE_FILE="$HOME_DIR/queue$.lock.pause"
conf "CREDS=$CASE/creds" "IMAGE=img:test" "QUEUE_LOCK=   " \
     "COPILOT_POLL_SEC=0.2" "COPILOT_PAUSE_SEC=0.2" "COPILOT_RETRY_SEC=0.2" "COPILOT_FAIL_MAX=3"
HOME="$HOME_DIR" KLAW_QUEUE_ENV="   " FAKE_DIR="$FAKE_DIR" FAKE_CREDS="" FAKE_RUN_SLEEP=600 \
  "$R/ops/server/copilot-runner/runner.sh" loop > "$CASE/out" 2> "$CASE/err" &
LOOP=$!
for _ in $(seq 200); do [ -s "$FAKE_DIR/starts" ] && break; sleep 0.1; done
[ -s "$FAKE_DIR/starts" ] || bad "queue.env pause 시험: 컨테이너가 뜨지 않음"
: > "$PAUSE_FILE"
for _ in $(seq 200); do [ -s "$FAKE_DIR/stops" ] && break; sleep 0.1; done
[ -s "$FAKE_DIR/stops" ] || bad "공용 queue.env 의 QUEUE_LOCK 을 읽지 않아 일시정지 표시에 멈추지 않음"
grep -Fq 'queue$.lock.pause' "$CASE/err" || bad "queue.env 리터럴 $ 보존 및 pause 처리 기록이 없음"
kill -TERM "$LOOP" 2>/dev/null
wait "$LOOP" 2>/dev/null
rm -f "$HOME_DIR/.local/bin/klaw-queue"

# ---- loop: 이미 작업을 실행 중인 컨테이너(Runner.Worker)는 pause 가 생겨도 중간에 끊지 않고 끝난 뒤 멈춘다
newcase l4b
seed_creds "$CASE/creds" ok
PAUSE_FILE="$CASE/queue.lock.pause"
: > "$FAKE_DIR/busy"
conf "CREDS=$CASE/creds" "IMAGE=img:test" "QUEUE_LOCK=$CASE/queue.lock" \
     "COPILOT_POLL_SEC=0.1" "COPILOT_PAUSE_SEC=0.2" "COPILOT_RETRY_SEC=0.1" "COPILOT_MIN_SEC=0" "COPILOT_FAIL_MAX=3"
HOME="$HOME_DIR" FAKE_DIR="$FAKE_DIR" FAKE_CREDS="" FAKE_RUN_SLEEP=1.2 \
  "$R/ops/server/copilot-runner/runner.sh" loop > "$CASE/out" 2> "$CASE/err" &
LOOP=$!
for _ in $(seq 100); do [ -s "$FAKE_DIR/starts" ] && break; sleep 0.05; done
[ -s "$FAKE_DIR/starts" ] || bad "진행 중 작업 pause 시험: 컨테이너가 뜨지 않음"
sleep 0.25
: > "$PAUSE_FILE"
sleep 1.4
[ ! -s "$FAKE_DIR/stops" ] || bad "실행 중인 작업(Runner.Worker)이 있는데 pause 가 docker stop 으로 끊음"
[ "$(n_calls run)" = "1" ] || bad "일시정지 중인데 작업 종료 뒤 새 컨테이너를 띄움: $(n_calls run)"
rm -f "$PAUSE_FILE" "$FAKE_DIR/busy"
for _ in $(seq 100); do [ "$(n_calls run)" -ge 2 ] && break; sleep 0.05; done
[ "$(n_calls run)" -ge 2 ] || bad "진행 중 작업 종료 및 일시정지 해제 뒤 다음 컨테이너를 띄우지 않음"
kill -TERM "$LOOP" 2>/dev/null
wait "$LOOP" 2>/dev/null

# ---- loop: 같은 실패가 이어지면 무한 재시도 대신 비정상 종료로 드러난다
newcase l5
seed_creds "$CASE/creds" ok
conf "CREDS=$CASE/creds" "IMAGE=img:test" "COPILOT_RETRY_SEC=0.1" "COPILOT_POLL_SEC=0.1" "COPILOT_FAIL_MAX=3"
echo 1 > "$FAKE_DIR/run_fail"
FAKE_RUN_SLEEP=0.1 rr "$R/ops/server/copilot-runner/runner.sh" loop
want_rc 3 "loop 반복 실패"
want_err "loop 를 멈춥니다" "loop 반복 실패"
[ "$(n_calls run)" = "3" ] || bad "실패 재시도 횟수가 FAIL_MAX 와 다름: $(n_calls run)"

# ---- loop: 곧바로 0 으로 끝나는 컨테이너도 실패로 세어 조용한 재시작 폭주를 막는다
newcase l6
seed_creds "$CASE/creds" ok
conf "CREDS=$CASE/creds" "IMAGE=img:test" "COPILOT_RETRY_SEC=0.1" "COPILOT_POLL_SEC=0.1" "COPILOT_FAIL_MAX=3" "COPILOT_MIN_SEC=5"
FAKE_RUN_SLEEP=0.05 rr "$R/ops/server/copilot-runner/runner.sh" loop
want_rc 3 "loop 빠른 정상 종료"
want_err "초 만에 끝났습니다" "loop 빠른 정상 종료"
[ "$(n_calls run)" = "3" ] || bad "빠른 종료를 실패로 세지 않음: $(n_calls run)"

# ---- loop: 충분히 오래 돈 정상 종료는 실패가 아니므로 다음 컨테이너를 띄운다
newcase l7
seed_creds "$CASE/creds" ok
conf "CREDS=$CASE/creds" "IMAGE=img:test" "COPILOT_RETRY_SEC=0.1" "COPILOT_POLL_SEC=0.1" "COPILOT_FAIL_MAX=2" "COPILOT_MIN_SEC=0"
HOME="$HOME_DIR" FAKE_DIR="$FAKE_DIR" FAKE_CREDS="" FAKE_RUN_SLEEP=0.05 \
  "$R/ops/server/copilot-runner/runner.sh" loop > "$CASE/out" 2> "$CASE/err" &
LOOP=$!
for _ in $(seq 100); do [ "$(n_calls run)" -ge 3 ] && break; sleep 0.1; done
[ "$(n_calls run)" -ge 3 ] || bad "정상 종료 뒤 다음 컨테이너를 띄우지 않음"
kill -TERM "$LOOP" 2>/dev/null
wait "$LOOP" 2>/dev/null
grep -q "loop 를 멈춥니다" "$CASE/err" && bad "정상 종료인데 loop 를 멈춤"

# ---- entrypoint: 완료 신호 파일을 미리 만들어도 러너는 스스로 끝날 때까지 돌고, 그 종료 코드로 끝난다
e="$T/ep1"
mkdir -p "$e/home" "$e/creds/v1"
printf '{"agentName":"v1"}\n' > "$e/creds/v1/.runner"; printf 'cred\n' > "$e/creds/v1/.credentials"; printf 'rsa\n' > "$e/creds/v1/.credentials_rsaparams"
printf 'v1\n' > "$e/creds/v1/registered"
ln -sfn v1 "$e/creds/current"
cat > "$e/home/run.sh" <<'SH'
#!/usr/bin/env bash
printf '%s\n' "$*" > "$OUT/run.args"
printf '%s\n' "${RUNNER_MANUALLY_TRAP_SIG:-}" > "$OUT/trap_sig"
sleep 3 & wait $!
exit 7
SH
chmod +x "$e/home/run.sh"
: > /tmp/job-done
started=$SECONDS
OUT="$e" RUNNER_HOME="$e/home" CREDS_DIR="$e/creds" "$SRC/entrypoint.sh" > "$e/out" 2> "$e/err"
RC=$?
rm -f /tmp/job-done
[ "$RC" -eq 7 ] || bad "entrypoint 가 러너 종료 코드를 전달하지 않음: $RC"
[ $((SECONDS - started)) -ge 2 ] || bad "완료 신호 파일 때문에 러너가 일찍 끊김"
[ "$(cat "$e/run.args" 2>/dev/null)" = "--once" ] || bad "run.sh 인자가 --once 가 아님: $(cat "$e/run.args" 2>/dev/null)"
[ "$(cat "$e/trap_sig" 2>/dev/null)" = "1" ] || bad "RUNNER_MANUALLY_TRAP_SIG 가 러너로 가지 않음"

# ---- entrypoint: 정지 신호가 러너에 그대로 닿는다(exec)
e="$T/ep2"
mkdir -p "$e/home" "$e/creds/v1"
printf '{"agentName":"v1"}\n' > "$e/creds/v1/.runner"; printf 'cred\n' > "$e/creds/v1/.credentials"; printf 'rsa\n' > "$e/creds/v1/.credentials_rsaparams"
printf 'v1\n' > "$e/creds/v1/registered"
ln -sfn v1 "$e/creds/current"
cat > "$e/home/run.sh" <<'SH'
#!/usr/bin/env bash
printf 'start\n' > "$OUT/started"
trap 'printf "term\n" > "$OUT/term"; exit 0' TERM
sleep 30 & wait $!
exit 1
SH
chmod +x "$e/home/run.sh"
OUT="$e" RUNNER_HOME="$e/home" CREDS_DIR="$e/creds" "$SRC/entrypoint.sh" > "$e/out" 2> "$e/err" &
EP=$!
for _ in $(seq 100); do [ -s "$e/started" ] && break; sleep 0.1; done
kill -TERM "$EP" 2>/dev/null
wait "$EP" 2>/dev/null
RC=$?
[ -s "$e/term" ] || bad "정지 신호가 러너(run.sh)에 닿지 않음"
[ "$RC" -eq 0 ] || bad "정지 신호 뒤 종료 코드: $RC"

# ---- entrypoint: 등록 정보가 불완전하면 러너를 띄우지 않고 안내와 함께 끝난다
e="$T/ep3"
mkdir -p "$e/home" "$e/creds/v1"
printf '{"agentName":"v1"}\n' > "$e/creds/v1/.runner"; printf 'v1\n' > "$e/creds/v1/registered"
ln -sfn v1 "$e/creds/current"
printf '#!/bin/sh\nexit 0\n' > "$e/home/run.sh"; chmod +x "$e/home/run.sh"
OUT="$e" RUNNER_HOME="$e/home" CREDS_DIR="$e/creds" "$SRC/entrypoint.sh" > "$e/out" 2> "$e/err"
RC=$?
[ "$RC" -eq 1 ] || bad "불완전한 등록 정보인데 종료 코드: $RC"
grep -q "다시 등록" "$e/err" || bad "불완전한 등록 정보 안내가 없음: $(tr '\n' ' ' < "$e/err")"

# ---- entrypoint register: 토큰은 표준 입력으로만 받고, 세 파일과 표시를 한 판으로 모은다
e="$T/ep4"
mkdir -p "$e/home" "$e/creds"
cat > "$e/home/config.sh" <<'SH'
#!/usr/bin/env bash
printf '%s\n' "$*" > "$OUT/config.args"
printf '{"agentName":"n1"}\n' > .runner; printf 'cred\n' > .credentials; printf 'rsa\n' > .credentials_rsaparams
exit "${CONFIG_RC:-0}"
SH
chmod +x "$e/home/config.sh"
printf 'TOK-stdin' | OUT="$e" RUNNER_HOME="$e/home" CREDS_DIR="$e/creds" \
  RUNNER_URL="https://example.test/org" RUNNER_NAME="n1" RUNNER_LABELS="klaw-copilot" RUNNER_GROUP="klaw-team" \
  "$SRC/entrypoint.sh" register > "$e/out" 2> "$e/err"
RC=$?
[ "$RC" -eq 0 ] || bad "register 종료 코드: $RC — $(tr '\n' ' ' < "$e/err")"
[ -L "$e/creds/current" ] || bad "register 뒤 current 심볼릭 링크가 없음"
for f in .runner .credentials .credentials_rsaparams registered; do
  [ -s "$e/creds/current/$f" ] || bad "register 뒤 current/$f 가 없음"
done
grep -q "n1 klaw-copilot klaw-team" "$e/creds/current/registered" || bad "등록 표시 내용: $(cat "$e/creds/current/registered")"
grep -q -- "--runnergroup klaw-team" "$e/config.args" || bad "RUNNER_GROUP 이 config.sh 로 가지 않음"

# ---- entrypoint register: 중간에 끊기면 옛 등록 정보가 그대로 남는다(섞인 쌍을 만들지 않는다)
e="$T/ep5"
mkdir -p "$e/home" "$e/creds/vold"
printf '{"agentName":"vold"}\n' > "$e/creds/vold/.runner"; printf 'old-cred\n' > "$e/creds/vold/.credentials"
printf 'old-rsa\n' > "$e/creds/vold/.credentials_rsaparams"; printf 'old\n' > "$e/creds/vold/registered"
ln -sfn vold "$e/creds/current"
cat > "$e/home/config.sh" <<'SH'
#!/usr/bin/env bash
printf 'new-runner\n' > .runner
exit 1
SH
chmod +x "$e/home/config.sh"
printf 'TOK' | OUT="$e" RUNNER_HOME="$e/home" CREDS_DIR="$e/creds" \
  RUNNER_URL="https://example.test/org" RUNNER_NAME="n2" RUNNER_LABELS="klaw-copilot" \
  "$SRC/entrypoint.sh" register > "$e/out" 2> "$e/err"
RC=$?
[ "$RC" -ne 0 ] || bad "등록이 중단됐는데 종료 코드 0"
[ "$(readlink "$e/creds/current")" = "vold" ] || bad "등록 중단 뒤 current 가 바뀜: $(readlink "$e/creds/current")"
[ "$(cat "$e/creds/current/.credentials")" = "old-cred" ] || bad "등록 중단 뒤 자격증명이 섞임"

# ---- entrypoint register: 다시 등록하면 최근 두 판만 남고 current 는 계속 쓸 수 있다
e="$T/ep8"
mkdir -p "$e/home" "$e/creds"
for v in va vb vc; do
  install -d -m 700 "$e/creds/$v"
  printf '{"agentName":"%s"}\n' "$v" > "$e/creds/$v/.runner"
  printf 'cred-%s\n' "$v" > "$e/creds/$v/.credentials"
  printf 'rsa-%s\n' "$v" > "$e/creds/$v/.credentials_rsaparams"
  printf '%s\n' "$v" > "$e/creds/$v/registered"
  sleep 0.01
done
ln -sfn vc "$e/creds/current"
cat > "$e/home/config.sh" <<'SH'
#!/usr/bin/env bash
printf '{"agentName":"new"}\n' > .runner
printf 'cred-new\n' > .credentials
printf 'rsa-new\n' > .credentials_rsaparams
exit 0
SH
chmod +x "$e/home/config.sh"
printf 'TOK' | OUT="$e" RUNNER_HOME="$e/home" CREDS_DIR="$e/creds" \
  RUNNER_URL="https://example.test/org" RUNNER_NAME="n3" RUNNER_LABELS="klaw-copilot" \
  "$SRC/entrypoint.sh" register > "$e/out" 2> "$e/err"
RC=$?
[ "$RC" -eq 0 ] || bad "두 번째 register 종료 코드: $RC — $(tr '\n' ' ' < "$e/err")"
[ -L "$e/creds/current" ] || bad "두 번째 register 뒤 current 가 사라짐"
[ "$(cat "$e/creds/current/.credentials")" = "cred-new" ] || bad "두 번째 register 뒤 current 가 새 판이 아님"
[ -d "$e/creds/vc" ] || bad "최근 판을 지움"
[ ! -d "$e/creds/va" ] || bad "오래된 판을 남김"

# ---- entrypoint register: 등록 토큰이 없으면 표준 입력 안내와 함께 끝난다
e="$T/ep6"
mkdir -p "$e/home" "$e/creds"
printf '' | OUT="$e" RUNNER_HOME="$e/home" CREDS_DIR="$e/creds" RUNNER_URL=x RUNNER_NAME=x RUNNER_LABELS=x \
  "$SRC/entrypoint.sh" register > "$e/out" 2> "$e/err"
RC=$?
[ "$RC" -eq 2 ] || bad "토큰 없이 register 종료 코드: $RC"
grep -q "표준 입력" "$e/err" || bad "토큰 없음 안내가 없음"

# ---- entrypoint: 모르는 인자는 쓰는 법과 함께 거절한다
e="$T/ep7"
mkdir -p "$e/home" "$e/creds"
RUNNER_HOME="$e/home" CREDS_DIR="$e/creds" OUT="$e" "$SRC/entrypoint.sh" bogus > "$e/out" 2> "$e/err"
RC=$?
[ "$RC" -eq 2 ] || bad "모르는 인자 종료 코드: $RC"

# ---- entrypoint register: 중단이 남긴 임시 링크(.current.new.1)가 재등록을 영구 차단하지 않는다 (#915)
e="$T/ep9"
mkdir -p "$e/home" "$e/creds/vold"
seed_creds "$e/creds" old
ln -s "nowhere" "$e/creds/.current.new.1"
mkdir -p "$e/creds/.stage.1"
cat > "$e/home/config.sh" <<'SH'
#!/usr/bin/env bash
printf '{"agentName":"%s"}\n' "$RUNNER_NAME" > .runner
printf 'cred-new\n' > .credentials
printf 'rsa-new\n' > .credentials_rsaparams
exit 0
SH
chmod +x "$e/home/config.sh"
printf 'TOK' | OUT="$e" RUNNER_HOME="$e/home" CREDS_DIR="$e/creds" \
  RUNNER_URL="https://example.test/org" RUNNER_NAME="n9" RUNNER_LABELS="klaw-copilot" \
  "$SRC/entrypoint.sh" register > "$e/out" 2> "$e/err"
RC=$?
[ "$RC" -eq 0 ] || bad "임시 링크 잔재가 있는데 재등록 종료 코드: $RC — $(tr '\n' ' ' < "$e/err")"
[ "$(awk '{print $1}' "$e/creds/current/registered")" = "n9" ] || bad "잔재 뒤 재등록이 current 를 바꾸지 않음: $(cat "$e/creds/current/registered")"
[ ! -e "$e/creds/.current.new.1" ] && [ ! -L "$e/creds/.current.new.1" ] || bad "중단 잔재 .current.new.1 이 남음"
[ ! -d "$e/creds/.stage.1" ] || bad "중단 잔재 .stage.1 이 남음"

# ---- entrypoint register: 컨테이너처럼 $$=1 이고 같은 초에 두 번 등록해도 버전이 겹치지 않는다 (#915)
e="$T/ep10"
mkdir -p "$e/home" "$e/creds" "$e/bin"
cat > "$e/bin/date" <<'SH'
#!/bin/sh
echo 20261218T000000Z
SH
chmod +x "$e/bin/date"
cat > "$e/home/config.sh" <<'SH'
#!/usr/bin/env bash
printf '{"agentName":"%s"}\n' "$RUNNER_NAME" > .runner
printf 'cred-%s\n' "$RUNNER_NAME" > .credentials
printf 'rsa-%s\n' "$RUNNER_NAME" > .credentials_rsaparams
exit 0
SH
chmod +x "$e/home/config.sh"
sed 's/\$\$/1/g' "$SRC/entrypoint.sh" > "$e/entrypoint.pid1.sh"
chmod +x "$e/entrypoint.pid1.sh"
for n in n1 n2; do
  printf 'TOK' | PATH="$e/bin:$PATH" OUT="$e" RUNNER_HOME="$e/home" CREDS_DIR="$e/creds" \
    RUNNER_URL="https://example.test/org" RUNNER_NAME="$n" RUNNER_LABELS="klaw-copilot" \
    "$e/entrypoint.pid1.sh" register > "$e/out-$n" 2> "$e/err-$n"
  RC=$?
  [ "$RC" -eq 0 ] || bad "같은 초 등록($n) 종료 코드: $RC — $(tr '\n' ' ' < "$e/err-$n")"
done
ver_count=$(find "$e/creds" -mindepth 1 -maxdepth 1 -type d -name '20261218T000000Z.*' | wc -l)
[ "$ver_count" -eq 2 ] || bad "같은 초 두 등록이 별도 버전 디렉터리를 만들지 않음: $(ls -1 "$e/creds")"
[ "$(cat "$e/creds/current/.credentials" 2>/dev/null)" = "cred-n2" ] || bad "두 번째 등록이 current 에 반영되지 않음(버려짐): $(cat "$e/creds/current/.credentials" 2>/dev/null)"
[ ! -d "$e/creds/current/20261218T000000Z.1" ] || bad "두 번째 버전이 첫 버전 디렉터리 안으로 들어감"

[ "$fail" -eq 0 ] && echo "copilot-runner 시험 ok"
exit "$fail"

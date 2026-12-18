#!/usr/bin/env bash
# Copilot 전용 러너 (#292). 작업마다 새 컨테이너를 띄운다. 설정은 ~/.config/klaw/copilot-runner.env
#   runner.sh build              이미지 빌드(러너 최신판, 저장소의 Lean 툴체인)
#   runner.sh register TOKEN     조직 러너 등록(등록 토큰은 1시간 유효). 등록 정보는 CREDS 폴더에만 둔다
#   runner.sh loop               systemd 가 부름: 작업 하나씩 새 컨테이너로
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
CONF="${HOME}/.config/klaw/copilot-runner.env"
if [ -r "$CONF" ]; then . "$CONF"; fi

# queue.env 의 값을 klaw-queue 와 같은 규칙으로 읽는다(#903):
# 인용부호 밖 '#'부터 주석, 공백으로 여러 대입 분리, 바깥 따옴표만 제거, $VAR·${VAR} 환경변수 확장, 뒤 줄 덮어쓰기.
trim_ws() {
  local v="$1"
  v="${v#"${v%%[![:space:]]*}"}"
  v="${v%"${v##*[![:space:]]}"}"
  printf '%s' "$v"
}
qenv_expand() {
  local s="$1" out="" i=0 len=${#1} ch rest name
  while [ "$i" -lt "$len" ]; do
    ch="${s:i:1}"
    if [ "$ch" = '$' ]; then
      rest="${s:i+1}"
      if [[ "$rest" =~ ^\{([A-Za-z_][A-Za-z0-9_]*)\} ]]; then
        name="${BASH_REMATCH[1]}"
        i=$((i + 1 + ${#BASH_REMATCH[0]}))
        if [ -n "${!name+x}" ]; then out+="${!name}"; fi
        continue
      elif [[ "$rest" =~ ^([A-Za-z_][A-Za-z0-9_]*) ]]; then
        name="${BASH_REMATCH[1]}"
        i=$((i + 1 + ${#BASH_REMATCH[0]}))
        if [ -n "${!name+x}" ]; then out+="${!name}"; fi
        continue
      fi
      out+="$ch"
      i=$((i + 1))
      continue
    fi
    out+="$ch"
    i=$((i + 1))
  done
  printf '%s' "$out"
}
queue_env_get() {
  local key="$1" f line i ch quote tok k v found_set=0 found="" qbin qreal qenv_user
  local -a files=() tokens=()
  # klaw-queue 와 같은 순서: 실행 파일(심링크는 실제 경로) 옆 queue.env → 사용자 queue.env.
  # systemd 사용자 유닛의 기본 PATH 에 ~/.local/bin 이 없어도 KLAW_QUEUE·~/.local/bin/klaw-queue 를 찾는다.
  qbin="$(trim_ws "${KLAW_QUEUE:-}")"
  if [ -n "$qbin" ] && [[ "$qbin" != */* ]]; then
    qbin="$(command -v "$qbin" 2>/dev/null || printf '%s' "$qbin")"
  elif [ -z "$qbin" ]; then
    qbin="$(command -v klaw-queue 2>/dev/null || true)"
    if [ -z "$qbin" ] && [ -e "$HOME/.local/bin/klaw-queue" ]; then
      qbin="$HOME/.local/bin/klaw-queue"
    fi
  fi
  if [ -n "$qbin" ]; then
    qreal="$(readlink -f "$qbin" 2>/dev/null || printf '%s' "$qbin")"
    files+=("$(dirname "$qreal")/queue.env")
  fi
  qenv_user="$(trim_ws "${KLAW_QUEUE_ENV:-}")"
  if [ -n "$qenv_user" ]; then files+=("$qenv_user"); else files+=("$HOME/.config/klaw/queue.env"); fi
  for f in "${files[@]}"; do
    [ -r "$f" ] || continue
    while IFS= read -r line || [ -n "$line" ]; do
      line="${line%$'\r'}"
      tokens=(); tok=""; quote=""
      for ((i = 0; i < ${#line}; i++)); do
        ch="${line:i:1}"
        if [ -n "$quote" ]; then
          if [ "$ch" = "$quote" ]; then quote=""; else tok+="$ch"; fi
        elif [ "$ch" = "'" ] || [ "$ch" = '"' ]; then
          quote="$ch"
        elif [ "$ch" = '#' ]; then
          break
        elif [[ "$ch" =~ [[:space:]] ]]; then
          if [ -n "$tok" ]; then tokens+=("$tok"); tok=""; fi
        else
          tok+="$ch"
        fi
      done
      if [ -n "$tok" ]; then tokens+=("$tok"); fi
      for tok in "${tokens[@]}"; do
        case "$tok" in
          *=*)
            k="${tok%%=*}"; v="${tok#*=}"
            k="$(trim_ws "$k")"
            if [ "$k" = "$key" ]; then found="$(qenv_expand "$v")"; found_set=1; fi
            ;;
        esac
      done
    done < "$f"
  done
  [ "$found_set" -eq 1 ] || return 1
  printf '%s' "$found"
}

# copilot-runner.env 에 유효한 QUEUE_LOCK 이 없으면 KLAW_BUILD_LOCK·queue.env 의 값을 읽는다(#903).
QUEUE_LOCK="$(trim_ws "${QUEUE_LOCK:-}")"
if [ -z "$QUEUE_LOCK" ]; then
  QUEUE_LOCK="$(trim_ws "${KLAW_BUILD_LOCK:-}")"
fi
if [ -z "$QUEUE_LOCK" ]; then
  QUEUE_LOCK="$(trim_ws "$(queue_env_get QUEUE_LOCK || true)")"
fi
if [ -z "$QUEUE_LOCK" ]; then
  QUEUE_LOCK="$(trim_ws "$(queue_env_get KLAW_BUILD_LOCK || true)")"
fi

abspath() { case "$1" in /*) printf '%s\n' "$1" ;; *) printf '%s\n' "$PWD/$1" ;; esac; }

IMAGE="${IMAGE:-klaw-copilot-runner:latest}"
CREDS="$(abspath "${CREDS:-$HOME/.local/state/klaw/copilot-runner}")"
URL="${RUNNER_URL:-https://github.com/klaw-lean4}"
LABELS="${RUNNER_LABELS:-klaw-copilot}"
NAME="${RUNNER_NAME:-klaw-copilot-$(hostname -s | md5sum | cut -c1-6)}"
MEM="${COPILOT_MEM:-8g}"
CPUS="${COPILOT_CPUS:-3}"
POLL="${COPILOT_POLL_SEC:-2}"          # 유휴 컨테이너가 떠 있는 동안 pause 표시를 확인하는 주기(초)
FAIL_MAX="${COPILOT_FAIL_MAX:-3}"      # 같은 실패가 이만큼 이어지면 loop 를 멈춘다(무한 재시도 금지)
MIN_SEC="${COPILOT_MIN_SEC:-10}"       # 컨테이너가 이보다 빨리 끝나면 작업을 못 받은 실패로 센다
RETRY_SEC="${COPILOT_RETRY_SEC:-30}"
PAUSE_SEC="${COPILOT_PAUSE_SEC:-30}"
STOP_SEC="${COPILOT_STOP_SEC:-30}"
# 컨테이너 이름은 하나로 고정한다. loop 가 둘 떠도 같은 등록 정체성으로 동시에 온라인이 되지 않는다 (#698).
CONTAINER="klaw-copilot-runner"

# 유휴 컨테이너에 pause 가 닿도록 정지/일시정지 상태를 기억한다.
CONTAINER_PID=""
STOPPED_FOR_PAUSE=0

PAUSE=""
if [ -n "${QUEUE_LOCK:-}" ]; then PAUSE="$(abspath "$QUEUE_LOCK").pause"; fi

# 이미지 사용자는 이 계정과 같은 uid 라 등록 정보 폴더를 읽고 쓸 수 있다. 권한을 모두 빼고, 호스트 경로·도커 소켓은 붙이지 않는다. 등록 정보만 읽기 전용으로.
LIMITS=(--memory "$MEM" --memory-swap "$MEM" --cpus "$CPUS" --cpu-shares 205 --pids-limit 4096
        --cap-drop ALL --security-opt no-new-privileges)

say() { echo "copilot-runner: $*" >&2; }
die() { say "$1"; exit "${2:-1}"; }
usage() { sed -n '2,5p' "$0" >&2; exit "${1:-2}"; }

# 등록 정보는 CREDS/current 가 가리키는 버전 디렉터리에만 둔다. 세 파일과 등록 표시가 모두 있어야 쓴다 (#698).
creds_ok() {
  local d f
  d="$CREDS/current"
  [ -d "$d" ] || return 1
  for f in .runner .credentials .credentials_rsaparams registered; do
    [ -s "$d/$f" ] || return 1
  done
}

creds_stop() {
  say "등록 정보가 불완전합니다: $CREDS/current ($1)"
  say "호스트에서 조직 러너 등록 토큰으로 다시 등록한 뒤 시작하세요: runner.sh register <토큰>"
  exit 1
}

paused() { [ -n "$PAUSE" ] && [ -e "$PAUSE" ]; }

# 컨테이너에 정지 신호를 보낸다(docker stop 은 STOP_SEC 뒤 SIGKILL, run.sh 는 SIGINT 로 작업을 취소함).
stop_container() {
  [ -n "$CONTAINER_PID" ] || return 0
  docker stop --time "$STOP_SEC" "$CONTAINER" >/dev/null 2>&1 || true
  return 0
}

# Runner.Worker 가 떠 있으면 이미 한 작업(--once)을 받아 실행 중이므로 유휴 상태가 아니다.
container_busy() {
  docker top "$CONTAINER" 2>/dev/null | grep -q 'Runner\.Worker'
}

cmd_build() {
  local v="" resp tag tc="" missing="" f path
  if [ -n "${RUNNER_VERSION:-}" ]; then
    v="$RUNNER_VERSION"
  else
    if ! resp="$(curl -fsSL --max-time 20 https://api.github.com/repos/actions/runner/releases/latest)"; then
      die "러너 최신판 조회 실패(네트워크·프록시·API 제한 확인). RUNNER_VERSION=<버전> 으로 직접 지정할 수 있습니다"
    fi
    v="$(printf '%s\n' "$resp" | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"
  fi
  v="${v#v}"
  case "$v" in
    "") die "러너 버전을 읽지 못했습니다(응답에 tag_name 없음: API 제한 등). RUNNER_VERSION=<버전> 으로 지정하세요" ;;
    *[!0-9A-Za-z._-]*) die "러너 버전 형식이 이상합니다: $v" ;;
  esac
  for f in lean/lean-toolchain pilot/lean-toolchain; do
    path="$HERE/../../../$f"
    if [ ! -s "$path" ]; then missing="$missing $f"; continue; fi
    tag="$(cut -d: -f2 "$path" 2>/dev/null | tr -d '[:space:]')"
    case "$tag" in
      "") die "툴체인 파일에서 버전을 읽지 못했습니다: $f" ;;
      *[!0-9A-Za-z._-]*) die "툴체인 버전 형식이 이상합니다: $f ($tag)" ;;
    esac
    tc="$tc $tag"
  done
  [ -z "$missing" ] || die "저장소 툴체인 파일이 없습니다:$missing — 저장소를 온전히 받은 뒤 다시 실행하세요"
  tc="$(printf '%s\n' $tc | sort -u | tr '\n' ' ' | sed 's/[[:space:]]*$//')"
  say "이미지 빌드: RUNNER_VERSION=$v LEAN_TOOLCHAINS=$tc"
  local -a sha=()
  if [ -n "${RUNNER_SHA256:-}" ]; then sha=(--build-arg "RUNNER_SHA256=$RUNNER_SHA256"); fi
  if ! docker build --build-arg "RUNNER_VERSION=$v" --build-arg "RUNNER_UID=$(id -u)" \
        --build-arg "LEAN_TOOLCHAINS=$tc" "${sha[@]}" -t "$IMAGE" "$HERE"; then
    die "이미지 빌드 실패(RUNNER_VERSION=$v LEAN_TOOLCHAINS=$tc)"
  fi
}

cmd_register() {
  local token="$1"
  install -d -m 700 "$CREDS"
  say "등록: $NAME ($LABELS, group ${RUNNER_GROUP:-Default})"
  # 등록 토큰은 표준 입력으로만 넘긴다: 호스트 프로세스 목록과 컨테이너 inspect 에 남지 않는다 (#698).
  if ! printf '%s' "$token" | docker run --rm -i "${LIMITS[@]}" \
        -v "$CREDS:/creds" \
        -e RUNNER_URL="$URL" -e RUNNER_NAME="$NAME" -e RUNNER_LABELS="$LABELS" \
        -e RUNNER_GROUP="${RUNNER_GROUP:-Default}" \
        "$IMAGE" register; then
    die "등록 실패: 이미지($IMAGE)·네트워크·등록 토큰(1시간 유효)을 확인하세요. 이전 등록 정보는 그대로입니다" 2
  fi
  creds_ok || creds_stop "등록이 끝나지 않았습니다"
  echo "등록함: $NAME ($LABELS)"
}

run_container() {
  local rc=0 busy=0
  # 이전에 남은 컨테이너를 먼저 지운다. 같은 등록 정체성이 둘 동시에 온라인이 되지 않게 한다 (#698).
  docker rm -f "$CONTAINER" >/dev/null 2>&1 || true
  docker run --rm --name "$CONTAINER" "${LIMITS[@]}" -v "$CREDS:/creds:ro" "$IMAGE" &
  CONTAINER_PID=$!
  while kill -0 "$CONTAINER_PID" 2>/dev/null; do
    if [ "$busy" -eq 0 ] && container_busy; then busy=1; fi
    if paused && [ "$busy" -eq 0 ]; then
      say "일시정지 표시를 봤습니다($PAUSE): 유휴 컨테이너를 멈춰 다음 작업을 받지 않게 합니다"
      stop_container
      if wait "$CONTAINER_PID"; then rc=0; else rc=$?; fi
      CONTAINER_PID=""
      STOPPED_FOR_PAUSE=1
      return 0
    fi
    sleep "$POLL"
  done
  if wait "$CONTAINER_PID"; then rc=0; else rc=$?; fi
  CONTAINER_PID=""
  return "$rc"
}

cmd_loop() {
  local rc fails=0 started elapsed
  creds_ok || creds_stop "세 파일과 등록 표시가 모두 있어야 합니다"
  case "$MEM" in ""|*[!0-9bkmgBKMG]*) die "COPILOT_MEM 형식이 이상합니다: $MEM (예: 8g)" ;; esac
  case "$CPUS" in ""|*[!0-9.]*) die "COPILOT_CPUS 형식이 이상합니다: $CPUS (예: 3)" ;; esac
  if ! docker image inspect "$IMAGE" >/dev/null 2>&1; then
    die "이미지가 없습니다: $IMAGE — 먼저 runner.sh build 로 빌드하세요"
  fi
  trap 'say "종료 신호: 컨테이너를 멈추고 끝냅니다"; stop_container; exit 0' TERM INT
  say "loop 시작: 이미지=$IMAGE 메모리=$MEM CPU=$CPUS 컨테이너=$CONTAINER"
  while :; do
    # 빌드 줄이 새 일을 멈춘 동안(메모리 주의 이상)은 새 작업을 받지 않는다
    if paused; then
      say "일시정지 표시가 있습니다($PAUSE): 새 작업을 받지 않습니다"
      sleep "$PAUSE_SEC"
      continue
    fi
    STOPPED_FOR_PAUSE=0
    started=$SECONDS
    if run_container; then rc=0; else rc=$?; fi
    elapsed=$((SECONDS - started))
    if [ "$STOPPED_FOR_PAUSE" -eq 1 ]; then fails=0; continue; fi
    # 러너의 run.sh 는 리스너 오류 코드 대부분을 0 으로 바꿔 내므로, 너무 빨리 끝난 것도 실패로 센다.
    if [ "$rc" -eq 0 ] && [ "$elapsed" -ge "$MIN_SEC" ]; then fails=0; continue; fi
    fails=$((fails + 1))
    if [ "$rc" -eq 0 ]; then
      say "컨테이너가 ${elapsed}초 만에 끝났습니다(작업을 받지 못했거나 러너가 곧바로 종료, 연속 $fails/$FAIL_MAX)"
    else
      say "컨테이너가 실패로 끝났습니다(코드 $rc, ${elapsed}초, 연속 $fails/$FAIL_MAX)"
    fi
    if [ "$fails" -ge "$FAIL_MAX" ]; then
      say "같은 실패가 ${FAIL_MAX}번 이어져 loop 를 멈춥니다: 이미지(runner.sh build)·메모리/CPU 설정·등록 정보(registered 표시)를 확인하세요"
      exit 3
    fi
    sleep "$RETRY_SEC"
  done
}

case "${1:-}" in
  build)    shift; [ $# -eq 0 ] || { say "build 는 인자를 받지 않습니다: $*"; usage; }; cmd_build ;;
  register) shift; [ $# -eq 1 ] || { say "쓰기: runner.sh register <조직 러너 등록 토큰>"; usage; }; cmd_register "$1" ;;
  loop)     shift; [ $# -eq 0 ] || { say "loop 는 인자를 받지 않습니다: $*"; usage; }; cmd_loop ;;
  *) usage ;;
esac

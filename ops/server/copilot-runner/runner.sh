#!/usr/bin/env bash
# Copilot 전용 러너 (#292). 작업마다 새 컨테이너를 띄운다. 설정은 ~/.config/klaw/copilot-runner.env
#   runner.sh build              이미지 빌드(러너 최신판, 저장소의 Lean 툴체인)
#   runner.sh register TOKEN     조직 러너 등록(등록 토큰은 1시간 유효). 등록 정보는 CREDS 폴더에만 둔다
#   runner.sh loop               systemd 가 부름: 작업 하나씩 새 컨테이너로
set -eu
HERE="$(cd "$(dirname "$0")" && pwd)"
CONF="${HOME}/.config/klaw/copilot-runner.env"
[ -r "$CONF" ] && . "$CONF"
IMAGE="${IMAGE:-klaw-copilot-runner:latest}"
CREDS="${CREDS:-$HOME/.local/state/klaw/copilot-runner}"
URL="${RUNNER_URL:-https://github.com/klaw-lean4}"
LABELS="${RUNNER_LABELS:-klaw-copilot}"
NAME="${RUNNER_NAME:-klaw-copilot-$(hostname -s | md5sum | cut -c1-6)}"
MEM="${COPILOT_MEM:-8g}"; CPUS="${COPILOT_CPUS:-3}"
PAUSE="${QUEUE_LOCK:-}"; [ -n "$PAUSE" ] && PAUSE="$PAUSE.pause"
# 이미지 사용자는 이 계정과 같은 uid 라 등록 정보 폴더를 읽고 쓸 수 있다. 권한을 모두 빼고, 호스트 경로·도커 소켓은 붙이지 않는다. 등록 정보만 읽기 전용으로.
LIMITS=(--memory "$MEM" --memory-swap "$MEM" --cpus "$CPUS" --cpu-shares 205 --pids-limit 4096
        --cap-drop ALL --security-opt no-new-privileges)
case "${1:-}" in
  build)
    v=$(curl -sSf https://api.github.com/repos/actions/runner/releases/latest | jq -r .tag_name | sed 's/^v//')
    tc=$(cut -d: -f2 "$HERE/../../../lean/lean-toolchain" 2>/dev/null; cut -d: -f2 "$HERE/../../../pilot/lean-toolchain" 2>/dev/null)
    docker build --build-arg RUNNER_VERSION="$v" --build-arg RUNNER_UID="$(id -u)" --build-arg LEAN_TOOLCHAINS="$(echo $tc | tr ' ' '\n' | sort -u | tr '\n' ' ')" \
      -t "$IMAGE" "$HERE" ;;
  register)
    [ -n "${2:-}" ] || { echo "쓰기: runner.sh register 등록토큰" >&2; exit 2; }
    install -d -m 700 "$CREDS"
    docker run --rm "${LIMITS[@]}" -v "$CREDS:/creds" \
      -e RUNNER_URL="$URL" -e RUNNER_TOKEN="$2" -e RUNNER_NAME="$NAME" -e RUNNER_LABELS="$LABELS" \
      "$IMAGE" register
    chmod 600 "$CREDS"/.credentials* "$CREDS"/.runner; echo "등록함: $NAME ($LABELS)" ;;
  loop)
    [ -r "$CREDS/.runner" ] || { echo "등록 정보 없음: runner.sh register 먼저" >&2; exit 1; }
    while :; do
      # 빌드 줄이 새 일을 멈춘 동안(메모리 주의 이상)은 새 작업을 받지 않는다
      while [ -n "$PAUSE" ] && [ -e "$PAUSE" ]; do sleep 30; done
      docker run --rm --name "klaw-copilot-$$" "${LIMITS[@]}" -v "$CREDS:/creds:ro" "$IMAGE" || sleep 30
    done ;;
  *) sed -n 2,6p "$0"; exit 2 ;;
esac

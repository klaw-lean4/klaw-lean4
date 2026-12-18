#!/usr/bin/env bash
# 컨테이너 하나 = 작업 하나 (#292). 등록 정보(/creds, 읽기 전용)로 러너를 한 작업만 돌리고 끝난다 (#698).
#   entrypoint.sh register : 등록 정보를 /creds 에 원자적으로 만든다(호스트의 runner.sh register 가 부른다)
#   entrypoint.sh          : 러너를 한 작업만 받게 띄우고, 러너가 스스로 끝나면 그 종료 코드로 끝난다
set -eu
umask 077

RUNNER_HOME="${RUNNER_HOME:-/home/runner}"
CREDS_DIR="${CREDS_DIR:-/creds}"
FILES=(.runner .credentials .credentials_rsaparams)

say() { echo "copilot-runner: $*" >&2; }
die() { say "$1"; exit "${2:-1}"; }

need_env() {
  local n
  for n in "$@"; do
    [ -n "${!n:-}" ] || die "$n 이(가) 비어 있습니다(호스트 설정 확인)"
  done
}

# 등록 정보 세 파일을 러너 홈으로 가져온다. 하나라도 비면 러너를 띄우지 않고 안내와 함께 멈춘다 (#698).
install_creds() {
  local d="$1" f
  [ -d "$d" ] || die "등록 정보가 없습니다: $d — 호스트에서 runner.sh register <토큰> 으로 등록하세요"
  for f in "${FILES[@]}"; do
    [ -s "$d/$f" ] || die "등록 정보가 불완전합니다($f 없음) — 호스트에서 runner.sh register <토큰> 으로 다시 등록하세요"
  done
  cp "$d/.runner" "$d/.credentials" "$d/.credentials_rsaparams" "$RUNNER_HOME"/
  chmod 600 "$RUNNER_HOME/.credentials" "$RUNNER_HOME/.credentials_rsaparams"
}

# 옛 버전 디렉터리는 최근 두 판만 남긴다(고친 시각 순). current 심볼릭 링크와 그 대상은 건드리지 않는다.
prune_versions() {
  local d cur n=0
  cur="$(readlink "$CREDS_DIR/current" 2>/dev/null || true)"
  while IFS= read -r d; do
    [ -d "$d" ] || continue
    if [ -L "${d%/}" ]; then continue; fi
    n=$((n + 1))
    if [ "$(basename "${d%/}")" = "$cur" ]; then continue; fi
    [ "$n" -le 2 ] || rm -rf "$d"
  done <<< "$(ls -1dt "$CREDS_DIR"/*/ 2>/dev/null || true)"
}

cd "$RUNNER_HOME"

case "${1:-}" in
register)
  need_env RUNNER_URL RUNNER_NAME RUNNER_LABELS
  # 등록 토큰은 표준 입력으로만 받는다: 인자·환경으로 받으면 프로세스 목록과 컨테이너 inspect 에 남는다 (#698).
  RUNNER_TOKEN=""
  IFS= read -r RUNNER_TOKEN || true
  [ -n "$RUNNER_TOKEN" ] || die "등록 토큰이 표준 입력으로 오지 않았습니다(호스트에서 runner.sh register <토큰>)" 2
  # 컨테이너 안에서 $$ 는 항상 1 이라 pid 로 임시 이름을 정하면 이전 중단이 남긴
  # .current.new.1 이 영구 장애가 되고, 같은 초 두 번 등록이 같은 버전 이름으로 부딪힌다 (#915).
  # mktemp 가 원자적으로 고르는 고유 접미사를 쓰고, 중단 잔재는 시작할 때 모두 치운다.
  rm -rf "$CREDS_DIR"/.stage.* "$CREDS_DIR"/.current.new.* 2>/dev/null || true
  stage="$(mktemp -d "$CREDS_DIR/.stage.XXXXXX")"
  chmod 700 "$stage"
  ./config.sh --unattended --url "$RUNNER_URL" --token "$RUNNER_TOKEN" \
    --name "$RUNNER_NAME" --labels "$RUNNER_LABELS" --no-default-labels \
    --runnergroup "${RUNNER_GROUP:-Default}" --work _work --replace
  for f in "${FILES[@]}"; do
    [ -s "$RUNNER_HOME/$f" ] || die "config.sh 가 $f 를 만들지 않았습니다"
    cp "$RUNNER_HOME/$f" "$stage/$f"
  done
  chmod 600 "$stage/.credentials" "$stage/.credentials_rsaparams"
  printf '%s\n' "$RUNNER_NAME $RUNNER_LABELS ${RUNNER_GROUP:-Default}" > "$stage/registered"
  # 다 모은 버전 디렉터리를 만든 뒤 current 심볼릭 링크를 rename 으로 바꿔 끼운다.
  # 중간에 끊기면 옛 버전이 그대로 current 로 남아, 새 .runner 와 옛 자격증명이 섞인 쌍을 쓰지 않는다 (#698).
  suffix="${stage##*.}"
  ver="$CREDS_DIR/$(date -u +%Y%m%dT%H%M%SZ).$suffix"
  mv -T "$stage" "$ver"
  tmp_link="$CREDS_DIR/.current.new.$suffix"
  ln -s "$(basename "$ver")" "$tmp_link"
  if ! mv -Tf "$tmp_link" "$CREDS_DIR/current"; then
    rm -f "$tmp_link"
    die "current 심볼릭 링크를 바꾸지 못했습니다 ($ver 는 남아 있습니다)"
  fi
  prune_versions
  exit 0
  ;;
"")
  install_creds "$CREDS_DIR/current"
  # 완료 신호 파일을 두지 않는다: 러너가 한 작업을 마치고 스스로 끝나면 그 종료 코드로 컨테이너가 끝난다.
  # exec 라서 컨테이너 정지 신호가 러너에 바로 닿고, RUNNER_MANUALLY_TRAP_SIG 로 손자 러너까지 전달된다 (#698).
  export RUNNER_MANUALLY_TRAP_SIG=1
  say "러너를 한 작업만 실행합니다: run.sh --once"
  exec ./run.sh --once
  ;;
*)
  say "쓰기: entrypoint.sh register  또는 entrypoint.sh (인자 없이)"
  exit 2
  ;;
esac

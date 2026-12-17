#!/usr/bin/env bash
# 서버 자동 복구를 이 계정에 설치한다(사용자 유닛만, root 불필요). 여러 번 돌려도 결과가 같다.
# 떠 있는 Remote Control 이나 서비스를 끄지 않는다. 새 바이너리를 설치했으므로 상주 데몬은
# 다시 띄워 새 바이너리로 갈아 끼운다(#805).
#   ops/server/install.sh            설치하고 켬
#   ops/server/install.sh --uninstall 타이머·유닛을 끄고 지움(설정 파일은 남김)
set -eu
HERE="$(cd "$(dirname "$0")" && pwd)"
REPO="$(cd "$HERE/../.." && pwd)"
BIN="$HOME/.local/bin"
UNITS="$HOME/.config/systemd/user"
CFG="$HOME/.config/klaw"

if [ "${1:-}" = "--uninstall" ]; then
  systemctl --user disable --now klaw-health.timer klaw-janitor.timer klaw-ir-report.timer klaw-status-check.timer klaw-status-daily.timer 2>/dev/null || true
  # 실행 중인 oneshot 은 바이너리를 지우기 전에 멈춘다. 정리·게시 도중에 지우면 자식 호출이
  # 실패하며 부분 완료로 끝난다(#805).
  # 따옴표로 감싸 현재 디렉터리의 같은 이름 파일에 글롭이 풀리지 않게 한다(#805 리뷰).
  systemctl --user stop 'klaw-unit-failure@*.service' 2>/dev/null || true
  systemctl --user stop klaw-health.service klaw-boot-report.service klaw-ir-report.service \
    klaw-janitor.service klaw-status-check.service klaw-status-daily.service 2>/dev/null || true
  rm -f "$UNITS"/klaw-ir-report.{service,timer} "$BIN/klaw-ir-report" "$BIN/klaw-tools" "$UNITS"/klaw-janitor.{service,timer} "$UNITS"/klaw-status-check.{service,timer} "$UNITS"/klaw-status-daily.{service,timer} \
        "$BIN/klaw-janitor" "$BIN/klaw-status"
  systemctl --user disable klaw-rc.service 2>/dev/null || true
  rm -f "$UNITS/klaw-health.timer" "$UNITS/klaw-health.service" "$UNITS/klaw-rc.service" \
        "$BIN/klaw-health" "$BIN/klaw-rc-start" "$BIN/klaw-queue" "$BIN/klaw-queue-rs"
  systemctl --user disable --now klaw-psi-guard.service 2>/dev/null || true
  systemctl --user disable --now klaw-queue-board.service 2>/dev/null || true
  rm -f "$UNITS/klaw-queue-board.service" "$BIN/klaw-queue-board"
  systemctl --user disable klaw-boot-report.service 2>/dev/null || true
  rm -f "$UNITS/klaw-psi-guard.service" "$UNITS/klaw-boot-report.service" "$UNITS/klaw-unit-failure@.service" \
        "$BIN/klaw-psi-guard" "$BIN/psi_guard.py" "$BIN/klaw-psi-notify" "$BIN/klaw-boot-report" "$BIN/klaw-unit-failure"
  systemctl --user daemon-reload
  systemctl --user reset-failed 2>/dev/null || true
  echo "지웠습니다. tmux 안의 Remote Control 은 그대로 둡니다."
  exit 0
fi

# 유닛은 %h(계정 홈)를 가리키는데 이 스크립트는 $HOME 을 쓴다. 둘이 다르면 설치는 "끝"으로
# 끝나지만 유닛은 죽은 경로를 가리킨다(#805).
ACCT_HOME="$(getent passwd "$(id -u)" 2>/dev/null | cut -d: -f6 || true)"
if [ -z "$ACCT_HOME" ]; then
  ACCT_HOME="$(eval echo "~$(id -un)" 2>/dev/null || true)"
fi
# 경로가 아니면(계정 정보를 읽지 못하면) 확인을 건너뛰고 경고만 한다.
case "$ACCT_HOME" in
  /*) ;;
  *) ACCT_HOME="" ;;
esac
if [ -z "$ACCT_HOME" ]; then
  echo "주의: 계정 홈(getent passwd)을 읽지 못해 HOME 과 같은지 확인하지 못했습니다. 유닛은 %h/.local/bin 을 봅니다." >&2
fi
if [ -n "$ACCT_HOME" ] && [ "$ACCT_HOME" != "$HOME" ]; then
  echo "오류: HOME($HOME) 이 계정 홈($ACCT_HOME) 과 다릅니다." >&2
  echo "      유닛은 %h/.local/bin 을 보므로 지금 설치하면 유닛이 빈 경로를 가리킵니다." >&2
  echo "      계정 홈으로 다시 실행하세요: HOME=$ACCT_HOME $0" >&2
  exit 1
fi

mkdir -p "$BIN" "$UNITS" "$CFG"
install -m 755 "$HERE/bin/klaw-rc-start" "$BIN/"
install -m 644 "$HERE/systemd/klaw-rc.service" "$HERE/systemd/klaw-health.service" \
               "$HERE/systemd/klaw-health.timer" "$HERE/systemd/klaw-psi-guard.service" \
               "$HERE/systemd/klaw-queue-board.service" "$HERE/systemd/klaw-boot-report.service" "$HERE"/systemd/klaw-janitor.{service,timer} \
               "$HERE"/systemd/klaw-status-check.{service,timer} "$HERE"/systemd/klaw-status-daily.{service,timer} "$HERE"/systemd/klaw-ir-report.{service,timer} \
               "$HERE/systemd/klaw-unit-failure@.service" "$UNITS/"
# Rust 운영 도구(klaw-ops-rs) 및 큐(klaw-queue-rs) 빌드·설치
if ! command -v cargo >/dev/null 2>&1; then
  echo "오류: cargo 가 설치되어 있지 않습니다 (Rust 운영 바이너리 빌드 필수)" >&2
  exit 1
fi
(cd "$HERE/klaw-ops-rs" && cargo build --release --quiet)
install -m 755 \
  "$HERE/klaw-ops-rs/target/release/klaw-psi-guard" \
  "$HERE/klaw-ops-rs/target/release/klaw-boot-report" \
  "$HERE/klaw-ops-rs/target/release/klaw-janitor" \
  "$HERE/klaw-ops-rs/target/release/klaw-psi-notify" \
  "$HERE/klaw-ops-rs/target/release/klaw-health" \
  "$HERE/klaw-ops-rs/target/release/klaw-ir-report" \
  "$HERE/klaw-ops-rs/target/release/klaw-status" \
  "$HERE/klaw-ops-rs/target/release/klaw-queue-board" \
  "$HERE/klaw-ops-rs/target/release/klaw-unit-failure" \
  "$BIN/"
# klaw-queue 는 모든 계정이 같은 잠금을 쓰도록 팀 공용 폴더의 사본(옆에 queue.env)을 가리키는 링크일 수 있다.
# 링크면 덮어쓰지 않는다(덮어쓰면 queue.env 를 못 찾아 잠금 없이 끝난다).
(cd "$HERE/klaw-queue-rs" && cargo build --release --quiet)
install -m 755 "$HERE/klaw-queue-rs/target/release/klaw-queue" "$BIN/klaw-queue-rs"
[ -L "$BIN/klaw-queue" ] || install -m 755 "$HERE/klaw-queue-rs/target/release/klaw-queue" "$BIN/klaw-queue"
# IR 보고서 생성기(klaw-ir-report)가 호출하는 klaw-tools 빌드·설치
if [ -f "$REPO/rust/Cargo.toml" ]; then
  cargo build --manifest-path "$REPO/rust/Cargo.toml" --release --quiet -p klaw-tools
  install -m 755 "$REPO/rust/target/release/klaw-tools" "$BIN/klaw-tools"
fi
if [ ! -e "$CFG/rc.env" ]; then
  printf 'RC_DIR=%s\nRC_TMUX=klaw-rc\nRC_ARGS=\n' "${RC_DIR:-$PWD}" > "$CFG/rc.env"
  echo "만듦: $CFG/rc.env (RC_DIR 을 확인하세요)"
fi
if [ ! -e "$CFG/health.env" ]; then
  printf '# SKIP=klaw-foo.service\n# DCARD_DIR=\nCHANNEL=builds\n' > "$CFG/health.env"
  echo "만듦: $CFG/health.env (Discord 보고는 DCARD_DIR 을 채우면 켜짐)"
fi
if [ ! -e "$CFG/psi-guard.env" ]; then
  printf '# PSI_ARGS=--freeze "app.slice/<빌드 서비스>.service" --stop <검색엔진>.service\n# (따옴표 안의 공백도 그대로 대상 이름이 됩니다)\nPSI_ARGS=\n# MENTION=<GitHub 로그인>,<GitHub 로그인>\n' > "$CFG/psi-guard.env"
  echo "만듦: $CFG/psi-guard.env (멈출 빌드·멘션할 사람)"
fi
if [ ! -e "$CFG/queue-board.env" ]; then
  printf '# DCARD_DIR= (비우면 health.env 값)\nCHANNEL=build-queue\n# 번호를 이슈 링크로: REPO=<owner>/<repo>\n' > "$CFG/queue-board.env"
  echo "만듦: $CFG/queue-board.env (빌드 줄 현황판 채널)"
fi
if [ ! -e "$CFG/janitor.env" ]; then
  printf '# ROOTS=<빌드 출력 폴더>,<폴더>\nROOTS=\nKEEP_DAYS=7\nKEEP=\n# 1 이면 지움(기본은 보고만)\nDELETE=0\n' > "$CFG/janitor.env"
  echo "만듦: $CFG/janitor.env (ROOTS 를 채우면 정리 후보를 알림)"
fi
systemctl --user daemon-reload
# 시작 상한(StartLimitBurst)에 걸려 failed 로 남은 유닛은 reset-failed 없이는 다시 뜨지 않는다(#805).
systemctl --user reset-failed "klaw-psi-guard.service" "klaw-queue-board.service" 2>/dev/null || true
systemctl --user enable --now klaw-ir-report.timer klaw-janitor.timer klaw-status-check.timer klaw-status-daily.timer
systemctl --user enable klaw-rc.service
systemctl --user enable klaw-boot-report.service
# 설정이 비어 있으면 일부러 뜨지 않는 유닛이 있다(대상 없는 psi-guard, Discord 설정 없는 현황판).
# set -e 로 설치가 중간에 멈추지 않게 하고, 무엇을 채워야 하는지 말한다.
# Type=simple 데몬은 enable --now 가 프로세스 시작 시점에 성공으로 돌아오므로, 대상이
# 비어 곧바로 종료 코드 2 로 죽어도 성공으로 보인다. 잠시 뒤 살아 있는지 확인해
# 안내 분기가 실제로 닿게 한다(#805 리뷰).
# 시작 전에 이미 돌고 있던 데몬만 아래에서 새 바이너리로 다시 띄운다. 막 띄운
# 데몬은 이미 새 바이너리라 try-restart 로 또 재시작하면 동결 해제·재동결만
# 겹친다(#809 리뷰).
WAS_ACTIVE=""
daemon_hint() {
  case "$1" in
    klaw-psi-guard.service)
      printf '%s' "$CFG/psi-guard.env 의 PSI_ARGS(멈출 빌드·유닛)를 채운 뒤 systemctl --user restart klaw-psi-guard.service"
      ;;
    klaw-queue-board.service)
      printf '%s' "Discord 설정(DISCORD_BOT_TOKEN·DCARD_DIR)을 확인하세요."
      ;;
  esac
}
start_daemon() {
  unit="$1"; hint="$2"
  was_running=0
  if systemctl --user is-active --quiet "$unit"; then
    WAS_ACTIVE="$WAS_ACTIVE $unit"
    was_running=1
  fi
  if ! systemctl --user enable --now "$unit"; then
    echo "주의: $unit 가 뜨지 않았습니다. $hint"
    return
  fi
  if [ "$was_running" = 0 ]; then
    sleep 1
    if ! systemctl --user is-active --quiet "$unit"; then
      echo "주의: $unit 가 떴다가 곧바로 끝났습니다. $hint"
      echo "      systemctl --user status $unit"
    fi
  fi
}
start_daemon klaw-psi-guard.service "$(daemon_hint klaw-psi-guard.service)"
start_daemon klaw-queue-board.service "$(daemon_hint klaw-queue-board.service)"
systemctl --user enable --now klaw-health.timer
# 새 바이너리로 갈아 끼운다: 이미 돌고 있던 데몬은 enable --now 로는 다시 뜨지 않는다(#805).
# try-restart 는 돌고 있지 않은 유닛에는 아무 일도 하지 않고 성공으로 끝나므로,
# 실제로 다시 뜬 유닛과 실패·미기동을 구분해 말한다(#805 리뷰).
for unit in klaw-psi-guard.service klaw-queue-board.service; do
  case " $WAS_ACTIVE " in
    *" $unit "*) was_active=1 ;;
    *) was_active=0 ;;
  esac
  if systemctl --user is-active --quiet "$unit" && [ "$was_active" = 0 ]; then
    echo "새로 띄움: $unit (이미 새 바이너리라 다시 띄우지 않음)"
  elif systemctl --user is-active --quiet "$unit"; then
    if systemctl --user try-restart "$unit"; then
      sleep 1
      if systemctl --user is-active --quiet "$unit"; then
        echo "다시 띄움: $unit (새 바이너리)"
      else
        echo "주의: $unit 를 다시 띄웠다가 곧바로 끝났습니다. $(daemon_hint "$unit")"
        echo "      systemctl --user status $unit"
      fi
    else
      echo "주의: $unit 를 다시 띄우지 못했습니다. systemctl --user status $unit" >&2
    fi
  else
    echo "$unit 는 돌고 있지 않아 다시 띄우지 않았습니다(위 안내를 보세요)."
  fi
done
if ! loginctl show-user "$(id -un)" -p Linger --value 2>/dev/null | grep -qx yes; then
  echo "주의: linger 가 꺼져 있어 로그인 전에는 사용자 유닛이 뜨지 않습니다. 관리자가 한 번: sudo loginctl enable-linger $(id -un)"
fi
# enable 만 하고 --now 가 없는 유닛은 이 세션에서 뜨지 않는다. 그 사실을 말한다(#805).
echo "klaw-boot-report.service 는 다음 부팅 때 뜹니다(지금은 켜지 않습니다: 이전 부팅 보고를 뒤늦게 보내지 않으려고)."
echo "klaw-rc.service 는 다음 로그인·부팅 때 뜹니다. 지금 띄우려면: systemctl --user start klaw-rc.service"
if [ -n "$ACCT_HOME" ] && [ ! -d "$ACCT_HOME/.config/klaw" ]; then
  echo "주의: 설정 폴더를 만들지 못했습니다: $ACCT_HOME/.config/klaw"
fi
echo "설치 끝. 점검 미리 보기: klaw-health --dry-run"

#!/usr/bin/env bash
# 서버 자동 복구를 이 계정에 설치한다(사용자 유닛만, root 불필요). 여러 번 돌려도 결과가 같다.
# 떠 있는 Remote Control 이나 서비스를 끄거나 다시 띄우지 않는다.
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
  rm -f "$UNITS"/klaw-ir-report.{service,timer} "$BIN/klaw-ir-report" "$BIN/klaw-tools" "$UNITS"/klaw-janitor.{service,timer} "$UNITS"/klaw-status-check.{service,timer} "$UNITS"/klaw-status-daily.{service,timer} \
        "$BIN/klaw-janitor" "$BIN/klaw-status"
  systemctl --user disable klaw-rc.service 2>/dev/null || true
  rm -f "$UNITS/klaw-health.timer" "$UNITS/klaw-health.service" "$UNITS/klaw-rc.service" \
        "$BIN/klaw-health" "$BIN/klaw-rc-start" "$BIN/klaw-queue" "$BIN/klaw-queue-rs"
  systemctl --user disable --now klaw-psi-guard.service 2>/dev/null || true
  systemctl --user disable --now klaw-queue-board.service 2>/dev/null || true
  rm -f "$UNITS/klaw-queue-board.service" "$BIN/klaw-queue-board"
  systemctl --user disable klaw-boot-report.service 2>/dev/null || true
  rm -f "$UNITS/klaw-psi-guard.service" "$UNITS/klaw-boot-report.service" \
        "$BIN/klaw-psi-guard" "$BIN/psi_guard.py" "$BIN/klaw-psi-notify" "$BIN/klaw-boot-report"
  systemctl --user daemon-reload
  echo "지웠습니다. tmux 안의 Remote Control 은 그대로 둡니다."
  exit 0
fi

mkdir -p "$BIN" "$UNITS" "$CFG"
install -m 755 "$HERE/bin/klaw-rc-start" "$BIN/"
install -m 644 "$HERE/systemd/klaw-rc.service" "$HERE/systemd/klaw-health.service" \
               "$HERE/systemd/klaw-health.timer" "$HERE/systemd/klaw-psi-guard.service" \
               "$HERE/systemd/klaw-queue-board.service" "$HERE/systemd/klaw-boot-report.service" "$HERE"/systemd/klaw-janitor.{service,timer} \
               "$HERE"/systemd/klaw-status-check.{service,timer} "$HERE"/systemd/klaw-status-daily.{service,timer} "$HERE"/systemd/klaw-ir-report.{service,timer} "$UNITS/"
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
  printf '# PSI_ARGS=--freeze app.slice/<빌드 서비스>.service --stop <검색엔진>.service\nPSI_ARGS=\n# MENTION=<GitHub 로그인>,<GitHub 로그인>\n' > "$CFG/psi-guard.env"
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
systemctl --user enable --now klaw-ir-report.timer klaw-janitor.timer klaw-status-check.timer klaw-status-daily.timer
systemctl --user enable klaw-rc.service
systemctl --user enable klaw-boot-report.service
systemctl --user enable --now klaw-psi-guard.service
systemctl --user enable --now klaw-queue-board.service
systemctl --user enable --now klaw-health.timer
if ! loginctl show-user "$(id -un)" -p Linger --value 2>/dev/null | grep -qx yes; then
  echo "주의: linger 가 꺼져 있어 로그인 전에는 사용자 유닛이 뜨지 않습니다. 관리자가 한 번: sudo loginctl enable-linger $(id -un)"
fi
echo "설치 끝. 점검 미리 보기: klaw-health --dry-run"

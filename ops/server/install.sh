#!/usr/bin/env bash
# 서버 자동 복구를 이 계정에 설치한다(사용자 유닛만, root 불필요). 여러 번 돌려도 결과가 같다.
# 떠 있는 Remote Control 이나 서비스를 끄거나 다시 띄우지 않는다.
#   ops/server/install.sh            설치하고 켬
#   ops/server/install.sh --uninstall 타이머·유닛을 끄고 지움(설정 파일은 남김)
set -eu
HERE="$(cd "$(dirname "$0")" && pwd)"
BIN="$HOME/.local/bin"
UNITS="$HOME/.config/systemd/user"
CFG="$HOME/.config/klaw"

if [ "${1:-}" = "--uninstall" ]; then
  systemctl --user disable --now klaw-health.timer 2>/dev/null || true
  systemctl --user disable klaw-rc.service 2>/dev/null || true
  rm -f "$UNITS/klaw-health.timer" "$UNITS/klaw-health.service" "$UNITS/klaw-rc.service" \
        "$BIN/klaw-health" "$BIN/klaw-rc-start" "$BIN/klaw-queue"
  systemctl --user disable --now klaw-psi-guard.service 2>/dev/null || true
  systemctl --user disable klaw-boot-report.service 2>/dev/null || true
  rm -f "$UNITS/klaw-psi-guard.service" "$UNITS/klaw-boot-report.service" \
        "$BIN/psi_guard.py" "$BIN/klaw-psi-notify" "$BIN/klaw-boot-report"
  systemctl --user daemon-reload
  echo "지웠습니다. tmux 안의 Remote Control 은 그대로 둡니다."
  exit 0
fi

mkdir -p "$BIN" "$UNITS" "$CFG"
install -m 755 "$HERE/bin/klaw-rc-start" "$HERE/bin/klaw-health" "$HERE/bin/klaw-queue" \
               "$HERE/bin/psi_guard.py" "$HERE/bin/klaw-psi-notify" "$HERE/bin/klaw-boot-report" "$BIN/"
install -m 644 "$HERE/systemd/klaw-rc.service" "$HERE/systemd/klaw-health.service" \
               "$HERE/systemd/klaw-health.timer" "$HERE/systemd/klaw-psi-guard.service" \
               "$HERE/systemd/klaw-boot-report.service" "$UNITS/"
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
systemctl --user daemon-reload
systemctl --user enable klaw-rc.service
systemctl --user enable klaw-boot-report.service
systemctl --user enable --now klaw-psi-guard.service
systemctl --user enable --now klaw-health.timer
if ! loginctl show-user "$(id -un)" -p Linger --value 2>/dev/null | grep -qx yes; then
  echo "주의: linger 가 꺼져 있어 로그인 전에는 사용자 유닛이 뜨지 않습니다. 관리자가 한 번: sudo loginctl enable-linger $(id -un)"
fi
echo "설치 끝. 점검 미리 보기: klaw-health --dry-run"

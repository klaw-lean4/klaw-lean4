#!/usr/bin/env bash
# #915: ops/server/install.sh 재실행 멱등성 — 끊긴 klaw-queue 링크 복구, 빈 설정·빠진 키 채움.
# 실제 빌드·systemd 는 가짜 cargo·systemctl 로 바꾸고 임시 HOME 에서 돌린다.
set -u
HERE="$(cd "$(dirname "$0")" && pwd)"
SRC="$HERE/../install.sh"
T="$(mktemp -d)"
trap 'rm -rf "$T"' EXIT
fail=0
bad() { echo "FAIL $*"; fail=1; }

BIN_DIR="$T/bin"
mkdir -p "$BIN_DIR"
cat > "$BIN_DIR/cargo" <<'SH'
#!/usr/bin/env bash
exit 0
SH
cat > "$BIN_DIR/systemctl" <<'SH'
#!/usr/bin/env bash
printf 'systemctl %s\n' "$*" >> "${SYSTEMCTL_LOG:-/dev/null}"
exit 0
SH
cat > "$BIN_DIR/loginctl" <<'SH'
#!/usr/bin/env bash
echo yes
SH
cat > "$BIN_DIR/getent" <<'SH'
#!/usr/bin/env bash
# passwd <uid> 조회에만 가짜 계정 홈을 돌려준다 (설치 스크립트의 HOME 일치 검사).
if [ "${1:-}" = "passwd" ]; then
  printf 'tester:x:%s:%s:test:%s:/bin/bash\n' "$(id -u)" "$(id -g)" "${FAKE_ACCT_HOME:-$HOME}"
  exit 0
fi
exec /usr/bin/getent "$@"
SH
chmod +x "$BIN_DIR"/*

make_repo() {
  local r="$1"
  mkdir -p "$r/ops/server/klaw-ops-rs/target/release" \
    "$r/ops/server/klaw-queue-rs/target/release" \
    "$r/ops/server/systemd" "$r/ops/server/bin" \
    "$r/rust/target/release"
  cp "$SRC" "$r/ops/server/install.sh"
  local b
  for b in klaw-psi-guard klaw-boot-report klaw-janitor klaw-psi-notify klaw-health \
    klaw-ir-report klaw-status klaw-queue-board klaw-unit-failure; do
    printf '#!/bin/sh\necho %s\n' "$b" > "$r/ops/server/klaw-ops-rs/target/release/$b"
    chmod +x "$r/ops/server/klaw-ops-rs/target/release/$b"
  done
  printf '#!/bin/sh\necho klaw-queue\n' > "$r/ops/server/klaw-queue-rs/target/release/klaw-queue"
  chmod +x "$r/ops/server/klaw-queue-rs/target/release/klaw-queue"
  printf '#!/bin/sh\necho klaw-tools\n' > "$r/rust/target/release/klaw-tools"
  chmod +x "$r/rust/target/release/klaw-tools"
  printf '#!/bin/sh\necho klaw-rc-start\n' > "$r/ops/server/bin/klaw-rc-start"
  chmod +x "$r/ops/server/bin/klaw-rc-start"
  touch "$r/rust/Cargo.toml"
  for u in klaw-rc.service klaw-health.service klaw-health.timer klaw-psi-guard.service \
    klaw-queue-board.service klaw-boot-report.service klaw-janitor.service klaw-janitor.timer \
    klaw-status-check.service klaw-status-check.timer klaw-status-daily.service \
    klaw-status-daily.timer klaw-ir-report.service klaw-ir-report.timer \
    klaw-unit-failure@.service; do
    : > "$r/ops/server/systemd/$u"
  done
}

run_install() {
  local r="$1" home="$2"
  mkdir -p "$home/.config/klaw" "$home/.local/bin"
  HOME="$home" PATH="$BIN_DIR:$PATH" FAKE_ACCT_HOME="$home" RC_DIR="/tmp/rc-dir" \
    bash "$r/ops/server/install.sh" > "$home/out" 2> "$home/err"
  RC=$?
}

R="$T/repo"
make_repo "$R"

# 1) 끊긴 klaw-queue 심볼릭 링크는 재실행이 새 바이너리로 바꾼다 (#915).
#    빈 rc.env 와 빠진 키가 있는 기존 설정 파일도 채운다.
H="$T/home1"
run_install "$R" "$H"
[ "$RC" -eq 0 ] || bad "install.sh 종료 코드 $RC — $(tr '\n' ' ' < "$H/err")"
rm -f "$H/.local/bin/klaw-queue"
ln -s "$T/does-not-exist/klaw-queue" "$H/.local/bin/klaw-queue"
: > "$H/.config/klaw/rc.env"
printf 'SKIP=keep-me\n' > "$H/.config/klaw/health.env"
printf 'ROOTS=/keep-root\n' > "$H/.config/klaw/janitor.env"
run_install "$R" "$H"
[ "$RC" -eq 0 ] || bad "재실행 종료 코드 $RC — $(tr '\n' ' ' < "$H/err")"
if [ -L "$H/.local/bin/klaw-queue" ] || [ ! -x "$H/.local/bin/klaw-queue" ]; then
  bad "끊긴 klaw-queue 링크가 복구되지 않음: $(ls -l "$H/.local/bin/klaw-queue" 2>&1)"
fi
grep -q '^RC_DIR=' "$H/.config/klaw/rc.env" || bad "빈 rc.env 에 RC_DIR 이 채워지지 않음"
grep -q '^RC_TMUX=klaw-rc$' "$H/.config/klaw/rc.env" || bad "빈 rc.env 에 RC_TMUX 가 채워지지 않음"
grep -q '^SKIP=keep-me$' "$H/.config/klaw/health.env" || bad "기존 health.env 값이 사라짐"
grep -q '^CHANNEL=builds$' "$H/.config/klaw/health.env" || bad "health.env 에 빠진 CHANNEL 이 채워지지 않음"
grep -q '^ROOTS=/keep-root$' "$H/.config/klaw/janitor.env" || bad "기존 janitor.env ROOTS 가 사라짐"
grep -q '^DELETE=0$' "$H/.config/klaw/janitor.env" || bad "janitor.env 에 빠진 DELETE 가 채워지지 않음"
grep -q '^KEEP_DAYS=7$' "$H/.config/klaw/janitor.env" || bad "janitor.env 에 빠진 KEEP_DAYS 가 채워지지 않음"

# 2) 살아 있는 klaw-queue 링크(공용 queue.env 를 옆에 둔 사본)는 덮어쓰지 않는다.
H2="$T/home2"
mkdir -p "$H2/.config/klaw" "$H2/.local/bin" "$T/shared"
printf '#!/bin/sh\necho shared-queue\n' > "$T/shared/klaw-queue"; chmod +x "$T/shared/klaw-queue"
ln -s "$T/shared/klaw-queue" "$H2/.local/bin/klaw-queue"
run_install "$R" "$H2"
[ "$RC" -eq 0 ] || bad "살아 있는 링크 재실행 종료 코드 $RC — $(tr '\n' ' ' < "$H2/err")"
[ -L "$H2/.local/bin/klaw-queue" ] || bad "살아 있는 klaw-queue 링크를 덮어씀"
[ "$(readlink "$H2/.local/bin/klaw-queue")" = "$T/shared/klaw-queue" ] || bad "klaw-queue 링크 대상이 바뀜"

[ "$fail" -eq 0 ] && echo "install.sh 시험 ok"
exit "$fail"

#!/usr/bin/env bash
# klaw-queue 옵션 해석과 런타임 환경 시험 (#176). 실제 일은 돌리지 않는다: systemd-run 을 가짜로 바꾼다.
set -u
HERE="$(cd "$(dirname "$0")" && pwd)"
Q="$HERE/../bin/klaw-queue"
T="$(mktemp -d)"; trap 'rm -rf "$T"' EXIT
mkdir -p "$T/bin"
cat > "$T/bin/systemd-run" <<'SH'
#!/usr/bin/env bash
echo "XDG=$XDG_RUNTIME_DIR BUS=$DBUS_SESSION_BUS_ADDRESS" > "$FAKE_OUT"
while [ "$1" != "--" ]; do shift; done; shift; exec "$@"
SH
chmod +x "$T/bin/systemd-run"
export PATH="$T/bin:$PATH" QUEUE_LOCK="$T/lock" KLAW_QUEUE_ENV=/dev/null FAKE_OUT="$T/env.txt"
fail=0
# --help: 사용법, 0, 잠금 정보를 남기지 않음
bash "$Q" --help 2>/dev/null; [ $? -eq 0 ] || { echo "FAIL --help 종료 코드"; fail=1; }
[ ! -s "$T/lock.holder" ] || { echo "FAIL --help 가 줄에 섬"; fail=1; }
# 모르는 옵션: 2
bash "$Q" --bogus true 2>/dev/null; [ $? -eq 2 ] || { echo "FAIL 모르는 옵션"; fail=1; }
# 런타임 환경이 비어도 채워서 부름
env -u XDG_RUNTIME_DIR -u DBUS_SESSION_BUS_ADDRESS bash "$Q" --name t -- true 2>/dev/null || { echo "FAIL 실행"; fail=1; }
grep -q "XDG=/run/user/$(id -u) BUS=unix:path=/run/user/$(id -u)/bus" "$T/env.txt" || { echo "FAIL 환경: $(cat "$T/env.txt")"; fail=1; }
# 이미 있는 값은 그대로
XDG_RUNTIME_DIR=/x DBUS_SESSION_BUS_ADDRESS=unix:path=/y bash "$Q" -- true 2>/dev/null
grep -q "XDG=/x BUS=unix:path=/y" "$T/env.txt" || { echo "FAIL 기존 환경 유지"; fail=1; }
[ $fail -eq 0 ] && echo "klaw-queue 시험 ok"
exit $fail

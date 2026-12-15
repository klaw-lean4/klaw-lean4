#!/usr/bin/env bash
# #150 서버 전역 OOM 대비 설정. root 로 한 번 돌린다(여러 번 돌려도 같음).
# 빌드가 돌고 있지 않을 때만 돌린다. 돌고 있는 프로세스는 죽이지 않는다.
#  1. 막기: 사용자마다 MemoryHigh 36G / MemoryMax 40G (한 사람이 서버 전체를 채우지 못하게)
#  2. 줄이기: systemd-oomd 가 SSH 세션을 포함한 사용자 slice 전체의 메모리 압력을 봄, swap 90% 넘으면 kill
#  3. 멈춘 뒤 복구: softdog + systemd RuntimeWatchdogSec=60s, 커널 패닉·소프트 락업 10초 뒤 재부팅
set -euo pipefail
[ "$(id -u)" = 0 ] || { echo "root 로 돌려 주세요"; exit 1; }

busy=$(pgrep -af 'lake build|kbuild.py|scripts/check.sh|klawc.py all' || true)
if [ -n "$busy" ] && [ "${FORCE:-0}" != 1 ]; then
  echo "빌드가 돌고 있어 멈춥니다 (그래도 하려면 FORCE=1):"; echo "$busy"; exit 2
fi

# 지금 40G 넘게 쓰는 사용자가 있으면 상한을 걸지 않는다(걸자마자 그 사람 작업이 죽으므로)
for s in /sys/fs/cgroup/user.slice/user-*.slice; do
  cur=$(cat "$s/memory.current")
  if [ "$cur" -gt $((36 * 1024 ** 3)) ]; then
    echo "$(basename "$s") 가 지금 $((cur / 1024 ** 3))G 를 써서 상한을 미룹니다"; exit 3
  fi
done

install -d /etc/systemd/system/user-.slice.d /etc/systemd/system/user@.service.d /etc/systemd/oomd.conf.d \
  /etc/systemd/system.conf.d /etc/systemd/system/-.slice.d /etc/sysctl.d /etc/modules-load.d

cat > /etc/systemd/system/user@.service.d/50-klaw-user-manager.conf <<'EOF'
# #472 klaw-queue 가 하위 scope 의 MemoryHigh/MemoryMax 를 직접 제어하고
# klaw-psi-guard 가 호스트 전역 PSI 를 감시하므로, user@.service 에 대한 oomd 50% 오폭 킬을 끄고
# 비정상 종료 시 사용자 D-Bus 매니저를 자동 복구한다.
[Service]
ManagedOOMMemoryPressure=auto
Restart=on-failure
RestartSec=2s
EOF

cat > /etc/systemd/system/user-.slice.d/50-klaw-memory.conf <<'EOF'
# #150 사용자마다 메모리 상한. MemoryHigh 를 넘으면 커널이 그 사용자 것부터 회수·감속하고,
# MemoryMax 를 넘으면 그 사용자 slice 안에서만 OOM 이 난다(서버 전체가 멈추지 않음).
[Slice]
MemoryHigh=36G
MemoryMax=40G
ManagedOOMMemoryPressure=kill
ManagedOOMMemoryPressureLimit=60%
EOF

cat > /etc/systemd/system/-.slice.d/50-klaw-oomd-swap.conf <<'EOF'
# #150 swap 이 90%(oomd 기본) 넘게 차면 oomd 가 swap 을 가장 많이 쓰는 cgroup 을 죽인다
[Slice]
ManagedOOMSwap=kill
EOF

cat > /etc/systemd/system.conf.d/50-klaw-watchdog.conf <<'EOF'
# #150 PID 1 이 60초 동안 워치독을 못 건드리면(메모리 thrashing 으로 멈춤) softdog 이 재부팅
[Manager]
RuntimeWatchdogSec=60s
RebootWatchdogSec=10min
EOF

echo softdog > /etc/modules-load.d/klaw-softdog.conf
cat > /etc/sysctl.d/60-klaw-panic.conf <<'EOF'
# #150 커널 패닉·소프트 락업이면 10초 뒤 재부팅. panic_on_oom 은 켜지 않는다.
kernel.panic = 10
kernel.softlockup_panic = 1
EOF

modprobe softdog
sysctl -p /etc/sysctl.d/60-klaw-panic.conf
systemctl daemon-reload          # slice·user@.service 상한·oomd 설정
systemctl daemon-reexec          # system.conf.d 워치독 (PID 1 다시 실행, 돌던 서비스는 그대로)
systemctl restart systemd-oomd

for udir in /var/lib/systemd/linger/*; do
  [ -e "$udir" ] || continue
  uname=$(basename "$udir")
  uid=$(id -u "$uname" 2>/dev/null || true)
  [ -n "$uid" ] || continue
  if ! systemctl is-active --quiet "user@${uid}.service"; then
    systemctl reset-failed "user@${uid}.service" || true
    systemctl start "user@${uid}.service" || true
  fi
done

echo "== 확인"
systemctl show -p RuntimeWatchdogUSec
for s in /sys/fs/cgroup/user.slice/user-*.slice; do echo "$(basename "$s") high=$(cat "$s/memory.high") max=$(cat "$s/memory.max")"; done
oomctl | sed -n '1,4p'

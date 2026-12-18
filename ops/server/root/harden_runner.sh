#!/usr/bin/env bash
# #161 GitHub Actions self-hosted runner 서비스에 메모리 상한과 권한 제한을 덧붙인다. root 로 돌린다(여러 번 돌려도 같음).
#
#   harden_runner.sh [--mem 8G] [--dry-run] [--uninstall] [--no-restart]
#
# - 대상: /etc/systemd/system/actions.runner.*.service (runner 의 svc.sh 가 만든 유닛). 이름과 계정은 유닛에서 읽는다.
# - 덧붙이는 것(drop-in 50-klaw-runner.conf, 60-elan-path.conf):
#     MemoryMax/MemorySwapMax  runner 와 그 작업 단계 전체의 상한. 무거운 일은 작업 안에서 klaw-queue 가
#                              따로 상한을 건다(사용자 scope 로 옮겨 가므로 이 상한에 들지 않음).
#     NoNewPrivileges, PrivateTmp, ProtectSystem=full, ProtectKernel*, ProtectControlGroups=no(klaw-queue 가
#     사용자 scope 를 만들어야 함)
#     60-elan-path.conf  runner 유닛 PATH 에 elan 을 넣는다. 유닛은 로그인 셸이 아니라 elan 이
#                        PATH 에 없을 수 있고, 그러면 lake 를 못 찾아 코퍼스 빌드가 깨진다 (#353).
# - runner 가 작업을 돌리는 중이면(Runner.Worker) 다시 띄우지 않고 멈춘다. 돌고 있는 일은 죽이지 않는다.
# - runner 계정이 관리자·docker·adm 무리에 들어 있으면 경고한다(공개 저장소의 작업이 root 와 같은 힘을 갖게 됨).
set -euo pipefail

MEM=8G
DRY=0
UNINSTALL=0
RESTART=1
HELP=0
while [ $# -gt 0 ]; do
  case "$1" in
    --mem)
      [ $# -ge 2 ] || { echo "--mem 값이 없습니다" >&2; exit 2; }
      MEM="$2"; shift 2
      ;;
    --dry-run) DRY=1; shift ;;
    --uninstall) UNINSTALL=1; shift ;;
    --no-restart) RESTART=0; shift ;;
    -h|--help) HELP=1; shift ;;
    *) echo "모르는 인자: $1" >&2; exit 2 ;;
  esac
done
if [ "$HELP" = 1 ]; then sed -n 2,14p "$0"; exit 0; fi
# 선행 0(08G)은 뒤쪽 산술 확장이 8진수로 읽어 오류를 내고, 0 은 상한으로 뜻이 없으므로 거부한다.
if ! [[ "$MEM" =~ ^[1-9][0-9]*[KMGT]?$ ]]; then
  echo "--mem 형식이 아닙니다: $MEM (예: 8G, 512M)" >&2; exit 2
fi
[ "$DRY" = 1 ] || [ "$(id -u)" = 0 ] || { echo "root 로 돌려 주세요 (미리 보기는 --dry-run)"; exit 1; }

# drop-in 은 같은 폴더 임시 파일에 다 쓴 뒤 바꿔 부분 파일이 남지 않게 한다.
write_conf() {
  local dest=$1 tmp
  tmp=$(mktemp "$dest.tmp.XXXXXX") || return 1
  if ! cat > "$tmp" || ! chmod 644 "$tmp" || ! mv "$tmp" "$dest"; then
    rm -f "$tmp"
    return 1
  fi
}

shopt -s nullglob
units=(/etc/systemd/system/actions.runner.*.service)
[ ${#units[@]} -gt 0 ] || { echo "runner 서비스가 없습니다. 먼저 runner 의 svc.sh install 을 하세요."; exit 3; }

for path in "${units[@]}"; do
  unit=$(basename "$path")
  dropdir="/etc/systemd/system/$unit.d"
  conf="$dropdir/50-klaw-runner.conf"
  user=$(sed -n 's/^User=//p' "$path" | head -1)
  echo "== $unit (계정 ${user:-?})"

  linger_ok=0
  if [ -n "$user" ]; then
    if [ "$user" = root ]; then
      echo "경고: runner 계정이 root 입니다. 공개 저장소의 작업이 root 로 돕니다."
    fi
    bad=$(id -nG "$user" 2>/dev/null | tr ' ' '\n' | grep -xE 'root|sudo|wheel|admin|adm|docker|lxd|disk|shadow' || true)
    [ -z "$bad" ] || echo "경고: runner 계정이 이 무리에 들어 있습니다: $(echo $bad). 빼는 것을 권합니다."
    if [ -f "/var/lib/systemd/linger/$user" ]; then
      linger_ok=1
    elif [ "$UNINSTALL" != 1 ]; then
      if [ "$DRY" = 1 ]; then
        echo "(dry-run) loginctl enable-linger $user (klaw-queue systemd-run --user 용)"
      else
        echo "runner 계정($user)의 linger 를 켭니다 (klaw-queue systemd-run --user 용)"
        if loginctl enable-linger "$user"; then
          linger_ok=1
        else
          echo "경고: loginctl enable-linger $user 실패. XDG_RUNTIME_DIR·D-Bus 주소는 넣지 않습니다."
        fi
      fi
    fi
  fi

  if [ "$UNINSTALL" = 1 ]; then
    [ "$DRY" = 1 ] && { echo "(dry-run) $conf, 60-elan-path.conf 지움"; continue; }
    rm -f "$conf" "$dropdir/60-elan-path.conf"
  else
    body="# #161 runner 상한과 권한 제한 (ops/server/root/harden_runner.sh 가 만듦)
[Service]
MemoryMax=$MEM
MemorySwapMax=0
TasksMax=4096
Nice=5
NoNewPrivileges=yes
PrivateTmp=yes
ProtectSystem=full
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectKernelLogs=yes
RestrictSUIDSGID=yes
LockPersonality=yes
ProtectControlGroups=no
"
    if [ "$DRY" = 1 ]; then echo "(dry-run) $conf:"; echo "$body"; [ -n "$user" ] && echo "(dry-run) $dropdir/60-elan-path.conf (PATH + elan)"; continue; fi
    install -d "$dropdir"
    printf '%s' "$body" | write_conf "$conf"
    # #353 runner 유닛은 로그인 셸이 아니라 elan 이 PATH 에 없고 XDG_RUNTIME_DIR/DBUS 가 비어 있을 수 있다. 상시로 넣어 둔다.
    if [ -n "$user" ]; then
      home=$(getent passwd "$user" | cut -d: -f6 || true)
      uid=$(id -u "$user" 2>/dev/null || true)
      case "$home" in
        ''|*'"'*|*'\'*|*$'\n'*)
          # 계정·홈을 못 찾거나 인용할 수 없으면 옛 파일이 엉뚱한 경로를 가리키지 않게 지운다.
          [ -z "$home" ] || echo "경고: 홈 경로를 인용할 수 없어 60-elan-path.conf 를 지웁니다: $home"
          rm -f "$dropdir/60-elan-path.conf"
          ;;
        *)
          {
            echo "[Service]"
            echo "Environment=\"PATH=$home/.elan/bin:$home/.local/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/snap/bin\""
            if [ -n "$uid" ] && [ "$linger_ok" = 1 ]; then
              echo "Environment=XDG_RUNTIME_DIR=/run/user/$uid"
              echo "Environment=DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/$uid/bus"
            fi
          } | write_conf "$dropdir/60-elan-path.conf"
          ;;
      esac
      # #472 runner 계정의 user@.service 가 oomd 50% 오폭으로 죽거나 D-Bus 가 끊어지지 않도록 보호한다.
      install -d /etc/systemd/system/user@.service.d
      write_conf /etc/systemd/system/user@.service.d/50-klaw-user-manager.conf <<'EOF'
[Service]
ManagedOOMMemoryPressure=auto
Restart=on-failure
RestartSec=2s
EOF
    else
      rm -f "$dropdir/60-elan-path.conf"
    fi
  fi

  # 50- 뒤에 오는 drop-in 이 상한을 덮을 수 있으면 알린다(60-elan-path.conf 는 우리 것).
  for other in "$dropdir"/*.conf; do
    [ -e "$other" ] || continue
    case "$(basename "$other")" in
      50-klaw-runner.conf|60-elan-path.conf) ;;
      [6-9]*|5[1-9]*)
        echo "경고: 뒤에 오는 drop-in 이 제한을 덮을 수 있습니다: $other"
        ;;
    esac
  done
  systemctl daemon-reload
  if [ "$UNINSTALL" != 1 ] && [ "$DRY" != 1 ] && [ -n "$user" ]; then
    if [ -f "/var/lib/systemd/linger/$user" ]; then
      ruid=$(id -u "$user" 2>/dev/null || true)
      if [ -n "$ruid" ] && ! systemctl is-active --quiet "user@${ruid}.service"; then
        systemctl reset-failed "user@${ruid}.service" || true
        systemctl start "user@${ruid}.service" || true
      fi
    fi
  fi
  if [ "$RESTART" = 1 ]; then
    if ! systemctl is-active --quiet "$unit"; then
      echo "runner 유닛이 떠 있지 않아 다시 띄우지 않습니다 (일부러 멈춰 둔 상태를 유지)."
    elif ! command -v pgrep >/dev/null 2>&1; then
      echo "경고: pgrep 이 없어 작업 중인지 확인할 수 없습니다. 다시 띄우지 않습니다."
    elif pgrep -u "${user:-root}" -f 'Runner.Worker' >/dev/null; then
      echo "runner 가 작업을 돌리는 중이라 다시 띄우지 않습니다. 제한은 작업이 끝난 뒤 다시 돌리면 걸립니다."
    else
      systemctl restart "$unit"
    fi
  fi
  systemctl show "$unit" -p MemoryMax,NoNewPrivileges,ActiveState
  if [ "$UNINSTALL" != 1 ]; then
    # 뒤 drop-in 이 덮었으면 성공으로 끝내지 않는다.
    shown_nnp=$(systemctl show "$unit" -p NoNewPrivileges --value 2>/dev/null || true)
    if [ "$shown_nnp" != yes ]; then
      echo "오류: NoNewPrivileges 가 yes 가 아닙니다 (현재: ${shown_nnp:-?}). 뒤 drop-in 을 확인하세요." >&2
      exit 4
    fi
    shown_mem=$(systemctl show "$unit" -p MemoryMax --value 2>/dev/null || true)
    case "$MEM" in
      *[!0-9]*)
        num=${MEM%[KMGT]}; unit_suffix=${MEM#"$num"}
        case "$unit_suffix" in
          K) want=$((num * 1024)) ;;
          M) want=$((num * 1024 ** 2)) ;;
          G) want=$((num * 1024 ** 3)) ;;
          T) want=$((num * 1024 ** 4)) ;;
          *) want='' ;;
        esac
        ;;
      *) want=$MEM ;;
    esac
    if [ -n "${want:-}" ] && [ "$shown_mem" != "$want" ]; then
      echo "오류: MemoryMax 가 $MEM($want) 가 아닙니다 (현재: ${shown_mem:-?}). 뒤 drop-in 을 확인하세요." >&2
      exit 4
    fi
  fi
done

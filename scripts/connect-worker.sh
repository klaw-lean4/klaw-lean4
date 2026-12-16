#!/usr/bin/env bash
# Klaw 원격 워커(klaw-remote) 원클릭 빌드·연결 스크립트 (Linux / macOS)
#
# 사용법:
#   bash scripts/connect-worker.sh [옵션]
#
# 옵션:
#   --server <URL>                 코디네이터 서버 URL (기본: http://127.0.0.1:18088)
#   --worker-id <ID>               워커 ID (기본: 호스트명)
#   --gpu-backend <BACKEND>        GPU 백엔드 (auto|cuda|rocm|vulkan|wgpu|cpu, 기본: auto)
#   --config <worker.toml>         worker.toml 설정 파일 경로
#   --min-idle-vram-mb <MB>        유휴 VRAM 게이트 (MB)
#   --heartbeat-sec <SEC>          하트비트 주기 (초)
#   --once                         하트비트 1회만 전송하고 종료
#   --release                      Rust 바이너리를 --release 프로필로 빌드·실행
#   --dry-run                      실제 빌드·실행 없이 계획만 출력
#   -h, --help                     도움말 출력
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root"

default_hostname() {
  local h=""
  h=$(hostname -s 2>/dev/null || hostname 2>/dev/null || true)
  h=${h%%.*}
  if [ -n "$h" ]; then
    printf '%s' "$h"
  else
    printf '%s' "worker-node-01"
  fi
}

server_url="http://127.0.0.1:18088"
server_set=0
worker_id=""
worker_id_set=0
gpu_backend="auto"
gpu_backend_set=0
config_file=""
min_idle_vram_mb=""
heartbeat_sec=""
once_mode=0
release_mode=0
dry_run=0

usage() {
  sed -n '2,18p' "$0" | sed 's/^# \{0,1\}//'
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --server|--serve-url)
      [ "$#" -ge 2 ] || { echo "오류: $1 값이 필요합니다." >&2; exit 2; }
      server_url="$2"
      server_set=1
      shift 2
      ;;
    --worker-id)
      [ "$#" -ge 2 ] || { echo "오류: --worker-id 값이 필요합니다." >&2; exit 2; }
      worker_id="$2"
      worker_id_set=1
      shift 2
      ;;
    --gpu-backend)
      [ "$#" -ge 2 ] || { echo "오류: --gpu-backend 값이 필요합니다." >&2; exit 2; }
      gpu_backend="$2"
      gpu_backend_set=1
      shift 2
      ;;
    --config)
      [ "$#" -ge 2 ] || { echo "오류: --config 값이 필요합니다." >&2; exit 2; }
      config_file="$2"
      shift 2
      ;;
    --min-idle-vram-mb)
      [ "$#" -ge 2 ] || { echo "오류: --min-idle-vram-mb 값이 필요합니다." >&2; exit 2; }
      min_idle_vram_mb="$2"
      shift 2
      ;;
    --heartbeat-sec|--heartbeat-interval-sec)
      [ "$#" -ge 2 ] || { echo "오류: $1 값이 필요합니다." >&2; exit 2; }
      heartbeat_sec="$2"
      shift 2
      ;;
    --once)
      once_mode=1
      shift
      ;;
    --release)
      release_mode=1
      shift
      ;;
    --dry-run)
      dry_run=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "오류: 알 수 없는 옵션: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

case "$gpu_backend" in
  auto|cuda|rocm|vulkan|wgpu|cpu) ;;
  *)
    echo "오류: --gpu-backend 는 auto|cuda|rocm|vulkan|wgpu|cpu 중 하나여야 합니다 (입력: $gpu_backend)" >&2
    exit 2
    ;;
esac

if [ "$worker_id_set" -eq 0 ]; then
  worker_id=$(default_hostname)
fi

profile="debug"
cargo_flags=()
if [ "$release_mode" -eq 1 ]; then
  profile="release"
  cargo_flags+=(--release)
fi

klaw_remote_bin="$root/ops/remote/target/$profile/klaw-remote"

cmd_args=(worker connect)
if [ -n "$config_file" ]; then
  cmd_args+=(--config "$config_file")
  [ "$server_set" -eq 1 ] && cmd_args+=(--server "$server_url")
  [ "$worker_id_set" -eq 1 ] && cmd_args+=(--worker-id "$worker_id")
  [ "$gpu_backend_set" -eq 1 ] && cmd_args+=(--gpu-backend "$gpu_backend")
else
  cmd_args+=(--server "$server_url" --worker-id "$worker_id" --gpu-backend "$gpu_backend")
fi

[ -n "$min_idle_vram_mb" ] && cmd_args+=(--min-idle-vram-mb "$min_idle_vram_mb")
[ -n "$heartbeat_sec" ] && cmd_args+=(--heartbeat-sec "$heartbeat_sec")
[ "$once_mode" -eq 1 ] && cmd_args+=(--once)

if [ "$dry_run" -eq 1 ]; then
  echo "[dry-run] profile=$profile"
  echo "[dry-run] exec: $klaw_remote_bin ${cmd_args[*]}"
  exit 0
fi

if [ ! -x "$klaw_remote_bin" ]; then
  command -v cargo >/dev/null 2>&1 || {
    echo "오류: cargo 명령을 찾을 수 없습니다. Rust 툴체인을 먼저 설치하세요." >&2
    exit 1
  }
  printf '== klaw-remote 빌드 중 (%s)...\n' "$profile"
  cargo build --manifest-path "$root/ops/remote/Cargo.toml" "${cargo_flags[@]}"
fi

printf '== klaw-remote 연결 시작 (profile=%s)\n' "$profile"
exec "$klaw_remote_bin" "${cmd_args[@]}"

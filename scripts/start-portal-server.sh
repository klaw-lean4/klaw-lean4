#!/usr/bin/env bash
# Klaw 포털 백엔드(klaw-serve) + 프론트엔드(Vite web/) 원클릭 실행 스크립트 (Linux / macOS)
#
# 사용법:
#   bash scripts/start-portal-server.sh [옵션]
#
# 옵션:
#   --store <DIR>        Plane 1 klaw-store 디렉터리 (기본: ./.klaw-portal-store)
#   --bind <HOST:PORT>   klaw-serve 바인딩 주소 (기본: 127.0.0.1:18088)
#   --web-port <PORT>    Vite 개발 서버 포트 (기본: 5173)
#   --sample             --store 가 없으면 tests/samples/sample 로 자동 빌드·적재
#   --backend-only       klaw-serve 만 실행
#   --web-only           web/ Vite 개발 서버만 실행
#   --release            Rust 바이너리를 --release 프로필로 빌드·실행
#   --dry-run            실제 빌드·실행 없이 계획만 출력
#   -h, --help           도움말 출력
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root"

store_dir="./.klaw-portal-store"
bind_addr="127.0.0.1:18088"
web_port="5173"
use_sample=0
backend_only=0
web_only=0
release_mode=0
dry_run=0

usage() {
  sed -n '2,16p' "$0" | sed 's/^# \{0,1\}//'
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --store)
      [ "$#" -ge 2 ] || { echo "오류: --store 값이 필요합니다." >&2; exit 2; }
      store_dir="$2"
      shift 2
      ;;
    --bind)
      [ "$#" -ge 2 ] || { echo "오류: --bind 값이 필요합니다." >&2; exit 2; }
      bind_addr="$2"
      shift 2
      ;;
    --web-port)
      [ "$#" -ge 2 ] || { echo "오류: --web-port 값이 필요합니다." >&2; exit 2; }
      web_port="$2"
      shift 2
      ;;
    --sample)
      use_sample=1
      shift
      ;;
    --backend-only)
      backend_only=1
      shift
      ;;
    --web-only)
      web_only=1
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

if [ "$backend_only" -eq 1 ] && [ "$web_only" -eq 1 ]; then
  echo "오류: --backend-only 와 --web-only 는 동시에 지정할 수 없습니다." >&2
  exit 2
fi

profile="debug"
cargo_flags=()
if [ "$release_mode" -eq 1 ]; then
  profile="release"
  cargo_flags+=(--release)
fi

klaw_serve_bin="$root/db/klaw-serve/target/$profile/klaw-serve"
klaw_build_bin="$root/rust/target/$profile/klaw-build"
klaw_store_bin="$root/rust/klaw-store/target/$profile/klaw-store"

bind_host="${bind_addr%:*}"
bind_port="${bind_addr##*:}"
if [ "$bind_host" = "0.0.0.0" ] || [ "$bind_host" = "::" ] || [ "$bind_host" = "[::]" ]; then
  proxy_url="http://127.0.0.1:$bind_port"
else
  proxy_url="http://$bind_addr"
fi

if [ "$dry_run" -eq 1 ]; then
  echo "[dry-run] mode: backend=$((1 - web_only)), web=$((1 - backend_only)), profile=$profile"
  echo "[dry-run] store=$store_dir, bind=$bind_addr, web_port=$web_port, sample=$use_sample"
  echo "[dry-run] KLAW_SERVE_URL=$proxy_url"
  [ "$web_only" -eq 0 ] && echo "[dry-run] klaw-serve: $klaw_serve_bin --store $store_dir --bind $bind_addr"
  [ "$backend_only" -eq 0 ] && echo "[dry-run] web: npm --prefix web run dev -- --port $web_port"
  exit 0
fi

say() { printf '== %s\n' "$*"; }

ensure_cargo() {
  command -v cargo >/dev/null 2>&1 || {
    echo "오류: cargo 명령을 찾을 수 없습니다. Rust 툴체인을 먼저 설치하세요." >&2
    exit 1
  }
}

if [ "$web_only" -eq 0 ]; then
  if [ ! -x "$klaw_serve_bin" ]; then
    ensure_cargo
    say "klaw-serve 빌드 중 ($profile)..."
    cargo build --manifest-path "$root/db/klaw-serve/Cargo.toml" "${cargo_flags[@]}"
  fi

  if [ ! -f "$store_dir/manifest.json" ]; then
    if [ "$use_sample" -eq 1 ]; then
      ensure_cargo
      if [ ! -x "$klaw_build_bin" ]; then
        say "klaw-build 빌드 중 ($profile)..."
        cargo build --manifest-path "$root/rust/Cargo.toml" -p klaw-build "${cargo_flags[@]}"
      fi
      if [ ! -x "$klaw_store_bin" ]; then
        say "klaw-store 빌드 중 ($profile)..."
        cargo build --manifest-path "$root/rust/klaw-store/Cargo.toml" "${cargo_flags[@]}"
      fi

      tmp_build=$(mktemp -d)
      cleanup_tmp() { rm -rf "$tmp_build"; }
      trap cleanup_tmp EXIT

      say "견본 데이터(tests/samples/sample) 빌드 중..."
      "$klaw_build_bin" all --raw "$root/tests/samples/sample" --out "$tmp_build" --no-lean --no-sem
      say "klaw-store 적재 중 ($store_dir)..."
      mkdir -p "$store_dir"
      "$klaw_store_bin" ingest --build-out "$tmp_build" --store "$store_dir"
      rm -rf "$tmp_build"
      trap - EXIT
    else
      echo "오류: 저장소($store_dir)가 없습니다. --sample 옵션을 추가하거나 유효한 --store 경로를 지정하세요." >&2
      exit 1
    fi
  fi
fi

if [ "$backend_only" -eq 0 ]; then
  command -v npm >/dev/null 2>&1 || {
    echo "오류: npm 명령을 찾을 수 없습니다. Node.js 를 먼저 설치하세요." >&2
    exit 1
  }
  if [ ! -d "$root/web/node_modules" ]; then
    say "web/node_modules 설치 중..."
    npm --prefix "$root/web" install
  fi
fi

backend_pid=""
cleanup() {
  if [ -n "$backend_pid" ] && kill -0 "$backend_pid" 2>/dev/null; then
    say "klaw-serve 종료 중 (pid=$backend_pid)..."
    kill "$backend_pid" 2>/dev/null || true
    wait "$backend_pid" 2>/dev/null || true
  fi
}
trap cleanup EXIT INT TERM

if [ "$backend_only" -eq 1 ]; then
  say "klaw-serve 실행: http://$bind_addr (store=$store_dir)"
  exec "$klaw_serve_bin" --store "$store_dir" --bind "$bind_addr"
fi

if [ "$web_only" -eq 0 ]; then
  say "klaw-serve 백그라운드 기동: http://$bind_addr (store=$store_dir)"
  "$klaw_serve_bin" --store "$store_dir" --bind "$bind_addr" &
  backend_pid=$!
  sleep 1
  if ! kill -0 "$backend_pid" 2>/dev/null; then
    echo "오류: klaw-serve 가 비정상 종료되었습니다." >&2
    wait "$backend_pid" || true
    exit 1
  fi
fi

say "Vite 포털 실행: http://127.0.0.1:$web_port (KLAW_SERVE_URL=$proxy_url)"
KLAW_SERVE_URL="$proxy_url" npm --prefix "$root/web" run dev -- --port "$web_port"

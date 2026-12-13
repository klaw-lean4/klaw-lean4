#!/usr/bin/env bash
# law.go.kr OpenAPI 전체 스냅샷 수집기 (Rust: klaw-fetch, 93개 타깃).
# 이미 받은 파일·목록 페이지는 건너뛰며, --reuse-from 으로 이전 스냅샷의 무변경 본문을 하드링크 재사용합니다.
#
#   bash scripts/fetch/fetch_all_rs.sh --oc <인증키> <스냅샷 디렉터리> [rps] [workers]
#   KLAW_OC=<인증키> bash scripts/fetch/fetch_all_rs.sh --reuse-from snap/prev snap/$(date +%F)
#   KLAW_OC=<인증키> bash scripts/fetch/fetch_all_rs.sh --tier core snap/$(date +%F) 4 4
#
# 인증키는 https://open.law.go.kr 에서 발급받습니다. 셸 기록에 남기지 않으려면 KLAW_OC 환경변수나 --oc-file 을 쓰세요.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd "$here/../.." && pwd)"
bin="$repo_root/rust/target/release/klaw-fetch"

oc="${KLAW_OC:-${LAW_OC:-}}"
oc_file=""
reuse_from=""
tier="all"
targets=""
base_url="https://www.law.go.kr/DRF"
args=()

while [ $# -gt 0 ]; do
  case "$1" in
    --oc) [ $# -ge 2 ] || { echo "--oc 뒤에 인증키가 없습니다" >&2; exit 2; }; oc="$2"; shift 2 ;;
    --oc=*) oc="${1#--oc=}"; shift ;;
    --oc-file) [ $# -ge 2 ] || { echo "--oc-file 뒤에 경로가 없습니다" >&2; exit 2; }; oc_file="$2"; shift 2 ;;
    --oc-file=*) oc_file="${1#--oc-file=}"; shift ;;
    --reuse-from) [ $# -ge 2 ] || { echo "--reuse-from 뒤에 경로가 없습니다" >&2; exit 2; }; reuse_from="$2"; shift 2 ;;
    --reuse-from=*) reuse_from="${1#--reuse-from=}"; shift ;;
    --tier) [ $# -ge 2 ] || { echo "--tier 뒤에 값이 없습니다 (existing|core|bulk|all)" >&2; exit 2; }; tier="$2"; shift 2 ;;
    --tier=*) tier="${1#--tier=}"; shift ;;
    --targets) [ $# -ge 2 ] || { echo "--targets 뒤에 목록이 없습니다" >&2; exit 2; }; targets="$2"; shift 2 ;;
    --targets=*) targets="${1#--targets=}"; shift ;;
    --base-url) [ $# -ge 2 ] || { echo "--base-url 뒤에 URL이 없습니다" >&2; exit 2; }; base_url="$2"; shift 2 ;;
    --base-url=*) base_url="${1#--base-url=}"; shift ;;
    -h|--help) sed -n 2,9p "$0"; exit 0 ;;
    *) args+=("$1"); shift ;;
  esac
done

[ "${#args[@]}" -ge 1 ] || { echo "스냅샷 디렉터리를 주세요 (예: snap/$(date +%F))" >&2; exit 2; }
snap="${args[0]}"
rps="${args[1]:-4.0}"
workers="${args[2]:-4}"

if [ -z "$oc" ] && [ -z "$oc_file" ]; then
  echo "인증키가 없습니다: --oc <키>, --oc-file <경로>, 또는 KLAW_OC/LAW_OC 환경변수" >&2
  exit 1
fi

if [ ! -x "$bin" ]; then
  if command -v cargo >/dev/null 2>&1; then
    echo "=== klaw-fetch 바이너리 없음 — 릴리즈 빌드 실행 ===" >&2
    cargo build --manifest-path "$repo_root/rust/Cargo.toml" --release -p klaw-fetch
  else
    echo "ERROR: $bin 이 없고 cargo 도 찾을 수 없습니다." >&2
    exit 1
  fi
fi

cmd=("$bin" --snapshot "$snap" --base-url "$base_url" --rps "$rps" --workers "$workers")
if [ -n "$oc_file" ]; then
  cmd+=(--oc-file "$oc_file")
else
  # 인자 대신 환경변수로 넘겨 ps 에 키가 노출되지 않게 한다.
  export KLAW_OC="$oc"
fi
[ -n "$reuse_from" ] && cmd+=(--reuse-from "$reuse_from")
if [ -n "$targets" ]; then
  cmd+=(--targets "$targets")
else
  cmd+=(--tier "$tier")
fi

echo "=== klaw-fetch 시작 $(date -Iseconds) | 스냅샷=$snap | rps=$rps | workers=$workers | tier=$tier ==="
exec "${cmd[@]}"

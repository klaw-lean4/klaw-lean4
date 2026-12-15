#!/usr/bin/env bash
# law.go.kr Open API 수집 진입점 (#155, #430).
# Rust 단일 수집기(fetch_all_rs.sh -> klaw-fetch)로 위임하며 KLAW_FETCH_TARGETS 환경변수를 호환 지원합니다.
#
#   bash scripts/fetch/fetch_all.sh --oc <인증키> <스냅샷 디렉터리> [rps] [workers]
#   KLAW_OC=<인증키> bash scripts/fetch/fetch_all.sh snap/2026-12-09
#   KLAW_FETCH_TARGETS="law admrul ordin" bash scripts/fetch/fetch_all.sh --oc <인증키> snap/$(date +%F)
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
has_targets_flag="false"
for arg in "$@"; do
  case "$arg" in
    --targets|--targets=*|--tier|--tier=*) has_targets_flag="true" ;;
    -h|--help) exec bash "$here/fetch_all_rs.sh" --help ;;
  esac
done

extra=()
if [ "$has_targets_flag" = "false" ] && [ -n "${KLAW_FETCH_TARGETS:-}" ]; then
  norm_targets="$(printf '%s' "$KLAW_FETCH_TARGETS" | tr '[:space:]' ',' | tr -s ',' | sed 's/^,//;s/,$//')"
  if [ -n "$norm_targets" ]; then
    extra+=(--targets "$norm_targets")
  fi
fi

exec bash "$here/fetch_all_rs.sh" ${extra[@]+"${extra[@]}"} "$@"

#!/usr/bin/env bash
# law.go.kr Open API 전체 수집 (#155). 이미 받은 파일은 건너뛰므로 끊겨도 다시 돌리면 이어받습니다.
#
#   bash scripts/fetch/fetch_all.sh --oc <인증키> <스냅샷 디렉터리> [rps] [workers]
#   KLAW_OC=<인증키> bash scripts/fetch/fetch_all.sh snap/2026-12-09
#
# 인증키는 https://open.law.go.kr 에서 각자 신청합니다. 셸 기록에 남기기 싫으면 환경변수를 씁니다.
# 전체 원문은 약 26GB이고, 기본 속도(초당 4건)로 처음 받으면 하루 넘게 걸립니다.
# 대상을 줄이려면 KLAW_FETCH_TARGETS="law admrul ordin" 처럼 고릅니다.
set -uo pipefail

oc="${KLAW_OC:-${LAW_OC:-}}"
args=()
while [ $# -gt 0 ]; do
  case "$1" in
    --oc) [ $# -ge 2 ] || { echo "--oc 뒤에 인증키가 없습니다" >&2; exit 2; }; oc="$2"; shift 2 ;;
    --oc=*) oc="${1#--oc=}"; shift ;;
    -h|--help) sed -n 2,9p "$0"; exit 0 ;;
    *) args+=("$1"); shift ;;
  esac
done
[ -n "$oc" ] || { echo "인증키가 없습니다: --oc <키> 또는 KLAW_OC (https://open.law.go.kr)" >&2; exit 1; }
[ "${#args[@]}" -ge 1 ] || { echo "스냅샷 디렉터리를 주세요 (예: snap/$(date +%F))" >&2; exit 2; }
snap="${args[0]}"
rps="${args[1]:-4.0}"
workers="${args[2]:-4}"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
export KLAW_OC="$oc"   # 자식 프로세스에 인자 대신 환경변수로 넘겨 ps 에 키가 보이지 않게

# 순서와 대략의 건수(2026-12 기준). licbyl 은 목록만 받습니다.
targets="${KLAW_FETCH_TARGETS:-law licbyl trty expc admrul detc ordin decc prec}"
echo "=== 수집 시작 $(date -Iseconds) | 스냅샷=$snap | rps=$rps | workers=$workers | 대상=$targets ==="
rc=0
for t in $targets; do
  extra=()
  [ "$t" = licbyl ] && extra=(--list-only)
  python3 "$here/fetch_law.py" --target "$t" --snapshot "$snap" --rps "$rps" --workers "$workers" "${extra[@]}" || rc=1
done
echo "=== 수집 끝 $(date -Iseconds) (rc=$rc) ==="
echo "확인: python3 scripts/snapshot_manifest.py verify $snap data/snapshots/<릴리스 데이터 날짜>.json"
exit "$rc"

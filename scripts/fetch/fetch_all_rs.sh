#!/usr/bin/env bash
# law.go.kr OpenAPI 전체 스냅샷 수집기 (Rust: klaw-fetch, 93개 타깃 + 국세법령정보시스템 통합).
# 이미 받은 파일·목록 페이지는 건너뛰며, --reuse-from 으로 이전 스냅샷의 무변경 본문을 하드링크 재사용합니다.
# 국세법령정보시스템 본문은 기본으로 함께 받습니다. 빼려면 --no-nts 를 주세요.
#
#   bash scripts/fetch/fetch_all_rs.sh --oc <인증키> <스냅샷 디렉터리> [rps] [workers]
#   KLAW_OC=<인증키> bash scripts/fetch/fetch_all_rs.sh --reuse-from snap/prev snap/$(date +%F)
#   KLAW_OC=<인증키> bash scripts/fetch/fetch_all_rs.sh --tier core snap/$(date +%F) 4 4
#
# 옵션은 스냅샷 디렉터리 앞에 둡니다. 모르는 옵션, 중복 옵션, 빈 값, 서로 충돌하는
# 옵션 조합은 수집 시작 전에 사용법 오류(종료 코드 2)로 거부합니다.
# 인증키는 https://open.law.go.kr 에서 발급받습니다. 셸 기록에 남기지 않으려면 KLAW_OC 환경변수나 --oc-file 을 쓰세요.
set -euo pipefail

# 심볼릭 링크로 실행해도 실제 스크립트 위치를 기준으로 저장소 루트를 잡는다.
script_src="${BASH_SOURCE[0]}"
while [ -L "$script_src" ]; do
  script_dir="$(cd "$(dirname "$script_src")" && pwd -P)"
  script_src="$(readlink "$script_src")"
  case "$script_src" in
    /*) ;;
    *) script_src="$script_dir/$script_src" ;;
  esac
done
here="$(cd "$(dirname "$script_src")" && pwd -P)"
repo_root="$(cd "$here/../.." && pwd -P)"

usage_error() {
  printf '사용법 오류: %s\n' "$1" >&2
  echo "도움말은 --help 를 단독으로 실행하세요." >&2
  exit 2
}

if [ $# -eq 1 ]; then
  case "$1" in
    -h|--help) sed -n '2,12p' "$here/$(basename "$script_src")"; exit 0 ;;
  esac
fi

oc=""
oc_file=""
reuse_from=""
tier="all"
targets=""
base_url="https://www.law.go.kr/DRF"
include_nts="true"
nts_rps=""
nts_workers=""
nts_staging=""
nts_max_consec=""

seen=" "
tier_seen="false"
targets_seen="false"
oc_seen="false"
oc_file_seen="false"
nts_opt_seen="false"

mark_seen() {
  case "$seen" in
    *" $1 "*) usage_error "옵션을 두 번 줄 수 없습니다: $2" ;;
  esac
  seen="$seen$1 "
}

assign_value() {
  # $1=옵션 이름(-- 포함), $2=값
  mark_seen "${1#--}" "$1"
  case "$1" in
    --oc) oc="$2"; oc_seen="true" ;;
    --oc-file) oc_file="$2"; oc_file_seen="true" ;;
    --reuse-from) reuse_from="$2" ;;
    --tier) tier="$2"; tier_seen="true" ;;
    --targets) targets="$2"; targets_seen="true" ;;
    --base-url) base_url="$2" ;;
    --nts-rps) nts_rps="$2"; nts_opt_seen="true" ;;
    --nts-workers) nts_workers="$2"; nts_opt_seen="true" ;;
    --nts-staging) nts_staging="$2"; nts_opt_seen="true" ;;
    --nts-max-consecutive-fails) nts_max_consec="$2"; nts_opt_seen="true" ;;
  esac
}

args=()
end_opts="false"
positional_started="false"
while [ $# -gt 0 ]; do
  if [ "$end_opts" = "true" ]; then
    [ -n "$1" ] || usage_error "빈 위치 인자는 줄 수 없습니다"
    args+=("$1")
    [ "${#args[@]}" -le 3 ] || usage_error "위치 인자는 <스냅샷> [rps] [workers] 까지만 받습니다"
    shift
    continue
  fi
  case "$1" in
    --)
      end_opts="true"
      shift
      ;;
    -h|--help)
      usage_error "도움말(-h/--help)은 단독으로만 쓸 수 있습니다"
      ;;
    --oc|--oc-file|--reuse-from|--tier|--targets|--base-url|--nts-rps|--nts-workers|--nts-staging|--nts-max-consecutive-fails)
      [ "$positional_started" = "false" ] || usage_error "옵션은 스냅샷 디렉터리 앞에 두세요: $1"
      [ $# -ge 2 ] || usage_error "$1 뒤에 값이 없습니다"
      case "$2" in
        "") usage_error "$1 뒤에 빈 값은 줄 수 없습니다" ;;
        -*) usage_error "$1 뒤의 값이 옵션처럼 보입니다: $(printf '%q' "$2") (대시로 시작하는 값은 $1=<값> 형태를 쓰세요)" ;;
      esac
      assign_value "$1" "$2"
      shift 2
      ;;
    --oc=*|--oc-file=*|--reuse-from=*|--tier=*|--targets=*|--base-url=*|--nts-rps=*|--nts-workers=*|--nts-staging=*|--nts-max-consecutive-fails=*)
      [ "$positional_started" = "false" ] || usage_error "옵션은 스냅샷 디렉터리 앞에 두세요: ${1%%=*}"
      opt_name="${1%%=*}"
      opt_value="${1#*=}"
      [ -n "$opt_value" ] || usage_error "$opt_name 뒤에 빈 값은 줄 수 없습니다"
      assign_value "$opt_name" "$opt_value"
      shift
      ;;
    --include-nts|--no-nts)
      [ "$positional_started" = "false" ] || usage_error "옵션은 스냅샷 디렉터리 앞에 두세요: $1"
      mark_seen "nts" "--include-nts/--no-nts"
      if [ "$1" = "--include-nts" ]; then
        include_nts="true"
      else
        include_nts="false"
      fi
      shift
      ;;
    -*)
      usage_error "모르는 옵션입니다: $(printf '%q' "$1")"
      ;;
    *)
      [ -n "$1" ] || usage_error "빈 위치 인자는 줄 수 없습니다"
      args+=("$1")
      [ "${#args[@]}" -le 3 ] || usage_error "위치 인자는 <스냅샷> [rps] [workers] 까지만 받습니다"
      positional_started="true"
      shift
      ;;
  esac
done

[ "${#args[@]}" -ge 1 ] || usage_error "스냅샷 디렉터리를 주세요 (예: snap/$(date +%F))"
snap="${args[0]}"
rps="${args[1]:-4.0}"
workers="${args[2]:-4}"

is_positive_number() {
  case "$1" in
    *[!0-9.]*|""|"."|*.*.*) return 1 ;;
  esac
  case "$1" in
    *[1-9]*) return 0 ;;
    *) return 1 ;;
  esac
}

is_positive_int() {
  case "$1" in
    ""|*[!0-9]*) return 1 ;;
  esac
  case "$1" in
    *[1-9]*) return 0 ;;
    *) return 1 ;;
  esac
}

is_nonnegative_int() {
  case "$1" in
    ""|*[!0-9]*) return 1 ;;
    *) return 0 ;;
  esac
}

has_nonspace() {
  case "$1" in
    *[![:space:]]*) return 0 ;;
    *) return 1 ;;
  esac
}

is_positive_number "$rps" || usage_error "rps 는 양수여야 합니다: $(printf '%q' "$rps")"
is_positive_int "$workers" || usage_error "workers 는 양의 정수여야 합니다: $(printf '%q' "$workers")"

case "$tier" in
  existing|core|bulk|all) ;;
  *) usage_error "--tier 값은 existing|core|bulk|all 중 하나여야 합니다: $(printf '%q' "$tier")" ;;
esac
if [ "$targets_seen" = "true" ]; then
  [ "$tier_seen" = "false" ] || usage_error "--tier 와 --targets 는 함께 줄 수 없습니다"
  if [[ "$targets" =~ (^|,)[[:space:]]*(,|$) ]]; then
    usage_error "--targets 목록에 빈 항목이 있습니다: $(printf '%q' "$targets")"
  fi
fi
if [ "$include_nts" = "false" ] && [ "$nts_opt_seen" = "true" ]; then
  usage_error "--no-nts 와 --nts-* 옵션은 함께 줄 수 없습니다"
fi
if [ -n "$nts_rps" ]; then
  is_positive_number "$nts_rps" || usage_error "--nts-rps 는 양수여야 합니다: $(printf '%q' "$nts_rps")"
fi
if [ -n "$nts_workers" ]; then
  is_positive_int "$nts_workers" || usage_error "--nts-workers 는 양의 정수여야 합니다: $(printf '%q' "$nts_workers")"
fi
if [ -n "$nts_max_consec" ]; then
  is_nonnegative_int "$nts_max_consec" || usage_error "--nts-max-consecutive-fails 는 0 이상의 정수여야 합니다: $(printf '%q' "$nts_max_consec")"
fi
case "$base_url" in
  http://?*|https://?*) ;;
  *) usage_error "--base-url 은 http:// 또는 https:// 주소여야 합니다: $(printf '%q' "$base_url")" ;;
esac
case "$base_url" in
  *[[:space:]]*) usage_error "--base-url 에 공백을 넣을 수 없습니다" ;;
esac

# 인증키 출처는 하나로 확정한다. 자식에게는 고른 출처 하나만 보인다.
if [ "$oc_seen" = "true" ] && [ "$oc_file_seen" = "true" ]; then
  usage_error "--oc 와 --oc-file 은 함께 줄 수 없습니다"
fi
if [ "$oc_file_seen" = "true" ]; then
  if [ ! -f "$oc_file" ] || [ ! -r "$oc_file" ]; then
    echo "ERROR: --oc-file 을 읽을 수 있는 일반 파일로 주세요: $(printf '%q' "$oc_file")" >&2
    exit 1
  fi
  unset KLAW_OC LAW_OC
elif [ "$oc_seen" = "true" ]; then
  has_nonspace "$oc" || usage_error "--oc 값이 비어 있습니다"
  # 인자 대신 환경변수로 넘겨 ps 에 키가 노출되지 않게 한다.
  export KLAW_OC="$oc"
  unset LAW_OC
elif has_nonspace "${KLAW_OC:-}"; then
  export KLAW_OC
  unset LAW_OC
elif has_nonspace "${LAW_OC:-}"; then
  export KLAW_OC="$LAW_OC"
  unset LAW_OC
else
  echo "인증키가 없습니다: --oc <키>, --oc-file <경로>, 또는 KLAW_OC/LAW_OC 환경변수" >&2
  exit 1
fi

# 빌드 산출물 위치는 CARGO_TARGET_DIR 를 따른다(상대 경로는 현재 디렉터리 기준).
# .cargo 설정의 build.target-dir 는 래퍼가 해석하지 않으므로, 설정돼 있는데
# CARGO_TARGET_DIR 가 없으면 엉뚱한 위치의 낡은 바이너리를 실행하지 않고 거부한다.
# (같은 위치를 CARGO_TARGET_DIR 로도 지정하면 그 값을 따른다.)
# cargo 가 읽는 설정은 현재 디렉터리와 매니페스트 디렉터리의 모든 상위
# .cargo/config.toml·.cargo/config 와 $CARGO_HOME(기본 $HOME/.cargo) 아래
# 두 파일이므로, 그 전부를 검사한다. 설정을 읽지 못하면 침묵 통과하지 않는다.
check_cargo_config() {
  cargo_config="$1"
  if [ ! -e "$cargo_config" ] && [ ! -L "$cargo_config" ]; then
    return 0
  fi
  if [ ! -f "$cargo_config" ] || [ ! -r "$cargo_config" ]; then
    echo "ERROR: cargo 설정을 읽을 수 없습니다: $cargo_config" >&2
    exit 1
  fi
  grep_rc=0
  grep -Eq '^[[:space:]]*(build\.)?target-dir[[:space:]]*=' "$cargo_config" || grep_rc=$?
  case "$grep_rc" in
    0)
      echo "ERROR: $cargo_config 에 build.target-dir 가 있습니다. 래퍼가 산출물 위치를 알 수 있게 CARGO_TARGET_DIR 도 같은 위치로 지정하세요." >&2
      exit 1
      ;;
    1) ;;
    *)
      echo "ERROR: cargo 설정을 읽을 수 없습니다: $cargo_config" >&2
      exit 1
      ;;
  esac
}
if [ "${CARGO_TARGET_DIR+x}" != "x" ]; then
  for start_dir in "$PWD" "$repo_root/rust"; do
    dir="$start_dir"
    while :; do
      check_cargo_config "$dir/.cargo/config.toml"
      check_cargo_config "$dir/.cargo/config"
      [ "$dir" = "/" ] && break
      dir="$(dirname "$dir")"
    done
  done
  if [ -n "${CARGO_HOME:-}" ]; then
    cargo_home="$CARGO_HOME"
  elif [ -n "${HOME:-}" ]; then
    cargo_home="$HOME/.cargo"
  else
    cargo_home=""
  fi
  if [ -n "$cargo_home" ]; then
    check_cargo_config "$cargo_home/config.toml"
    check_cargo_config "$cargo_home/config"
  fi
fi
if [ "${CARGO_TARGET_DIR+x}" = "x" ]; then
  [ -n "$CARGO_TARGET_DIR" ] || usage_error "CARGO_TARGET_DIR 가 비어 있습니다"
  case "$CARGO_TARGET_DIR" in
    /*) target_dir="$CARGO_TARGET_DIR" ;;
    *) target_dir="$PWD/$CARGO_TARGET_DIR" ;;
  esac
else
  target_dir="$repo_root/rust/target"
fi
bin="$target_dir/release/klaw-fetch"

needs_build="false"
build_reason=""
if [ -e "$bin" ] || [ -L "$bin" ]; then
  if [ ! -f "$bin" ] || [ ! -x "$bin" ]; then
    echo "ERROR: $bin 이 일반 실행 파일이 아닙니다. 지우거나 고친 뒤 다시 실행하세요." >&2
    exit 1
  fi
  # 소스가 바이너리보다 새로우면 낡은 바이너리를 그대로 실행하지 않는다.
  for src_path in \
    "$repo_root/rust/klaw-fetch/src" \
    "$repo_root/rust/klaw-fetch/Cargo.toml" \
    "$repo_root/rust/klaw-fetch/build.rs" \
    "$repo_root/rust/Cargo.toml" \
    "$repo_root/rust/Cargo.lock" \
    "$repo_root/rust-toolchain.toml" \
    "$repo_root/rust-toolchain" \
    "$repo_root/.cargo/config.toml" \
    "$repo_root/.cargo/config" \
    "$repo_root/rust/.cargo/config.toml" \
    "$repo_root/rust/.cargo/config"
  do
    [ -e "$src_path" ] || continue
    # 읽기 오류를 삼키면 낡은 바이너리를 그대로 실행할 수 있어, find 실패는
    # "새 파일 없음"과 구분해 명시 오류로 돌린다. 새 파일 전체 목록을 메모리에
    # 담지 않게 첫 항목에서 멈춘다(-quit). 새 파일을 찾은 뒤의 탐색 오류는
    # 이미 빌드 판정이 서 있어 건너뛰어도 판정이 바뀌지 않는다.
    if ! newer="$(find "$src_path" -newer "$bin" -print -quit)"; then
      echo "ERROR: 소스 신선도를 확인할 수 없습니다(find 실패): $src_path" >&2
      exit 1
    fi
    if [ -n "$newer" ]; then
      needs_build="true"
      build_reason="소스가 바이너리보다 새로움"
      break
    fi
  done
else
  needs_build="true"
  build_reason="바이너리 없음"
fi

# RUSTFLAGS 변경은 파일 수정 시각에 드러나지 않으므로, 설정돼 있으면 cargo 의
# 지문 판정에 맡겨 매번 빌드 단계를 거친다(바뀐 게 없으면 cargo 가 건너뛴다).
if [ -n "${RUSTFLAGS:-}" ] || [ -n "${CARGO_ENCODED_RUSTFLAGS:-}" ]; then
  needs_build="true"
  build_reason="RUSTFLAGS 설정됨"
fi

if [ "$needs_build" = "true" ]; then
  if ! command -v cargo >/dev/null 2>&1; then
    echo "ERROR: $bin 을 쓸 수 없고($build_reason) cargo 도 찾을 수 없습니다." >&2
    exit 1
  fi
  echo "=== klaw-fetch 릴리즈 빌드 실행 ($build_reason) ===" >&2
  # 동시 빌드는 cargo 자체의 대상 디렉터리 잠금이 직렬화한다.
  cargo build --manifest-path "$repo_root/rust/Cargo.toml" --release -p klaw-fetch
  if [ ! -f "$bin" ] || [ ! -x "$bin" ]; then
    echo "ERROR: 빌드 뒤에도 $bin 이 없습니다. CARGO_TARGET_DIR 설정을 확인하세요." >&2
    exit 1
  fi
fi

cmd=("$bin" --snapshot "$snap" --base-url "$base_url" --rps "$rps" --workers "$workers")
if [ "$oc_file_seen" = "true" ]; then
  cmd+=(--oc-file "$oc_file")
fi
[ -n "$reuse_from" ] && cmd+=(--reuse-from "$reuse_from")
if [ "$include_nts" = "true" ]; then
  cmd+=(--include-nts)
  [ -n "$nts_rps" ] && cmd+=(--nts-rps "$nts_rps")
  [ -n "$nts_workers" ] && cmd+=(--nts-workers "$nts_workers")
  [ -n "$nts_staging" ] && cmd+=(--nts-staging "$nts_staging")
  [ -n "$nts_max_consec" ] && cmd+=(--nts-max-consecutive-fails "$nts_max_consec")
fi
if [ "$targets_seen" = "true" ]; then
  cmd+=(--targets "$targets")
  # 개행 등이 든 값으로 가짜 로그 줄을 만들 수 없게 %q 로 찍는다(스냅샷과 같은 방식).
  scope="targets=$(printf '%q' "$targets")"
else
  cmd+=(--tier "$tier")
  scope="tier=$(printf '%q' "$tier")"
fi

printf '=== klaw-fetch 시작 %s | 스냅샷=%q | rps=%s | workers=%s | %s | include_nts=%s ===\n' \
  "$(date -Iseconds)" "$snap" "$rps" "$workers" "$scope" "$include_nts"
exec "${cmd[@]}"

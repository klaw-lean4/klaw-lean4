#!/usr/bin/env bash
# klaw-lean4 설치 (리눅스, Rust + Lean 단일 스택, #155, #366). 사용자 elan·rustup 에만 설치하고 시스템은 바꾸지 않습니다.
#
#   bash scripts/install.sh            의존성 + Rust·Lean 빌드
#   bash scripts/install.sh --check    위에 더해 scripts/check.sh 실행 (마지막 줄 CHECK OK)
#   bash scripts/install.sh --deps-only | --no-deps
#
# 필요한 것: gcc, jq, git, curl(elan·rustup 이 없을 때), tar.
# 환경변수: ELAN_HOME(기본 ~/.elan), RUSTUP_HOME(기본 ~/.rustup), CARGO_HOME(기본 ~/.cargo)
set -euo pipefail

deps=1 build=1 check=0
opt_deps_only=0 opt_no_deps=0
for a in "$@"; do
  case "$a" in
    --deps-only) build=0; opt_deps_only=1 ;;
    --no-deps) deps=0; opt_no_deps=1 ;;
    --check) check=1 ;;
    -h|--help) sed -n 2,10p "$0"; exit 0 ;;
    *) echo "알 수 없는 인자: $a" >&2; exit 2 ;;
  esac
done
if [ "$opt_deps_only" = 1 ] && [ "$opt_no_deps" = 1 ]; then
  echo "오류: --deps-only 와 --no-deps 는 함께 쓸 수 없습니다" >&2
  exit 2
fi
if [ "$opt_deps_only" = 1 ] && [ "$check" = 1 ]; then
  echo "오류: --deps-only 와 --check 는 함께 쓸 수 없습니다 (빌드 없이 검사할 수 없음)" >&2
  exit 2
fi

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root"
export ELAN_HOME=${ELAN_HOME:-$HOME/.elan}
export RUSTUP_HOME=${RUSTUP_HOME:-$HOME/.rustup}
export CARGO_HOME=${CARGO_HOME:-$HOME/.cargo}
export PATH="$CARGO_HOME/bin:$ELAN_HOME/bin:$PATH"

say() { printf '== %s\n' "$*"; }
die() { printf '설치 실패: %s\n' "$*" >&2; exit 1; }

# 내려받은 설치 스크립트·자산 임시 파일/디렉터리는 오류·신호에서도 남기지 않는다 (#917).
tmp=""
elan_dir=""
cleanup_install_tmp() {
  local st=$?
  if [ -n "$tmp" ]; then
    if ! rm -f -- "$tmp"; then
      echo "설치 실패: 임시 파일 삭제 실패: $tmp" >&2
      [ "$st" -eq 0 ] && st=1
    fi
  fi
  if [ -n "$elan_dir" ]; then
    if ! rm -rf -- "$elan_dir"; then
      echo "설치 실패: 임시 디렉터리 삭제 실패: $elan_dir" >&2
      [ "$st" -eq 0 ] && st=1
    fi
  fi
  exit "$st"
}
trap cleanup_install_tmp EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP

[ "$(uname -s)" = Linux ] || die "이 판은 리눅스만 지원합니다 (지금: $(uname -s))"

toolchains() {
  local f
  for f in lean/lean-toolchain pilot/lean-toolchain; do
    [ -f "$f" ] && sed -e 's/^[^:]*://' -e 's/[[:space:]]//g' "$f"
  done | awk 'NF' | sort -u
}

# 설치 스크립트·설치 자산 고정판 (#921). 가변 브랜치(master)나 최신(latest)을 검증 없이 실행하지 않는다.
# 올릴 때는 버전과 SHA-256 을 함께 바꾼다.
ELAN_VERSION="v4.5.0"
ELAN_SHA256_X86_64="797beeb1244d07a6887942f85b32b5c03339c5a69adbb24ffa6ca747eb6bd5e4"
ELAN_SHA256_AARCH64="bcbd317af7c5b6a14c55cbaa601045f4bd2513ec36ae38cc0764bd894e270695"
RUSTUP_SCRIPT_URL="https://sh.rustup.rs"
RUSTUP_SCRIPT_SHA256="ebecdaf415e016c8f33721c5f8fddcd6bfb50e35a571113ff581baa9de4283a1"
RUSTUP_VERSION="1.29.4"

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | awk '{print $1}'
  else
    return 1
  fi
}

verify_sha256() {
  local file=$1 expected=$2 label=$3 actual
  actual=$(sha256_of "$file") || die "SHA-256 도구(sha256sum·shasum)가 없어 $label 무결성을 확인할 수 없습니다"
  [ -n "$actual" ] || die "$label 의 SHA-256 을 계산하지 못했습니다"
  [ "$actual" = "$expected" ] || die "$label 의 SHA-256 이 다릅니다 (기대 $expected, 실제 $actual). 내려받은 파일을 실행하지 않았습니다"
}

if [ "$deps" = 1 ]; then
  say "필요한 도구 확인"
  command -v gcc >/dev/null || die "gcc 가 없습니다 (Rust 링크에 필요합니다)"
  command -v jq >/dev/null || die "jq 가 없습니다 (scripts/check.sh 검사에 필요합니다)"

  say "Rust 툴체인 (rustup: $RUSTUP_HOME)"
  if ! command -v cargo >/dev/null; then
    command -v curl >/dev/null || die "cargo 가 없고 받을 curl 도 없습니다"
    tmp=$(mktemp) || die "임시 파일 생성 실패"
    [ -n "$tmp" ] && [ -f "$tmp" ] || die "mktemp 가 빈 경로를 냄"
    curl -sSf --connect-timeout 10 --max-time 120 "$RUSTUP_SCRIPT_URL" -o "$tmp" \
      || die "rustup 설치 스크립트 내려받기 실패"
    verify_sha256 "$tmp" "$RUSTUP_SCRIPT_SHA256" "rustup 설치 스크립트" || exit 1
    RUSTUP_VERSION="$RUSTUP_VERSION" sh "$tmp" -y --profile minimal --no-modify-path
    rm -f -- "$tmp" || die "임시 파일 삭제 실패: $tmp"
    tmp=""
  fi

  say "Lean 툴체인 (elan: $ELAN_HOME)"
  if ! command -v elan >/dev/null; then
    command -v curl >/dev/null || die "elan 이 없고 받을 curl 도 없습니다"
    case "$(uname -m)" in
      x86_64|amd64) elan_arch="x86_64-unknown-linux-gnu"; elan_sha="$ELAN_SHA256_X86_64" ;;
      aarch64|arm64) elan_arch="aarch64-unknown-linux-gnu"; elan_sha="$ELAN_SHA256_AARCH64" ;;
      *) die "elan 고정 자산이 없는 아키텍처입니다: $(uname -m)" ;;
    esac
    tmp=$(mktemp) || die "임시 파일 생성 실패"
    [ -n "$tmp" ] && [ -f "$tmp" ] || die "mktemp 가 빈 경로를 냄"
    curl -sSfL --connect-timeout 10 --max-time 120 \
      "https://github.com/leanprover/elan/releases/download/$ELAN_VERSION/elan-$elan_arch.tar.gz" -o "$tmp" \
      || die "elan $ELAN_VERSION 자산 내려받기 실패"
    verify_sha256 "$tmp" "$elan_sha" "elan $ELAN_VERSION ($elan_arch)" || exit 1
    elan_dir=$(mktemp -d) || die "임시 디렉터리 생성 실패"
    [ -n "$elan_dir" ] && [ -d "$elan_dir" ] || die "mktemp -d 가 빈 경로를 냄"
    tar -xzf "$tmp" -C "$elan_dir" || die "elan 압축을 풀지 못했습니다"
    rm -f -- "$tmp" || die "임시 파일 삭제 실패: $tmp"
    tmp=""
    [ -f "$elan_dir/elan-init" ] || die "elan-init 실행 파일이 없습니다"
    chmod u+x "$elan_dir/elan-init" || die "elan-init 에 실행 권한을 주지 못했습니다"
    "$elan_dir/elan-init" -y --default-toolchain none --no-modify-path
    rm -rf -- "$elan_dir" || die "임시 디렉터리 삭제 실패: $elan_dir"
    elan_dir=""
  fi
  # 이미 깔린 툴체인도 확인 없이 받아들이지 않는다 (#921). rust-toolchain.toml 은 루트에 있다.
  want_rust="$(sed -n 's/^[[:space:]]*channel[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' rust-toolchain.toml 2>/dev/null | head -1)"
  if [ -n "$want_rust" ]; then
    have_rust="$(rustc --version 2>/dev/null | awk '{print $2}')"
    if [ "$have_rust" != "$want_rust" ] && command -v rustup >/dev/null 2>&1; then
      rustup_args=("$want_rust")
      for c in $(sed -n 's/^[[:space:]]*components[[:space:]]*=[[:space:]]*\[\([^]]*\)\].*/\1/p' rust-toolchain.toml | tr -d '"' | tr ',' ' '); do
        rustup_args+=("--component" "$c")
      done
      rustup toolchain install "${rustup_args[@]}" || die "Rust 툴체인 $want_rust 설치 실패"
      have_rust="$(rustc --version 2>/dev/null | awk '{print $2}')"
    fi
    [ "$have_rust" = "$want_rust" ] || die "rustc 판(${have_rust:-없음})이 rust-toolchain.toml 채널($want_rust)과 다릅니다. rustup toolchain install $want_rust 후 다시 실행하세요"
  fi
  mapfile -t lean_toolchains < <(toolchains)
  if [ "${#lean_toolchains[@]}" -eq 0 ]; then
    die "lean-toolchain 파일을 찾지 못했거나 툴체인 버전이 비어 있습니다 (lean/lean-toolchain, pilot/lean-toolchain)"
  fi
  for t in "${lean_toolchains[@]}"; do elan toolchain install "$t"; done
fi

if [ "$build" = 1 ]; then
  command -v cargo >/dev/null || die "cargo 가 없습니다. --no-deps 없이 다시 실행하세요"
  say "Rust 워크스페이스 릴리스 빌드"
  cargo build --locked --workspace --release
  say "Lean 커널 빌드"
  (cd lean && lake build)
  (cd pilot && lake build)
fi

if [ "$check" = 1 ]; then
  say "scripts/check.sh"
  bash scripts/check.sh
fi
say "설치 끝 ($(cat VERSION 2>/dev/null || echo '?'))"

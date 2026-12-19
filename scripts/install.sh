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

# 내려받은 설치 스크립트 임시 파일은 오류·신호에서도 남기지 않는다 (#917).
tmp=""
cleanup_install_tmp() {
  local st=$?
  if [ -n "$tmp" ]; then
    if ! rm -f -- "$tmp"; then
      echo "설치 실패: 임시 파일 삭제 실패: $tmp" >&2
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

if [ "$deps" = 1 ]; then
  say "필요한 도구 확인"
  command -v gcc >/dev/null || die "gcc 가 없습니다 (Rust 링크에 필요합니다)"
  command -v jq >/dev/null || die "jq 가 없습니다 (scripts/check.sh 검사에 필요합니다)"

  say "Rust 툴체인 (rustup: $RUSTUP_HOME)"
  if ! command -v cargo >/dev/null; then
    command -v curl >/dev/null || die "cargo 가 없고 받을 curl 도 없습니다"
    tmp=$(mktemp) || die "임시 파일 생성 실패"
    [ -n "$tmp" ] && [ -f "$tmp" ] || die "mktemp 가 빈 경로를 냄"
    curl -sSf --connect-timeout 10 --max-time 120 https://sh.rustup.rs -o "$tmp" \
      || die "rustup 설치 스크립트 내려받기 실패"
    sh "$tmp" -y --profile minimal --no-modify-path
    rm -f -- "$tmp" || die "임시 파일 삭제 실패: $tmp"
    tmp=""
  fi

  say "Lean 툴체인 (elan: $ELAN_HOME)"
  if ! command -v elan >/dev/null; then
    command -v curl >/dev/null || die "elan 이 없고 받을 curl 도 없습니다"
    tmp=$(mktemp) || die "임시 파일 생성 실패"
    [ -n "$tmp" ] && [ -f "$tmp" ] || die "mktemp 가 빈 경로를 냄"
    curl -sSfL --connect-timeout 10 --max-time 120 \
      https://raw.githubusercontent.com/leanprover/elan/master/elan-init.sh -o "$tmp" \
      || die "elan 설치 스크립트 내려받기 실패"
    sh "$tmp" -y --default-toolchain none --no-modify-path
    rm -f -- "$tmp" || die "임시 파일 삭제 실패: $tmp"
    tmp=""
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

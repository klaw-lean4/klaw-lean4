#!/usr/bin/env bash
# klaw-lean4 빠른 시작: 클론 후 코드 빌드·테스트를 최소 단계로 성공시킨다.
#
#   bash scripts/bootstrap.sh            전제 조건 검사 + Rust 빌드 + 빠른 테스트
#   bash scripts/bootstrap.sh --full     위 + Lean 빌드 + scripts/check.sh 전체 게이트
#   bash scripts/bootstrap.sh --deps     위(기본) + repos.lock.json 고정 바이너리 설치
#   bash scripts/bootstrap.sh --check-only   전제 조건만 검사하고 종료
#
# 코퍼스(법령 원본·스냅샷·빌드 산출물)는 비공개이며 이 스크립트와 공개
# 빌드 범위 밖이다. 이 스크립트는 코드 빌드·단위 테스트·골든 케이스만 다룬다.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

mode="quick"
for a in "$@"; do
  case "$a" in
    --full) mode="full" ;;
    --deps) mode="deps" ;;
    --check-only) mode="check" ;;
    -h|--help) sed -n '2,11p' "$0"; exit 0 ;;
    *) echo "알 수 없는 인자: $a (--full|--deps|--check-only)" >&2; exit 2 ;;
  esac
done

say() { printf '== %s\n' "$*"; }
fail=0
need() { # $1=명령 $2=설치 안내
  if command -v "$1" >/dev/null 2>&1; then
    printf '  ok   %s (%s)\n' "$1" "$("$1" --version 2>/dev/null | head -1)"
  else
    printf '  없음 %s — %s\n' "$1" "$2" >&2
    fail=1
  fi
}

os="$(uname -s)"
say "전제 조건 검사 ($os)"
case "$os" in
  Linux)
    hint="패키지 관리자 설치 예: sudo apt install git gcc jq curl"
    ;;
  Darwin)
    hint="Homebrew 설치 예: brew install git jq (gcc는 Xcode Command Line Tools)"
    ;;
  *)
    echo "지원하지 않는 OS입니다: $os" >&2
    echo "Windows에서는 WSL2(Ubuntu) 안에서 실행하세요. 자세한 안내는 README 빠른 시작을 보세요." >&2
    exit 1
    ;;
esac
need git "$hint"
need gcc "$hint"
need jq "$hint"
need curl "$hint"
need python3 "$hint"

# Rust: rust-toolchain.toml 채널과 일치해야 한다. rustup이 있으면 자동 설치된다.
want_rust="$(sed -n 's/^[[:space:]]*channel[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' rust-toolchain.toml 2>/dev/null | head -1)"
if command -v cargo >/dev/null 2>&1; then
  have_rust="$(rustc --version 2>/dev/null | awk '{print $2}')"
  if [ -n "$want_rust" ] && [ "$have_rust" != "$want_rust" ]; then
    if command -v rustup >/dev/null 2>&1; then
      say "Rust 툴체인 $want_rust 설치 (rustup)"
      rustup toolchain install "$want_rust" --component rustfmt --component clippy
    else
      echo "  rustc 판($have_rust)이 rust-toolchain.toml 채널($want_rust)과 다릅니다." >&2
      echo "  rustup 설치: https://rustup.rs 후 다시 실행하세요." >&2
      fail=1
    fi
  else
    printf '  ok   cargo (rustc %s)\n' "$have_rust"
  fi
else
  echo "  없음 cargo — rustup 설치: https://rustup.rs 후 다시 실행하세요." >&2
  echo "       (Linux에서는 bash scripts/install.sh 가 고정판 해시 검증 후 자동 설치합니다)" >&2
  fail=1
fi

if [ "$mode" = "full" ]; then
  want_lean="$(sed -e 's/^[^:]*://' -e 's/[[:space:]]//g' lean/lean-toolchain 2>/dev/null | head -1)"
  if command -v lake >/dev/null 2>&1; then
    printf '  ok   lake (Lean %s)\n' "$want_lean"
  else
    echo "  없음 lake — elan 설치: https://github.com/leanprover/elan 후 다시 실행하세요." >&2
    echo "       (Linux에서는 bash scripts/install.sh 가 고정판 해시 검증 후 자동 설치합니다)" >&2
    fail=1
  fi
fi

if [ "$fail" -ne 0 ]; then
  echo "전제 조건이 부족합니다. 위 안내대로 설치한 뒤 다시 실행하세요." >&2
  exit 1
fi
[ "$mode" = "check" ] && { say "전제 조건 검사 통과"; exit 0; }

say "Rust 워크스페이스 빌드 (cargo build --locked --workspace)"
cargo build --locked --workspace

say "빠른 테스트 (cargo test --locked --workspace)"
cargo test --locked --workspace

if [ "$mode" = "deps" ]; then
  say "고정 바이너리 설치 (repos.lock.json)"
  bash scripts/install-deps.sh
  echo "설치 위치: $ROOT/.klaw-bin/bin"
  echo "PATH 추가: export PATH=\"$ROOT/.klaw-bin/bin:\$PATH\""
fi

if [ "$mode" = "full" ]; then
  say "Lean 커널 빌드"
  (cd lean && lake build)
  (cd pilot && lake build)
  say "전체 게이트 (scripts/check.sh)"
  bash scripts/check.sh
fi

say "빠른 시작 완료"
echo "다음 단계: docs/DEVELOPER.md 개발자 가이드, CONTRIBUTING.md 기여 안내"
echo "코퍼스(법령 원본·스냅샷·빌드 산출물)는 비공개이며 공개 빌드 범위 밖입니다."

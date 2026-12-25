#!/usr/bin/env bash
# klaw-lean4 빠른 시작: 클론 후 코드 빌드·테스트를 최소 단계로 성공시킨다.
#
#   bash scripts/bootstrap.sh            전제 조건 검사 + Rust 빌드 + 빠른 테스트
#   bash scripts/bootstrap.sh --full     위 + Lean 빌드 + scripts/check.sh 전체 게이트
#   bash scripts/bootstrap.sh --deps     위(기본) + repos.lock.json 고정 바이너리 설치
#   bash scripts/bootstrap.sh --check-only   전제 조건만 검사하고 종료
#   모드 플래그(--full/--deps/--check-only)는 하나만 지정할 수 있다.
#   둘 이상 함께 주면 종료 코드 2로 거부한다 (조용한 덮어쓰기 없음).
# 코퍼스(법령 원본·스냅샷·빌드 산출물)는 비공개이며 이 스크립트와 공개
# 빌드 범위 밖이다. 이 스크립트는 코드 빌드·단위 테스트·골든 케이스만 다룬다.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

mode=""
set_mode() { # $1=모드 이름 $2=플래그
  if [ -n "$mode" ] && [ "$mode" != "$1" ]; then
    echo "오류: 모드 플래그는 하나만 지정할 수 있습니다 ($2 를 이미 지정한 모드와 함께 쓸 수 없음)" >&2
    echo "사용법: bash scripts/bootstrap.sh [--full|--deps|--check-only]" >&2
    exit 2
  fi
  mode="$1"
}
for a in "$@"; do
  case "$a" in
    --full) set_mode full --full ;;
    --deps) set_mode deps --deps ;;
    --check-only) set_mode check --check-only ;;
    -h|--help)
      # 헤더 주석 블록만 출력한다. 줄 번호에 결합하지 않아 주석이 늘거나 줄어도
      # 내부 코드가 새거나 사용법이 잘리지 않는다.
      awk 'NR == 1 && /^#!/ { next } /^#/ { sub(/^#/, ""); sub(/^ /, ""); print; next } { exit }' "$ROOT/scripts/bootstrap.sh"
      exit 0 ;;
    *) echo "알 수 없는 인자: $a (--full|--deps|--check-only)" >&2; exit 2 ;;
  esac
done
[ -n "$mode" ] || mode="quick"

say() { printf '== %s\n' "$*"; }
fail=0
need() { # $1=명령 $2=설치 안내
  if command -v "$1" >/dev/null 2>&1; then
    printf '  ok   %s (%s)\n' "$1" "$("$1" --version 2>/dev/null | awk '!/Configured with/ { print; exit }')"
  else
    printf '  없음 %s — %s\n' "$1" "$2" >&2
    fail=1
  fi
}

os="$(uname -s)"
say "전제 조건 검사 ($os)"
case "$os" in
  Linux)
    hint="패키지 관리자 설치 예: sudo apt install git gcc jq curl python3"
    ;;
  Darwin)
    hint="Homebrew 설치 예: brew install git jq curl python3 (gcc는 Xcode Command Line Tools)"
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
want_rust="$({ sed -n 's/^[[:space:]]*channel[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' rust-toolchain.toml 2>/dev/null || true; } | head -1)"
if [ -z "$want_rust" ]; then
  # 채널을 읽지 못하면 아래 비교가 통째로 건너뛰어 침묵 통과한다 (INV-03).
  echo "  rust-toolchain.toml 에서 Rust 채널을 읽을 수 없습니다 (파일 누락·읽기 실패·channel 항목 없음)." >&2
  fail=1
fi
if command -v cargo >/dev/null 2>&1; then
  # rustc --version 이 실패해도(rustup 프록시+미설치 툴체인 등) pipefail 로
  # 조용히 죽지 않고 아래 설치·안내 분기로 들어가야 한다.
  have_rust="$({ rustc --version 2>/dev/null || true; } | awk '{print $2}')"
  if [ -z "$want_rust" ]; then
    : # 위에서 실패로 표시했다. 빈 rustc 로 통과한 것처럼 보이지 않게 한다.
  elif [ "$have_rust" != "$want_rust" ]; then
    if command -v rustup >/dev/null 2>&1; then
      say "Rust 툴체인 $want_rust 설치 (rustup)"
      rustup toolchain install "$want_rust" --component rustfmt --component clippy
      # 설치 명령이 0으로 끝나도 실제 rustc 가 그 채널을 보고하지 못하면 통과시키지 않는다.
      have_rust="$({ rustc --version 2>/dev/null || true; } | awk '{print $2}')"
      if [ "$have_rust" != "$want_rust" ]; then
        echo "  rustup 설치 후에도 rustc 판(${have_rust:-확인 불가})이 rust-toolchain.toml 채널($want_rust)과 맞지 않습니다." >&2
        fail=1
      else
        printf '  ok   cargo (rustc %s)\n' "$have_rust"
      fi
    else
      if [ -n "$have_rust" ]; then
        echo "  rustc 판($have_rust)이 rust-toolchain.toml 채널($want_rust)과 다릅니다." >&2
      else
        echo "  rustc 판을 확인할 수 없습니다 (rustc --version 실패). rust-toolchain.toml 채널($want_rust)이 필요합니다." >&2
      fi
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
  want_lean="$({ sed -e 's/^[^:]*://' -e 's/[[:space:]]//g' lean/lean-toolchain 2>/dev/null || true; } | head -1)"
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

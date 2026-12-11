#!/usr/bin/env bash
# klaw-lean4 설치 (리눅스, #155). 저장소 안 .venv 와 사용자 elan 에만 설치하고 시스템은 바꾸지 않습니다.
#
#   bash scripts/install.sh            의존성 + 커널 빌드
#   bash scripts/install.sh --check    위에 더해 scripts/check.sh 실행 (마지막 줄 CHECK OK)
#   bash scripts/install.sh --deps-only | --no-deps
#
# 필요한 것: Python 3.11+ (venv 모듈, 헤더), gcc, curl(elan 이 없을 때), tar.
# 환경변수: KLAW_PYTHON(기본 python3), ELAN_HOME(기본 ~/.elan), KLAW_VENV(기본 <저장소>/.venv)
set -euo pipefail

deps=1 build=1 check=0
for a in "$@"; do
  case "$a" in
    --deps-only) build=0 ;;
    --no-deps) deps=0 ;;
    --check) check=1 ;;
    -h|--help) sed -n 2,10p "$0"; exit 0 ;;
    *) echo "알 수 없는 인자: $a" >&2; exit 2 ;;
  esac
done

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root"
py=${KLAW_PYTHON:-python3}
export ELAN_HOME=${ELAN_HOME:-$HOME/.elan}
venv=${KLAW_VENV:-$root/.venv}
export PATH="$venv/bin:$ELAN_HOME/bin:$PATH"

say() { printf '== %s\n' "$*"; }
die() { printf '설치 실패: %s\n' "$*" >&2; exit 1; }

[ "$(uname -s)" = Linux ] || die "이 판은 리눅스만 지원합니다 (지금: $(uname -s))"

toolchains() {
  local f
  for f in lean/lean-toolchain pilot/lean-toolchain; do
    [ -f "$f" ] && sed -e 's/^[^:]*://' -e 's/[[:space:]]//g' "$f"
  done | sort -u
}

if [ "$deps" = 1 ]; then
  say "필요한 도구 확인"
  command -v "$py" >/dev/null || die "$py 가 없습니다"
  "$py" -c 'import sys; sys.exit(0 if sys.version_info >= (3, 11) else 1)' \
    || die "Python 3.11 이상이 필요합니다 (지금: $("$py" -V 2>&1))"
  "$py" -c 'import venv, ensurepip' 2>/dev/null || die "Python venv 모듈이 없습니다 (Debian/Ubuntu: python3-venv)"
  "$py" -c 'import os, sysconfig, sys; sys.exit(0 if os.path.exists(os.path.join(sysconfig.get_path("include"), "Python.h")) else 1)' \
    || die "Python 헤더(Python.h)가 없습니다 (Debian/Ubuntu: python3-dev)"
  command -v gcc >/dev/null || die "gcc 가 없습니다 (문장층 C 가속 모듈을 빌드합니다)"

  say "Lean 툴체인 (elan: $ELAN_HOME)"
  if ! command -v elan >/dev/null; then
    command -v curl >/dev/null || die "elan 이 없고 받을 curl 도 없습니다"
    tmp=$(mktemp)
    curl -sSfL https://raw.githubusercontent.com/leanprover/elan/master/elan-init.sh -o "$tmp"
    sh "$tmp" -y --default-toolchain none --no-modify-path
    rm -f "$tmp"
  fi
  for t in $(toolchains); do elan toolchain install "$t"; done

  say "Python 가상환경 ($venv)"
  [ -x "$venv/bin/python" ] || "$py" -m venv "$venv"
  "$venv/bin/python" -m pip install --quiet --disable-pip-version-check --no-cache-dir -r requirements.lock
fi

if [ "$build" = 1 ]; then
  [ -x "$venv/bin/python" ] || die "가상환경이 없습니다. --no-deps 없이 다시 실행하세요"
  say "문장층 C 가속 모듈"
  if (cd ksem && "$venv/bin/python" -c 'import ksem, sys; sys.exit(0 if ksem._C_FAST else 1)'); then
    echo "C 가속 모듈 사용"
  else
    echo "경고: C 가속 모듈을 만들지 못해 순수 Python 경로로 돕니다(결과는 같고 느립니다)" >&2
  fi
  say "Lean 커널 빌드"
  (cd lean && lake build)
  (cd pilot && lake build)
fi

if [ "$check" = 1 ]; then
  say "scripts/check.sh"
  bash scripts/check.sh
fi
say "설치 끝 ($(cat VERSION 2>/dev/null || echo '?'))"

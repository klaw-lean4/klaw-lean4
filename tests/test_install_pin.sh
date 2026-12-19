#!/usr/bin/env bash
# scripts/install.sh 의 설치 스크립트·자산 고정과 SHA-256 검증 시험 (#921).
#
# 가짜 curl·sh·elf 등으로 네트워크 없이 확인한다.
#   1. SHA-256 이 다르면 내려받은 스크립트를 실행하지 않고 실패한다 (양성: 결함 탐지).
#   2. SHA-256 이 맞으면(사본의 기대값을 가짜 내용 해시로 바꿈) 설치를 계속한다 (음성 대조).
#   3. elan 자산의 SHA-256 이 다르면 elan-init 을 실행하지 않고 실패한다.
#   4. elan 은 master 브랜치 스크립트가 아니라 고정 릴리스 자산 URL 을 받는다.
set -uo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
repo_src="$(cd "$here/.." && pwd -P)"
work="$(mktemp -d)" || { echo "FAIL mktemp 실패" >&2; exit 1; }
[ -n "$work" ] && [ -d "$work" ] || { echo "FAIL mktemp 가 빈 경로를 냄" >&2; exit 1; }
trap 'rm -rf "$work"' EXIT

failures=0
pass() { printf 'ok - %s\n' "$1"; }
fail() { printf 'FAIL - %s\n' "$1" >&2; failures=$((failures + 1)); }

# sha256sum 이 없는 환경(macOS 등)에서도 시험이 돌도록 shasum 을 함께 지원한다.
sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | awk '{print $1}'
  else
    return 1
  fi
}

# 가짜 저장소 사본 (scripts/install.sh 가 읽는 파일만).
make_repo() {
  local dest=$1
  rm -rf "$dest"
  mkdir -p "$dest/scripts" "$dest/lean" "$dest/pilot"
  cp "$repo_src/scripts/install.sh" "$dest/scripts/install.sh"
  cp "$repo_src/rust-toolchain.toml" "$dest/rust-toolchain.toml"
  cp "$repo_src/lean/lean-toolchain" "$dest/lean/lean-toolchain"
  cp "$repo_src/pilot/lean-toolchain" "$dest/pilot/lean-toolchain"
  printf '0.1.0\n' > "$dest/VERSION"
}

# 가짜 실행 파일과 가짜 내려받기 내용.
setup_fakes() {
  local dir=$1
  rm -rf "$dir"
  mkdir -p "$dir/fakebin" "$dir/home" "$dir/sysbin"
  # 실제 cargo·rustup 이 /usr/bin 에 있는 개발 서버에서도 rustup 설치 경로를
  # 시험할 수 있도록, 두 명령만 뺀 시스템 도구 심볼릭 링크 묶음을 만든다.
  local tool name
  for tool in /usr/bin/* /bin/*; do
    name=${tool##*/}
    case "$name" in cargo|rustup) continue ;; esac
    [ -e "$dir/sysbin/$name" ] || ln -s "$tool" "$dir/sysbin/$name"
  done
  printf '#!/usr/bin/env bash\nexit 0\n' > "$dir/fakebin/gcc"
  printf '#!/usr/bin/env bash\nexit 0\n' > "$dir/fakebin/jq"
  cat > "$dir/fakebin/rustc" <<'EOS'
#!/usr/bin/env bash
echo "rustc 1.100.1 (20ddd0171 2026-11-25)"
EOS
  cat > "$dir/fakebin/sh" <<'EOS'
#!/usr/bin/env bash
printf 'SH %s\n' "$*" >> "$FAKE_SH_LOG"
exit 0
EOS
  cat > "$dir/fakebin/curl" <<'EOS'
#!/usr/bin/env bash
printf 'CURL %s\n' "$*" >> "$FAKE_CURL_LOG"
out=""
prev=""
for a in "$@"; do
  [ "$prev" = "-o" ] && out="$a"
  prev="$a"
done
[ -n "$out" ] || { echo "fake curl: -o 없음" >&2; exit 2; }
body=""
case "$*" in
  *rustup*) body="$FAKE_RUSTUP_BODY" ;;
  *elan*) body="$FAKE_ELAN_BODY" ;;
  *) echo "fake curl: 모르는 URL: $*" >&2; exit 3 ;;
esac
[ -n "$body" ] && [ -f "$body" ] || { echo "fake curl: 가짜 내용 파일 없음" >&2; exit 4; }
cp "$body" "$out"
EOS
  chmod +x "$dir"/fakebin/*

  printf 'FAKE-RUSTUP-INIT-SCRIPT\n' > "$dir/rustup_body"
  mkdir -p "$dir/elan_pkg"
  cat > "$dir/elan_pkg/elan-init" <<'EOS'
#!/usr/bin/env bash
printf 'ELAN-INIT %s\n' "$*" >> "$FAKE_ELAN_INIT_LOG"
mkdir -p "$ELAN_HOME/bin"
cat > "$ELAN_HOME/bin/elan" <<'EOE'
#!/usr/bin/env bash
printf 'ELAN %s\n' "$*" >> "$FAKE_ELAN_LOG"
exit 0
EOE
chmod +x "$ELAN_HOME/bin/elan"
exit 0
EOS
  chmod +x "$dir/elan_pkg/elan-init"
  (cd "$dir/elan_pkg" && tar -czf "$dir/elan_body.tar.gz" elan-init)
}

# 테스트 사본의 기대 SHA-256 을 실제 가짜 내용 해시로 바꾼다(음성 대조용).
patch_sha() {
  local install_sh=$1 rustup_sha=$2 elan_sha=$3 tmp
  tmp="$install_sh.tmp"
  sed -e "s/^RUSTUP_SCRIPT_SHA256=.*/RUSTUP_SCRIPT_SHA256=\"$rustup_sha\"/" \
      -e "s/^ELAN_SHA256_X86_64=.*/ELAN_SHA256_X86_64=\"$elan_sha\"/" \
      -e "s/^ELAN_SHA256_AARCH64=.*/ELAN_SHA256_AARCH64=\"$elan_sha\"/" \
      "$install_sh" > "$tmp" || return 1
  mv "$tmp" "$install_sh"
}

run_install() {
  local d=$1 repo=$2
  env -i PATH="$d/fakebin:$d/sysbin" HOME="$d/home" \
    ELAN_HOME="$d/elan" RUSTUP_HOME="$d/rustup" CARGO_HOME="$d/cargo" \
    FAKE_CURL_LOG="$d/curl.log" FAKE_SH_LOG="$d/sh.log" FAKE_ELAN_LOG="$d/elan.log" \
    FAKE_ELAN_INIT_LOG="$d/elan-init.log" \
    FAKE_RUSTUP_BODY="$d/rustup_body" FAKE_ELAN_BODY="$d/elan_body.tar.gz" \
    bash "$repo/scripts/install.sh" --deps-only
}

# 1. rustup 스크립트 SHA-256 불일치 → 실행하지 않고 실패 (양성).
d="$work/case1"; r="$d/repo"; setup_fakes "$d"; make_repo "$r"
if run_install "$d" "$r" > "$d/out.log" 2>&1; then
  fail "rustup SHA-256 불일치인데 install.sh 가 성공으로 끝남"
else
  if grep -q "SHA-256 이 다릅니다" "$d/out.log"; then pass "rustup SHA-256 불일치를 거부함"; else fail "rustup SHA-256 불일치 오류 메시지 없음: $(tail -2 "$d/out.log" | tr '\n' ' ')"; fi
  if [ -e "$d/sh.log" ]; then fail "SHA-256 불일치인데 내려받은 스크립트를 sh 로 실행함"; else pass "SHA-256 불일치 시 스크립트를 실행하지 않음"; fi
  if [ -e "$d/elan-init.log" ]; then fail "rustup 단계 실패인데 elan 단계로 진행함"; else pass "rustup 단계 실패 시 중단"; fi
fi

# 2. 해시가 맞으면 설치를 계속한다 (음성 대조).
d="$work/case2"; r="$d/repo"; setup_fakes "$d"; make_repo "$r"
rustup_sha=$(sha256_of "$d/rustup_body")
elan_sha=$(sha256_of "$d/elan_body.tar.gz")
patch_sha "$r/scripts/install.sh" "$rustup_sha" "$elan_sha"
if run_install "$d" "$r" > "$d/out.log" 2>&1; then
  pass "해시가 맞으면 install.sh --deps-only 가 성공함"
else
  fail "해시가 맞는데 install.sh 가 실패함: $(tail -3 "$d/out.log" | tr '\n' ' ')"
fi
if [ -s "$d/sh.log" ]; then pass "해시가 맞으면 rustup 설치 스크립트를 실행함"; else fail "rustup 설치 스크립트를 실행하지 않음"; fi
if [ -s "$d/elan-init.log" ]; then pass "해시가 맞으면 elan-init 을 실행함"; else fail "elan-init 을 실행하지 않음"; fi
if [ -s "$d/elan.log" ] && grep -q "toolchain install v4.35.0" "$d/elan.log"; then
  pass "lean-toolchain 판으로 elan toolchain install 을 부름"
else
  fail "elan toolchain install 호출이 기대와 다름: $(cat "$d/elan.log" 2>/dev/null | tr '\n' ' ')"
fi
if grep -q "https://github.com/leanprover/elan/releases/download/v4.5.0/elan-" "$d/curl.log" \
  && ! grep -q "elan/master" "$d/curl.log"; then
  pass "elan 은 고정 릴리스 자산(v4.5.0)을 내려받음"
else
  fail "elan 내려받기 URL 이 고정 자산이 아님: $(cat "$d/curl.log" | tr '\n' ' ')"
fi
if grep -q "cargo build --locked --workspace --release" "$r/scripts/install.sh"; then
  pass "install.sh 빌드는 --locked --workspace"
else
  fail "install.sh 빌드가 --locked --workspace 가 아님"
fi
if grep -q "rustup toolchain install\|rust-toolchain.toml" "$r/scripts/install.sh"; then
  pass "install.sh 가 rust-toolchain.toml 채널을 확인함"
else
  fail "install.sh 가 rustc 판을 확인하지 않음"
fi

# 3. elan 자산 SHA-256 불일치 → elan-init 을 실행하지 않고 실패.
d="$work/case3"; r="$d/repo"; setup_fakes "$d"; make_repo "$r"
rustup_sha=$(sha256_of "$d/rustup_body")
patch_sha "$r/scripts/install.sh" "$rustup_sha" "$(printf 'a%.0s' $(seq 64))"
if run_install "$d" "$r" > "$d/out.log" 2>&1; then
  fail "elan SHA-256 불일치인데 install.sh 가 성공으로 끝남"
else
  if grep -q "elan v4.5.0" "$d/out.log" && grep -q "SHA-256 이 다릅니다" "$d/out.log"; then
    pass "elan 자산 SHA-256 불일치를 거부함"
  else
    fail "elan SHA-256 불일치 오류 메시지 없음: $(tail -2 "$d/out.log" | tr '\n' ' ')"
  fi
  if [ -e "$d/elan-init.log" ]; then fail "elan SHA-256 불일치인데 elan-init 을 실행함"; else pass "elan SHA-256 불일치 시 elan-init 을 실행하지 않음"; fi
fi

# 4. rust-toolchain.toml 채널과 다른 rustc 는 거부한다.
d="$work/case4"; r="$d/repo"; setup_fakes "$d"; make_repo "$r"
printf '#!/usr/bin/env bash\necho "rustc 1.99.0 (deadbeef 2026-01-01)"\n' > "$d/fakebin/rustc"
chmod +x "$d/fakebin/rustc"
rustup_sha=$(sha256_of "$d/rustup_body")
elan_sha=$(sha256_of "$d/elan_body.tar.gz")
patch_sha "$r/scripts/install.sh" "$rustup_sha" "$elan_sha"
if run_install "$d" "$r" > "$d/out.log" 2>&1; then
  fail "rustc 판이 rust-toolchain.toml 과 다른데 통과함"
else
  if grep -q "rust-toolchain.toml 채널(1.100.1)" "$d/out.log"; then pass "rustc 판 불일치를 거부함"; else fail "rustc 판 불일치 메시지 없음: $(tail -2 "$d/out.log" | tr '\n' ' ')"; fi
fi

if [ "$failures" -ne 0 ]; then
  printf 'FAILED: %d\n' "$failures" >&2
  exit 1
fi
echo "INSTALL PIN OK"

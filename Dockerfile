# klaw-lean4 실행 이미지 (리눅스 x86_64, Rust + Lean 단일 스택, #155, #366)
# 빌드:   docker build -t klaw-lean4 .
# 검사:   docker run --rm klaw-lean4 bash scripts/check.sh
# 실데이터: docker run --rm -v <스냅샷 디렉터리>:/snap:ro -v <출력 디렉터리>:/out klaw-lean4 \
#             target/release/klaw-build full --snap /snap --out /out --jobs 4 --lake --detc
# 베이스 이미지는 다이제스트로 고정한다 (#921). 올릴 때는 다이제스트를 함께 바꾼다(Dependabot docker).
FROM ubuntu:26.04@sha256:a8417def3fc37c2d8cf513fe69ef871d415a45a27847779fae461c5047710edd

ENV DEBIAN_FRONTEND=noninteractive \
    LANG=C.UTF-8 \
    LC_ALL=C.UTF-8 \
    ELAN_HOME=/opt/elan \
    RUSTUP_HOME=/opt/rustup \
    CARGO_HOME=/opt/cargo \
    PATH=/opt/cargo/bin:/opt/elan/bin:$PATH

RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      ca-certificates curl git gcc libc6-dev jq python3 \
 && rm -rf /var/lib/apt/lists/*

WORKDIR /opt/klaw

# 툴체인을 먼저 깔아 소스만 바뀔 때 층을 다시 쓰게 함
COPY rust-toolchain.toml rust-toolchain.toml
COPY lean/lean-toolchain lean/lean-toolchain
COPY pilot/lean-toolchain pilot/lean-toolchain
COPY scripts/install.sh scripts/install.sh
RUN bash scripts/install.sh --deps-only

COPY . .
RUN bash scripts/install.sh --no-deps \
 && target/release/klaw-tools license-notices --root . --out THIRD_PARTY_RUST_LICENSES.md \
 && chmod -R a+rX /opt/klaw /opt/elan /opt/cargo /opt/rustup

CMD ["bash", "scripts/check.sh"]

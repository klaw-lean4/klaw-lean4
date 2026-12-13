# Copilot cloud agent 전용 self-hosted runner 이미지 (#292). 작업마다 이 이미지로 새 컨테이너를 띄운다.
# 빌드: ops/server/copilot-runner/runner.sh build
FROM ubuntu:24.04
ARG RUNNER_VERSION
ARG LEAN_TOOLCHAINS="v4.35.0"
ARG RUNNER_UID=10001
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates curl git jq python3 python3-pip python3-venv build-essential unzip libicu74 \
    && rm -rf /var/lib/apt/lists/*
RUN userdel -r ubuntu 2>/dev/null; useradd -m -u "$RUNNER_UID" runner
USER runner
WORKDIR /home/runner
RUN curl -sSfL "https://github.com/actions/runner/releases/download/v${RUNNER_VERSION}/actions-runner-linux-x64-${RUNNER_VERSION}.tar.gz" \
      | tar -xz -C /home/runner
# Lean 툴체인을 미리 받아 둔다(작업마다 받지 않게). 저장소의 lean-toolchain 과 맞춰 LEAN_TOOLCHAINS 를 넘긴다.
RUN curl -sSfL https://raw.githubusercontent.com/leanprover/elan/master/elan-init.sh | sh -s -- -y --default-toolchain none \
    && for t in $LEAN_TOOLCHAINS; do /home/runner/.elan/bin/elan toolchain install "leanprover/lean4:$t"; done
ENV PATH=/home/runner/.elan/bin:$PATH
COPY --chown=runner entrypoint.sh job-done.sh /home/runner/
ENTRYPOINT ["/home/runner/entrypoint.sh"]

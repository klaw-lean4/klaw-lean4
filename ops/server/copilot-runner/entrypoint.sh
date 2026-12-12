#!/usr/bin/env bash
# 컨테이너 하나 = 작업 하나. 등록 정보(/creds, 읽기 전용)를 복사해 러너를 띄우고, 작업 하나가 끝나면 나간다.
set -eu
cd /home/runner
if [ "${1:-}" = "register" ]; then        # 처음 한 번: 등록 정보를 /creds 에 만든다
  ./config.sh --unattended --url "$RUNNER_URL" --token "$RUNNER_TOKEN" --name "$RUNNER_NAME" \
    --labels "$RUNNER_LABELS" --no-default-labels --runnergroup "${RUNNER_GROUP:-Default}" --work _work --replace
  cp .runner .credentials .credentials_rsaparams /creds/
  exit 0
fi
cp /creds/.runner /creds/.credentials /creds/.credentials_rsaparams .
export ACTIONS_RUNNER_HOOK_JOB_COMPLETED=/home/runner/job-done.sh
./run.sh & pid=$!
# 작업이 끝났다는 표시가 생기면 결과 보고를 기다렸다가 러너를 멈춘다. 다음 작업은 새 컨테이너가 받는다.
while kill -0 $pid 2>/dev/null; do
  if [ -e /tmp/job-done ]; then sleep 20; kill -INT $pid; wait $pid || true; exit 0; fi
  sleep 2
done
wait $pid

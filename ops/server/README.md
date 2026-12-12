# 개발 서버 운영 도구

팀 개발 서버에서 쓰는 사용자 단위 도구입니다. 모두 root 없이 한 계정의 사용자 유닛(`systemctl --user`)으로 돕니다. 서버 전역 설정(oomd, 사용자별 메모리 상한, 워치독)은 `root/apply_oom_server.sh` 하나에 있고 root 로 따로 돌립니다(#150).

| 파일 | 하는 일 |
|---|---|
| `bin/klaw-rc-start` | Remote Control 호스트(`claude remote-control`)가 없으면 tmux 안에 띄웁니다. 이미 떠 있으면 아무것도 하지 않습니다. 끝나면 30초 뒤 다시 띄웁니다. |
| `bin/klaw-health` | 5분마다 이 계정의 상주 서비스(`klaw-*`, enable 되고 oneshot 이 아닌 것)와 Remote Control 을 보고, 내려간 것만 다시 띄웁니다. 부팅 뒤 첫 점검은 Discord 에 한 번 알리고, 그 뒤에는 고친 것이 있을 때만 알립니다. |
| `bin/klaw-queue` | 무거운 일(코퍼스 빌드, `check.sh`, `lake build`)을 한 번에 하나만 돌리는 줄입니다. 앞의 일을 기다렸다가 메모리 상한을 걸고 돌립니다. |
| `systemd/klaw-rc.service` | 부팅 때 `klaw-rc-start` 를 부릅니다. 멈춰도 tmux 는 끄지 않습니다(`KillMode=none`). |
| `systemd/klaw-health.{service,timer}` | 부팅 2분 뒤와 5분마다 `klaw-health` 를 부릅니다. |
| `bin/psi_guard.py` | 메모리 압력(PSI `/proc/pressure/memory`)과 가용 메모리로 ok/warn/crit 를 정합니다. warn 에서 지정한 이 계정의 빌드 cgroup 을 `cgroup.freeze` 로 멈추고, crit 에서 지정한 사용자 유닛(검색엔진 등)을 내립니다. 조용해지면 되돌립니다. 끝나거나 죽어도 멈춘 것을 풉니다. |
| `bin/klaw-psi-notify` | `psi_guard` 상태를 Discord 에 고정한 메시지 하나로 계속 고칩니다. crit 에 들어갈 때만 새 메시지로 멘션하고 ok 로 돌아오면 그 메시지를 지웁니다. |
| `bin/klaw-boot-report` | 부팅 때 한 번, 이전 부팅이 정상 종료였는지와 전역 OOM kill 수를 Discord 에 알립니다. |
| `systemd/klaw-psi-guard.service`, `systemd/klaw-boot-report.service` | 위 두 가지를 사용자 유닛으로 띄웁니다. 설정은 `~/.config/klaw/psi-guard.env`(`PSI_ARGS`, `MENTION`, `DCARD_DIR`, `CHANNEL`). |
| `root/harden_runner.sh` | GitHub Actions self-hosted runner 서비스(`actions.runner.*.service`)에 메모리 상한(기본 8G, swap 0)과 권한 제한(`NoNewPrivileges`, `ProtectSystem=full` 등)을 drop-in 으로 덧붙입니다. runner 가 작업 중이면 다시 띄우지 않습니다. runner 계정이 관리자·docker 무리에 있으면 경고합니다(#161). |
| `root/apply_oom_server.sh` | 서버 전역(root): 사용자별 `MemoryHigh` 36G·`MemoryMax` 40G, oomd 가 SSH 세션을 포함한 사용자 slice 와 swap 을 봄, softdog + `RuntimeWatchdogSec=60s`, 패닉·소프트 락업 10초 뒤 재부팅. 빌드가 돌거나 36G 넘게 쓰는 사용자가 있으면 멈춥니다. |
| `bin/klaw-status` + `klaw-status-check.timer` | 10분마다 디스크·남은 메모리·swap 을 보고, 수준(정상·경고·위험)이 바뀔 때만 Discord 에 알립니다. |
| `klaw-status-daily.timer` | 매일 아침 9시(한국 시각) 한 줄 요약: 디스크, 메모리, swap, 빌드 줄(잡은 일과 기다리는 수), 실패한 `klaw-*` 유닛. |
| `bin/klaw-janitor` + `klaw-janitor.timer` | 매일 새벽 4시 30분, 보관 기간(기본 7일) 동안 안 바뀐 이 계정의 빌드 출력 폴더를 찾아 알립니다. 기본은 보고만 하고, 설정에서 `DELETE=1` 로 켜야 지웁니다. git 저장소·워크트리, 프로세스가 쓰는 폴더, `KEEP` 이름은 건드리지 않습니다. |
| `install.sh` | 위 파일을 이 계정에 설치하고 켭니다. `--uninstall` 로 되돌립니다. |

## 설치

```bash
RC_DIR=<Remote Control 폴더> ops/server/install.sh
klaw-health --dry-run        # 무엇을 다시 띄울지 미리 보기
```

설정 파일은 `~/.config/klaw/` 에 있습니다.

- `rc.env`: `RC_DIR`(필수), `RC_TMUX`(tmux 세션 이름), `RC_ARGS`
- `health.env`: `SKIP`(뺄 유닛), `DCARD_DIR`(Discord 보고 모듈 폴더, 비우면 로그만), `CHANNEL`
- `queue.env`: `QUEUE_LOCK`, `QUEUE_MEM`
- `status.env`: `DISKS`, `DISK_WARN`/`DISK_CRIT`(%), `MEM_WARN`/`MEM_CRIT`(남은 %), `SWAP_WARN`/`SWAP_CRIT`(%)
- `janitor.env`: `ROOTS`(쉼표), `KEEP_DAYS`, `KEEP`(fnmatch, 쉼표), `DELETE`

로그인하지 않아도 부팅 때 사용자 유닛이 뜨려면 그 계정의 linger 가 켜져 있어야 합니다(`loginctl show-user <계정> -p Linger`). 꺼져 있으면 관리자가 한 번 `loginctl enable-linger` 를 합니다.

## 빌드 줄 (`klaw-queue`)

```bash
klaw-queue --status
klaw-queue --name "corpus develop" --mem 36G -- python3 ksem/kbuild.py full ...
klaw-queue --no-wait -- scripts/check.sh   # 돌고 있는 일이 있으면 기다리지 않고 75 로 끝냄
```

- 모든 계정이 같은 잠금 파일을 씁니다. 팀 공용 폴더에 둔 스크립트 옆의 `queue.env` 가 기본값을 정하고, 개인 `~/.config/klaw/queue.env` 가 덮어씁니다.
- 잠금 파일은 `scripts/auto_build.py` 의 코퍼스 잠금(`KLAW_BUILD_LOCK`)과 같은 파일로 둡니다. 자동 빌드와 손으로 돌린 빌드가 서로를 기다립니다.
- 상한은 `systemd-run --user --scope -p MemoryMax=… -p MemorySwapMax=0` 입니다. 넘으면 그 일만 거둬지고 다른 사람의 일은 남습니다.
- 공용 `queue.env`의 기본 상한(`QUEUE_MEM`)은 46G입니다. 자치법규 전체 빌드가 36G 안에서 끝나지 않아 올렸습니다(#178). `corpus-build` 워크플로는 `--mem`을 주지 않고 이 기본값을 씁니다.
- 줄을 거치지 않은 일은 막지 못합니다. 그래서 GitHub Actions self-hosted runner 로 옮기는 안(#161)에서도 runner 의 작업이 같은 잠금을 잡게 합니다.

## GitHub Actions self-hosted runner (#161)

서버에 runner 하나가 전용 계정(관리자·docker 무리 밖)의 시스템 서비스로 돕니다. 라벨은 `klaw-corpus` 입니다.

| 워크플로 | 계기 | 하는 일 |
|---|---|---|
| `corpus-build` | develop 에 결과에 닿는 파일이 바뀐 push, 새 스냅샷(`repository_dispatch: snapshot`), 수동 | 전체 코퍼스 빌드 |
| `server-check` | develop·main push, 같은 저장소 브랜치의 PR(초안 제외), 수동 | `scripts/check.sh` |

- 둘 다 무거운 일은 `klaw-queue` 를 거칩니다. runner 가 하나라 작업도 한 번에 하나만 돌고, 손 빌드·자동 빌드와는 같은 잠금으로 줄을 섭니다.
- concurrency 무리는 워크플로마다 따로입니다. 한 무리로 묶으면 GitHub 가 기다리던 작업을 새 작업으로 바꿔 버려(무리마다 대기 하나), PR 검사가 코퍼스 빌드를 밀어낼 수 있습니다.
- runner 쪽 환경변수는 runner 폴더의 `.env` 에 둡니다: `KLAW_SNAP_ROOT`(스냅샷 폴더), `KLAW_QUEUE`(`klaw-queue` 경로). 워크플로에는 서버 경로를 적지 않습니다.
- Python 의존성은 `requirements.lock` 해시마다 runner 홈의 venv 하나를 만들어 다시 씁니다. Lean 은 runner 계정의 elan 을 씁니다.
- 켜고 끄기: 저장소 변수 `KLAW_CORPUS_RUNNER=true` 가 있어야 둘 다 돌고, `KLAW_SERVER_CHECK=false` 로 `server-check` 만 끕니다.

### 공개 저장소에서 지키는 것

GitHub 는 공개 저장소에 self-hosted runner 를 쓰면 포크 PR 이 runner 에서 코드를 돌릴 수 있다고 경고합니다. 그래서:

- self-hosted 작업의 계기는 push(develop·main), `workflow_dispatch`, `repository_dispatch`, 같은 저장소 브랜치의 `pull_request` 뿐입니다. 포크 PR 은 `if` 에서 걸러 작업을 만들지 않습니다. `pull_request_target` 은 쓰지 않습니다.
- 작업 토큰은 `contents: read`, checkout 은 `persist-credentials: false` 입니다.
- 저장소 설정의 Actions → General → "Approval for running fork pull request workflows from contributors" 는 "Require approval for all external contributors" 로 둡니다(포크 PR 은 GitHub-hosted 의 `check` 만 돌지만, 그것도 승인 뒤에).
- 조직 단위 runner 는 runner group 에 묶입니다. 그 group 의 저장소 접근은 이 저장소 하나로 좁히고, "Allow public repositories" 를 켭니다. 꺼져 있으면 작업이 runner 에 닿지 않고 queued 로 남습니다.
- 서비스에는 `root/harden_runner.sh` 로 메모리 상한과 권한 제한을 겁니다.

새로 등록할 때(관리자): 저장소나 조직 설정의 Actions → Runners → New self-hosted runner 에서 받은 등록 토큰으로 runner 계정에서 `config.sh --unattended --url <저장소 주소> --token <토큰> --name <이름> --labels klaw-corpus` 를 하고, root 로 `./svc.sh install <계정>` 과 `root/harden_runner.sh` 를 돌립니다.

## 안전 규칙

- 이 도구들은 자기 계정의 사용자 유닛과 tmux 세션만 건드립니다. 다른 사람의 프로세스와 빌드는 멈추거나 죽이지 않습니다.
- 떠 있는 Remote Control 은 다시 띄우지 않습니다. 없을 때만 새로 띄웁니다.
- 빌드처럼 한 번 도는 유닛은 `klaw-health` 대상이 아닙니다. 끊긴 빌드를 자동으로 다시 돌리면 여러 개가 한꺼번에 떠 메모리가 다시 모자랄 수 있습니다.

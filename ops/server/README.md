# 개발 서버 운영 도구

팀 개발 서버에서 쓰는 사용자 단위 도구입니다. 모두 root 없이 한 계정의 사용자 유닛(`systemctl --user`)으로 돕니다. 서버 전역 설정(oomd, 사용자별 메모리 상한, 워치독)은 `root/apply_oom_server.sh` 하나에 있고 root 로 따로 돌립니다(#150).

| 파일 | 하는 일 |
|---|---|
| `bin/klaw-rc-start` | Remote Control 호스트(`claude remote-control`)가 없으면 tmux 안에 띄웁니다. 이미 떠 있으면 아무것도 하지 않습니다. 끝나면 30초 뒤 다시 띄웁니다. |
| `bin/klaw-health` | 5분마다 이 계정의 상주 서비스(`klaw-*`, enable 되고 oneshot 이 아닌 것)와 Remote Control 을 보고, 내려간 것만 다시 띄웁니다. 부팅 뒤 첫 점검은 Discord 에 한 번 알리고, 그 뒤에는 고친 것이 있을 때만 알립니다. 점검 목록을 읽지 못했거나 점검 대상이 0건이면 "모두 떠 있음"이 아니라 그 사실을 알리고, 5분(`KLAW_HEALTH_STARTING_GRACE_SEC`, 시험·디버깅용) 넘게 `activating`·`reloading` 에 머문 유닛은 멈춘 것으로 보고 다시 시작하며, Remote Control 점검 스크립트의 실행 실패·깨진 링크도 실패로 기록합니다. 이상이 있으면 `--dry-run` 도 종료 코드 `1` 로 끝납니다. Remote Control 도 점검 대상 수와 정상·실패 집계에 포함하고, 실패·점검 오류 줄을 정상 목록보다 먼저 적습니다(#733, #912). |
| `bin/klaw-queue`, `klaw-queue-rs/` | 운영체제 전반의 동적 리소스 큐입니다(Rust 엔진 + Python 호환 래퍼, #241, #334). 다중 레인(`bypass`·`interactive`·`build`·`heavy`·`background`), DRF·EDF-SRPT·ILS/SA 백필링, EWMA 유휴 예약 회수, Gradient-AIMD 슬롯, 긴급 바이패스(`--bypass`, 저우선순위 cgroup 선점)를 지원하며 GitHub Actions(`server-check`, `corpus-build`)와 100% 호환됩니다. |
| `bin/klaw-queue-board`, `systemd/klaw-queue-board.service` | OS·빌드 줄 관제 현황판. Discord 채널(`build-queue`)에 메시지 하나를 두고, `klaw-queue --status --json`의 OS 전반 텔레메트리(메모리·유휴 회수가능·코어 히트맵·Load Avg·PSI CPU/Mem/IO·디스크·자동 슬롯)와 레인별/바이패스(`⚡BYPASS`)/선점(`🧊`)·탄력(`🔄`) 실행 작업, 실행 중 빌드 로그(`📜 실행 중 빌드 로그`), GitHub Actions 단계 진행·최근 실패 오류 로그(`⚙️ GitHub Actions`), 대기열, 최근 완료(실패 시 마지막 로그 포함)를 5초마다 실시간 갱신합니다(#254, #263, #266, #334, #509, #516). |
| `systemd/klaw-rc.service` | 부팅 때 `klaw-rc-start` 를 부릅니다. 멈춰도 tmux 는 끄지 않습니다(`KillMode=none`). |
| `systemd/klaw-health.{service,timer}` | 부팅 2분 뒤와 5분마다 `klaw-health` 를 부릅니다. |
| `bin/psi_guard.py` | 메모리 압력(PSI `/proc/pressure/memory`)과 가용 메모리로 ok/warn/crit 를 정합니다. warn 에서 지정한 이 계정의 빌드 cgroup 을 `cgroup.freeze` 로 멈추고, crit 에서 지정한 사용자 유닛(검색엔진 등)을 내립니다. 조용해지면 되돌립니다. 끝나거나 죽어도 멈춘 것을 풉니다. |
| `bin/klaw-psi-guard` | 위 Python 판의 Rust 구현. 표본을 읽지 못한 경우(빈·깨진 압력 파일, `avg10=NaN`, 범위 밖 값, `some`/`full` 줄 누락·중복)를 `ok` 로 바꾸지 않고 판정을 건너뛰며, 시작할 때 상태 파일을 덮어써 이전 실행의 `crit` 이 남지 않게 합니다. 동결·유닛 중지·알림이 실패하면 상태 파일의 `errors`·알림·종료 코드 `1` 로 남기고, 알림 명령과 `systemctl` 은 `--action-timeout`(기본 10초, 최대 그 시간 뒤 중단) 안에서만 기다립니다. 알림이 실패하면 전이를 확정하지 않고 다음 주기에 다시 보내며, 종료 코드는 종료 시점의 미해소 오류 기준입니다. 시간 인자는 86400초 이하만 받고, 종료할 때는 동결을 풀고 내려 둔 유닛을 다시 띄우며, `--release` 가 실패해도 종료 코드 `1` 입니다(#735, #904). |
| `bin/klaw-psi-notify` | `psi_guard` 가 수준을 바꿀 때 표준 입력으로 받은 상태를 Discord 에 알립니다. `critical`·`warning` 같은 표기는 같은 수준으로 읽고, 알 수 없는 수준·빈 입력·깨진 JSON 은 정상 복귀로 흘리지 않고 경고로 알린 뒤 종료 코드 `2` 로 끝납니다. `--help` 외의 인자는 거부하고(`--help` 포함), Discord 전송에 실패하면 종료 코드 `1` 입니다. 넘어온 값은 한 줄로 정리해 넣고, PSI·가용 메모리가 범위를 벗어나면 그대로 쓰지 않습니다. 표본을 읽지 못한 페이로드(`sample: unreadable`)는 정상 복귀로 보내지 않고 오류 사유·현재 동결·중지 상태를 함께 보여 줍니다(#733, #904, #912). |
| `bin/klaw-boot-report` | 부팅 때 한 번, 이전 부팅의 커널 오류와 pstore 덤프를 Discord 에 알립니다. `journalctl -b -1` 조회가 실패하면 "오류 없음"이 아니라 조회 실패로 알리고 종료 코드 `1` 로 끝나며, 저널에 이전 부팅이 없는 경우(첫 부팅·회전)는 따로 적습니다. `-p err..emerg` 로 가져온 줄은 키워드가 없어도 오류로 세고, 가장 최근 12줄을 싣습니다. 진단과 보고를 마치면 지난 부팅 오류만으로는 종료 코드 `0` 이고, 진단 자체가 실패하면 `1`, 알림 전송 실패는 `3`, 오류와 전송 실패가 겹치면 `4` 입니다. 16줄에서 잘리면 "16줄 이상"으로 적고, pstore 디렉터리를 읽지 못한 경우를 덤프 0건과 구분합니다(#733, #904, #912). |
| `systemd/klaw-psi-guard.service`, `systemd/klaw-boot-report.service` | 위 두 가지를 사용자 유닛으로 띄웁니다. 설정은 `~/.config/klaw/psi-guard.env`(`PSI_ARGS`, `CHANNEL`). `PSI_ARGS` 는 유닛이 아니라 감시기가 직접 읽으므로 공백이 든 cgroup·유닛 이름을 `--freeze "app.slice/my build.service"` 처럼 따옴표로 적을 수 있습니다(#805). |
| `root/harden_runner.sh` | GitHub Actions self-hosted runner 서비스(`actions.runner.*.service`)에 메모리 상한(기본 8G, swap 0)과 권한 제한(`NoNewPrivileges`, `ProtectSystem=full` 등)을 drop-in 으로 덧붙입니다. runner 가 작업 중이면 다시 띄우지 않습니다. runner 계정이 관리자·docker 무리에 있으면 경고합니다(#161). |
| `root/apply_oom_server.sh` | 서버 전역(root): 사용자별 `MemoryHigh` 36G·`MemoryMax` 40G, oomd 가 SSH 세션을 포함한 사용자 slice 와 swap 을 봄, softdog + `RuntimeWatchdogSec=60s`, 패닉·소프트 락업 10초 뒤 재부팅. 빌드가 돌거나 36G 넘게 쓰는 사용자가 있으면 멈춥니다. |
| `bin/klaw-status` + `klaw-status-check.timer` | 2분마다 디스크·메모리·swap 을 보고, 수준이 바뀔 때만 Discord 에 알립니다. 메모리는 커널 워터마크처럼 세 단계(주의: 새 일 멈춤, 위험: 우리 빌드 얼림, 치명: 사람 알림)로, 남은 메모리와 PSI 중 나쁜 쪽을 씁니다(#271). swap 은 쓰인 양이 아니라 다시 읽는 속도로 보고, 진입·해제 기준을 달리하고 10분 머문 뒤에만 내려갑니다(#275). 임계값·`HOLD_MIN` 이 `NaN`·`inf`·숫자가 아니면 기본값으로 바꾸지 않고 종료 코드 `2` 로 거부하며, `df` 실패·실패 유닛 조회 실패·`thaw` 실패·알림 실패·상태 쓰기 실패는 종료 코드 `1` 과 보고로 드러냅니다. 녹이지 못한 유닛은 상태에 남겨 다음 실행이 다시 시도하고, `--check` 는 잠금을 잡아 겹쳐 돌지 않으며 손상된 상태 파일은 덮지 않습니다(#735). |
| `klaw-status-daily.timer` | 매일 아침 9시(한국 시각) 한 줄 요약: 디스크, 메모리, swap, 빌드 줄(잡은 일과 기다리는 수), 실패한 `klaw-*` 유닛. |
| `bin/klaw-janitor` + `klaw-janitor.timer` | 매일 새벽 4시 30분, 보관 기간(기본 7일) 동안 안 바뀐 이 계정의 빌드 출력 폴더를 찾아 알립니다. 기본은 보고만 하고, 설정에서 `DELETE=1`(또는 `true`·`yes`·`on`)로 켜야 지웁니다. git 저장소·워크트리(하위 폴더의 중첩 저장소 포함), 프로세스가 쓰는 폴더(심볼릭 링크 별칭 포함), 다른 계정 파일이 섞인 폴더, `KEEP` 패턴(이름·경로)은 건드리지 않고 건너뛴 이유를 보고에 남깁니다. `ROOTS` 가 비었거나 `DELETE`·`KEEP_DAYS` 를 알아볼 수 없으면 종료 코드 `2`, 읽지 못한 루트나 지우지 못한 폴더가 있으면 종료 코드 `1` 입니다. 삭제 실패·루트 오류를 삭제·보류 목록보다 먼저 적습니다(#735, #912). |
| `bin/klaw-ir-report` + `klaw-ir-report.timer` | 사람이 읽는 현황 보고서를 만들어 보고서 레포와 vault `Reports/`에 올립니다(#289). 10분마다(벽시계 기준, 앞 실행이 아직 돌면 그 회차는 건너뜀) 새 빌드 기록이 있는지 보고, 하루 한 번은 반드시 만듭니다. 설정은 아래 "IR 보고서" 절에 있습니다. `DAILY_HOUR`(0~23)·`CMD_TIMEOUT_SECS`(외부 명령 시간 상한, 기본 900초)를 검증하고, 빌드 보고서를 올린 날에도 일간 시각 전이면 일간 완료로 기록하지 않습니다. 완료 기록 복사에 실패하면 원본을 남기고, 받은편지함·기록 형식 오류와 시간 초과는 종료 코드 `1` 로 보고합니다. vault `Reports/`는 심볼릭 링크를 따라가지 않고 보고서에서 지워진 파일을 함께 지웁니다(#735, #805). |
| `install.sh` | 위 파일을 이 계정에 설치하고 켭니다. 이미 도는 상주 데몬은 새 바이너리로 다시 띄우고(`try-restart`), `HOME` 이 계정 홈과 다르면 아무것도 설치하지 않고 멈춥니다. `--uninstall` 은 실행 중인 oneshot 을 멈춘 뒤 바이너리·유닛을 지웁니다(#805). |
| `systemd/klaw-unit-failure@.service` | `OnFailure=klaw-unit-failure@%n.service` 로 붙어, 실패한 유닛의 결과·최근 저널을 Discord 로 알립니다(#805). 같은 유닛은 30분에 한 번만 알립니다(`KLAW_UNIT_FAILURE_MIN_GAP_SEC`, 0이면 억제 끔; 잘못된 값은 경고 후 기본값). 전체 시간 예산 `KLAW_UNIT_FAILURE_BUDGET_SEC`(기본 90초) 안에서 조회·잠금·전송을 마치고, 429·5xx·네트워크 오류는 `Retry-After` 를 지켜 다시 보냅니다(#887). |

## 설치

```bash
RC_DIR=<Remote Control 폴더> ops/server/install.sh
klaw-health --dry-run        # 무엇을 다시 띄울지 미리 보기 (내려간 유닛 등 이상이 있으면 종료 코드 1)
# klaw-health 종료 코드: 0 정상, 1 이상을 찾아 스스로 알림, 2 이상이지만 알림 실패, 3 상태 저장 실패 (#887)
```

설정 파일은 `~/.config/klaw/` 에 있습니다.

- `rc.env`: `RC_DIR`(필수), `RC_TMUX`(tmux 세션 이름), `RC_ARGS`
- `health.env`: `SKIP`(뺄 유닛), `CHANNEL`(실패 알림기는 `unit-failure.env` > `health.env` > `status.env` 순으로 우선하고, 빈 값은 기존 값을 지우지 않으며, 환경 변수 `CHANNEL`·`discord.env` 의 `CHANNEL` 도 읽습니다, #887)
- `unit-failure.env`: 실패 알림기 전용 설정(`CHANNEL` 등). `health.env`·`status.env` 보다 우선합니다.
- Discord 보고는 `~/.config/klaw/discord.env`의 `DISCORD_BOT_TOKEN`·`DISCORD_GUILD_ID`(또는 같은 이름 환경변수)가 있을 때 켜집니다. 없으면 로그만 남깁니다(#903: 안내만 있고 읽는 코드가 없던 `DCARD_DIR`·`MENTION` 은 지웠습니다).
- `queue.env`: `QUEUE_LOCK`, `QUEUE_MEM`, `QUEUE_BUDGET_MEM`, `QUEUE_CPUS`, `QUEUE_DYNAMIC`(기본 켜짐, `0`·`false`·`off`·`no`·`disabled` 로 끔), `QUEUE_LOG_CAPTURE`(기본 켜짐, 같은 거짓 값으로 실시간 로그 캡처 끔), `QUEUE_NOTIFY_WEBHOOK` 또는 `KLAW_NOTIFY_WEBHOOK`(종료 알림 웹훅 주소, 프로세스 환경변수에서도 읽음)
- `queue-board.env`: `CHANNEL`, `REPO`(owner/repo 형식만 이슈 링크로 씀), `LOG_LINES`(작업당 표시 줄 수, 기본 `5`, `0`이면 로그 임베드 숨김, 최대 `50`), `LOG_WIDTH`(한 줄 최대 글자 수, 기본 `88`, `20`~`200`), `ACTIONS_LOGS`(GitHub Actions 현황·실패 로그 표시, 기본 `1`, `0`·`false`·`off`·`disabled`이면 끔. 해석할 수 없는 값은 경고 후 기본값), `ACTIONS_REPO`(조회할 `owner/repo`, 기본 `REPO`), `ACTIONS_POLL_SEC`(Actions 조회 간격 초, 기본 `30`, `15`~`3600`), `ACTIONS_FAIL_HOURS`(최근 실패 Actions 유지 시간, 기본 `6`, `0`이면 숨김), `GH_BIN`(`gh` 경로, 기본 `gh`). 상태는 `queue-board.json` 에 두고 고칠 때마다 `.bak` 사본을 함께 남깁니다(손상되면 사본으로 복구). `--print` 는 Discord 에 게시하지 않고 한 번만 렌더링하며, 스냅샷을 얻지 못하면 종료 코드 `1` 로 끝납니다.
- `status.env`: `DISKS`, `DISK_WARN`/`DISK_CRIT`(%), `MEM_WARN`/`MEM_CRIT`/`MEM_FATAL`(남은 %), `PSI_WARN`/`PSI_CRIT`/`PSI_FATAL`, `PSI_GATE_AVAIL_GB`/`PSI_GATE_PCT`, `SWAPIN_WARN`/`SWAPIN_CRIT`(MB/s), `HOLD_MIN`, `NOTIFY_MIN`, `RELIEF`(완화 기능, 기본 `1`), `QUEUE_LOCK`(일시정지 파일 위치)
- `psi-guard.env`: `PSI_ARGS`(`--freeze "<cgroup>"`, `--stop <unit>`; 감시기가 직접 읽어 따옴표를 지킵니다), `CHANNEL`. 대상이 하나도 없으면 유닛은 `active` 로 뜨지 않고 종료 코드 `2` 로 끝납니다(알림만 원하면 `--allow-no-targets`, #805).
- `janitor.env`: `ROOTS`(쉼표, 필수), `KEEP_DAYS`, `KEEP`(fnmatch, 쉼표. `/` 가 든 패턴은 경로와 견주고 `[...]` 안의 쉼표는 목록 구분자가 아님), `DELETE`(`1`/`0`/`true`/`false`)
- `ir-report.env`: `INBOX`, `REPORT_REPO`, `REPORT_BRANCH`, `SSH_KEY`, `VAULT`, `CODE_DIR`, `KLAW_TOOLS`, `QUEUE_HIST`, `DAILY_HOUR`(0~23, 기본 `7`), `CMD_TIMEOUT_SECS`(기본 `900`), `GIT_NAME`/`GIT_EMAIL`

로그인하지 않아도 부팅 때 사용자 유닛이 뜨려면 그 계정의 linger 가 켜져 있어야 합니다(`loginctl show-user <계정> -p Linger`). 꺼져 있으면 관리자가 한 번 `loginctl enable-linger` 를 합니다.

설치 스크립트는 `HOME` 과 계정 홈(`%h`)이 다르면 아무것도 설치하지 않고 종료 코드 `1` 로 멈춥니다. 유닛은 `%h/.local/bin` 을 보므로, 둘이 다른 채로 설치하면 "설치 끝" 만 남고 유닛은 빈 경로를 가리킵니다(#805).

### 유닛의 시간 상한·watchdog·실패 알림 (#805)

유닛 하나가 멈추거나 실패할 때 그것이 침묵으로 지나가지 않게, 모든 정의가 다음을 지킵니다.

| 무엇 | 왜 | 유닛에서 보이는 곳 |
|---|---|---|
| `TimeoutStartSec` | oneshot 은 기본 시작 상한이 없어, `git fetch`·`systemctl` 하나가 매달리면 유닛이 영원히 `activating` 에 남습니다 | oneshot 전부 |
| `Restart=on-failure` + `StartLimit*` | 부팅 보고는 한 번 실패하면 그 부팅의 보고가 사라지고, 상주 데몬은 즉시 죽는 상태에서 영원히 재시작하며 저널만 채웁니다 | `klaw-boot-report`(재시도 3회/5분), `klaw-psi-guard`(3회/2분), `klaw-queue-board`(4회/3분) |
| `WatchdogSec` + `NotifyAccess=main` | 프로세스가 살아 있는 채 루프가 멈추면 `active` 로 보여 아무도 모릅니다. 감시기·현황판은 매 루프(기다리는 동안에도 10초마다) `WATCHDOG=1` 을 보냅니다 | `klaw-psi-guard`(60초), `klaw-queue-board`(240초) |
| `AccuracySec` | 기본 정확도 1분은 2분 주기의 절반입니다 | 모든 타이머(2·5·10분 주기는 10~15초) |
| `MemoryHigh`·`MemorySwapMax=0` | `MemoryMax` 만 있으면 상한에 닿은 프로세스가 죽는 대신 swap 으로 밀려 계속 돕니다 | `MemoryMax` 를 쓰는 모든 유닛 |
| `OnFailure=klaw-unit-failure@%n.service` | 타이머 oneshot 이 실패해도 하루 요약 전까지 아무 알림이 없었습니다 | 실패 알림 유닛을 뺀 모든 서비스 |

- `Restart=` 재시작도 `StartLimitIntervalSec`·`StartLimitBurst` 에 걸립니다. 상한에 닿은 유닛은 `failed` 로 남고, `klaw-health` 가 5분마다 `reset-failed` 뒤 다시 띄웁니다. 그래서 재시작 폭주 대신 5분 간격 재시도가 됩니다.
- `klaw-ir-report.timer` 는 `OnCalendar=*:0/10`(벽시계 10분)입니다. 앞 실행이 아직 돌고 있으면 systemd 는 그 회차를 다시 띄우지 않고 그대로 둡니다.
- 실패 알림은 같은 유닛을 30분에 한 번만 Discord 로 보냅니다(`KLAW_UNIT_FAILURE_MIN_GAP_SEC`). 표준 출력에는 매번 남습니다. Discord 가 설정되지 않았거나 전송에 실패하면 알림 시각을 기록하지 않으며, 실패한 실행의 결과는 systemd `OnFailure=` 가 넘긴 `MONITOR_SERVICE_RESULT`·`MONITOR_EXIT_CODE`·`MONITOR_EXIT_STATUS`·`MONITOR_INVOCATION_ID`(또는 `SERVICE_RESULT`·`EXIT_CODE`·`EXIT_STATUS`)를 우선 씁니다. 손상·미래 시각 상태 기록은 경고하고 버립니다(#887).
- `klaw-janitor`·`klaw-ir-report`·`klaw-status-*` 같은 oneshot 은 자기 주기 안에 끝나도록 `TimeoutStartSec` 을 주기보다 짧게 두었습니다(2분 주기 → 90초, 5분 주기 → 4분).

## 빌드 줄 (`klaw-queue`)

```bash
klaw-queue --status
klaw-queue --name "corpus develop" --mem 36G -- python3 ksem/kbuild.py full ...
klaw-queue --name "check.sh #123" --mem 12G -- scripts/check.sh
klaw-queue --no-wait -- scripts/check.sh   # 지금 자리가 없으면 기다리지 않고 75 로 끝냄
klaw-queue --exclusive -- ./bench.sh       # 시간을 재는 일: 혼자 돌림
klaw-queue --name "corpus develop" --elastic 16G -- python3 ksem/kbuild.py full ... --jobs 12   # 줄 상태에 따라 16G~상한
klaw-queue --bypass --mem 4G --name "긴급 핫픽스" -- ./hotfix.sh     # 긴급 바이패스: 대기·슬롯·.pause 우회 즉시 실행(필요 시 저우선순위 선점)
klaw-queue --lane background --prio 9 -- ./backup.sh                 # 백그라운드 레인: 유휴 자원 활용, 긴급 작업 시 선점 가능
klaw-queue --status --json                                           # OS 전반 텔레메트리(PSI·Load·디스크·슬롯·회수가능 메모리) JSON 출력
klaw-queue --rebalance                                               # 실행 중인 작업들의 예약/몫을 즉시 동적 재조정
klaw-queue --pause "점검 중" / klaw-queue --resume                    # 일반 큐 일시정지/재개 (바이패스는 통과)
```

### 무엇을 겹쳐 돌리나 (#241)

일을 (메모리, CPU, 예상 시간) 상자로 보고, 전체가 가장 일찍 끝나는 배치를 찾습니다.

1. 예상치는 같은 이름 꼴의 지난 성공 실행에서 얻습니다(번호·커밋·날짜는 빼고 비교). 성공 기록이 3번 모이기 전에는 `--mem`을 그대로 예약합니다. 그 뒤에는 실제로 쓴 메모리(페이지 캐시 제외)의 최댓값 × 1.5 + 1G를 예약합니다. `--mem`은 그대로 그 일의 상한입니다.
2. 우선순위 순으로, 앞에 놓은 일을 미루지 않는 가장 이른 자리에 놓습니다. 큰 일이 자리를 기다리는 동안, 그 전에 끝날 작은 일이 사이에 낍니다.
3. 같은 우선순위 안에서는 여러 정렬(긴 일 먼저, 자원을 많이 쓰는 일 먼저 등)과 지역 탐색으로 순서를 바꿔 보고 가장 일찍 끝나는 것을 씁니다. 시험에서는 일 6개의 모든 순서를 다 해 본 최적과 2% 안에서 같았습니다.

겹치지 않는 것:

- 이름에 `코퍼스`·`릴리스 빌드`·`전체 빌드`·`측정`이 있거나 `kbuild`를 부르는 일끼리(AGENTS.md "무거운 작업"). `check.sh` 같은 작은 일은 예산이 남으면 그 옆에서 돕니다.
- 이름에 `측정`·`벤치`가 있거나 `--exclusive`를 준 일은 혼자 돕니다.
- 잠금 파일을 배타로 잡는 도구(`KLAW_BUILD_LOCK`)와는 서로 기다립니다.

### 메모리 몫과 동시에 도는 수 (#262)

`--mem`은 최대치이고, 지금 쥔 몫은 따로 바뀝니다.

- 줄에 다른 일이 없으면 몫은 최대치까지 갑니다. 기다리는 일이 있으면 "지금 사용량 + 여유(2G나 사용량의 1/4 가운데 큰 값)"로 줄여 나머지를 내줍니다. 기록이 없는 일은 4G로 시작하고, 1분이 지나면 실제 사용량만 봅니다. 기록이 있는 일은 곧 쓸 양을 아니까 지난 최고치만큼은 지켜 줍니다.
- 새 일을 받거나 몫을 늘리는 것은, 그 뒤에도 모든 일이 최대치까지 커져 끝날 수 있는 순서가 남을 때만 합니다(은행원 알고리즘). 예산이 남아 보여도 기다리는 일이 있으면 이 검사에 걸린 것입니다.
- 그래서 `--mem`을 꼭 필요한 만큼만 주는 것이 여전히 중요합니다. 최대치가 크면 안전한 순서가 잘 나오지 않습니다.
- 몫은 `memory.high`로 겁니다. 넘는 일은 죽지 않고 느려집니다. 최대치는 전처럼 `memory.max`입니다.
- 코어 예약은 최근 20초 동안 실제로 쓴 양의 1.2배까지 낮춥니다.

조절되지 않는 것:

- 줄을 거치지 않은 프로세스. 남은 메모리를 볼 때 셈에는 넣지만, 줄이거나 막지는 않습니다.
- 스크립트를 바꾸기 전부터 기다리던 일. 시작할 때 읽은 코드로 끝까지 돕니다.
- 프로세스가 실제로 쓰는 메모리. 줄은 예약(몫)만 바꾸고, 일반 프로세스가 이미 쥔 메모리는 돌려받지 못합니다. 실제로 줄어드는 것은 `--elastic` 빌드뿐입니다.

동시에 도는 일의 수(슬롯)도 바뀝니다.

```bash
klaw-queue --slots 6       # 6개까지로 고정
klaw-queue --slots auto    # 자동(기본): 4개에서 시작해 1 ~ 코어 수(QUEUE_MAX_JOBS)
```

자동일 때는 자리가 다 찼고 기다리는 일이 있으면 10초마다 하나씩 늘립니다. 가용 메모리가 부족하거나(35%/16G 미만 또는 스왑 스래싱) 실질 메모리·스왑 압력(PSI)이 높으면 도는 수의 절반으로 줄입니다. 가용 메모리가 넉넉할 때의 순수 디스크 IO·페이지 캐시 회수 PSI만으로는 슬롯을 줄이지 않습니다. CPU가 붐비면 늘리지 않습니다. 줄여도 돌고 있는 일은 멈추지 않습니다.

`queue.env`에 `QUEUE_DYNAMIC=0`을 두면 몫과 자동 슬롯을 끄고 시작할 때의 예약을 끝까지 지킵니다.

### 큰 빌드가 자리를 내주고 되찾기 (`--elastic`, #259)

전체 빌드가 예산을 다 쥐면 작은 일이 몇 시간씩 기다립니다. `--elastic 최소메모리`로 넣은 일은 도는 동안 몫이 바뀝니다.

| 줄 상태 | 탄력 일의 몫 |
|---|---|
| 비어 있음 | 최대(`--mem`, `--cpu`. 안 주면 예산 전부) |
| 작은 일이 기다림 | 예산에서 다른 일의 예약과, 들어올 일의 몫을 뺀 나머지. 최소까지만 줄임 |
| 작은 일이 끝남 | 여유가 15초(`QUEUE_RAISE_SEC`) 이어지면 다시 늘림 |
| 메모리 위험(`<lock>.pause`) | 최소 |

- 줄은 몫을 `KLAW_GRANT` 환경변수가 가리키는 파일에 `{"mem": 바이트, "cpu": 코어}`로 씁니다. `ksem/kpool.py`의 풀이 작업 묶음이 끝날 때마다 읽고 작업자를 끝내거나 새로 띄웁니다. 결과는 작업자 수와 상관없이 같습니다(`tests/test_kpool.py`).
- 작은 일은 빌드가 메모리를 실제로 내놓은 뒤에 시작합니다. 몫만 줄고 아직 쥐고 있으면 기다립니다.
- 최소는 작업자가 하나일 때의 최고치보다 크게 잡습니다. 전체 코퍼스 빌드는 16G입니다(주 프로세스 12.3G + 작업자 1.8G, #180 측정).
- 몫을 읽지 않는 명령에는 쓰지 않습니다. 줄어들지 않으므로 작은 일이 끼지 못하고, 예약이 최소로 잡혀 예산을 넘길 수 있습니다.
- Lean 단계는 `--lake-batch`의 묶음 크기를 줄이는 것까지만 합니다. 한 묶음이 도는 동안에는 바꾸지 않습니다.

메모리를 지키는 장치는 세 겹입니다: 일마다 `MemoryMax`, 계정의 줄 전체(`klawqueue.slice`)에 거는 상한, 시작하기 전에 보는 실제 가용 메모리.

빨리 끝나게 하려면 `--mem`을 꼭 필요한 만큼만 줍니다. 안 주면 `QUEUE_MEM` 전체라서, 기록이 모이기 전에는 혼자 돕니다. 이름은 같은 종류끼리 같은 꼴로 씁니다.


- 모든 계정이 같은 잠금 파일을 씁니다. 팀 공용 폴더에 둔 스크립트 옆의 `queue.env` 가 기본값을 정하고, 개인 `~/.config/klaw/queue.env` 가 덮어씁니다.
- 잠금 파일은 `scripts/auto_build.py` 의 코퍼스 잠금(`KLAW_BUILD_LOCK`)과 같은 파일로 둡니다. 자동 빌드와 손으로 돌린 빌드가 서로를 기다립니다.
- 겹칠 때 예약 합의 한도는 `queue.env`의 `QUEUE_BUDGET_MEM`(기본: 전체 메모리의 78%)과 `QUEUE_CPUS`(기본: 코어 수)입니다.
- 스크립트를 바꿀 때는 새 파일을 옆에 쓰고 `mv`로 바꿉니다. 제자리에서 덮어쓰면 기다리던 프로세스가 깨집니다.
- 상한은 `systemd-run --user --scope -p MemoryMax=… -p MemorySwapMax=0` 입니다. 넘으면 그 일만 거둬지고 다른 사람의 일은 남습니다.
- 공용 `queue.env`의 기본 상한(`QUEUE_MEM`)은 46G입니다. 자치법규 전체 빌드가 36G 안에서 끝나지 않아 올렸습니다(#178). `corpus-build` 워크플로는 `--mem`을 주지 않고 이 기본값을 씁니다.
- 줄을 거치지 않은 일은 막지 못합니다. 그래서 GitHub Actions self-hosted runner 로 옮기는 안(#161)에서도 runner 의 작업이 같은 잠금을 잡게 합니다.

## IR 보고서 (#289)

```
corpus-build(runner) ── 지표 파일 ──▶ INBOX ──▶ klaw-ir-report(서버 계정) ──▶ 보고서 레포 ──▶ Pages
                                                                        └──▶ vault Reports/ (같은 내용)
```

- runner 는 숫자만 든 파일을 INBOX 에 쓰고 끝납니다. 보고서 레포의 배포 키는 runner 에 두지 않습니다.
- 타이머가 10분마다 봅니다. 새 파일이 있거나, 그날 일간 보고서를 아직 만들지 않았고 `DAILY_HOUR`(기본 아침 7시)가 지났으면 만듭니다. 일간 시각 전에 새 빌드 기록으로 올린 보고서는 `posted` 로만 적고 `daily`(그날 일간 완료)로 적지 않습니다(#735).
- 올리지 못하면 파일을 INBOX 에 그대로 두고 한 시간 뒤 다시 합니다. 그동안 유닛이 실패로 남아 `klaw-status` 요약에 나옵니다. 이유는 상태 폴더의 `status.json`에 있습니다. 받은편지함을 읽지 못했거나 `INBOX`·`REPORT_REPO`·`VAULT` 가 모두 비어 있으면 성공으로 끝나지 않습니다(#735).
- 민감 정보 훅과 같은 패턴으로 검사하고, 하나라도 걸리면 올리지 않습니다.
- 손으로 돌린 전체 빌드는 이렇게 넘깁니다: `python3 scripts/ir_metrics.py pack <출력> --commit <40자 해시> --snap <스냅샷> --to <INBOX>`

켜는 순서:

1. INBOX 폴더를 만듭니다. runner 계정과 서버 계정이 함께 쓸 수 있는 무리 쓰기 권한이 필요합니다.
2. runner 의 `.env` 에 `KLAW_IR_INBOX` 를 더하고 runner 서비스를 다시 띄웁니다.
3. 보고서 레포를 만들고 그 레포에만 쓰기 배포 키를 등록합니다.
4. `~/.config/klaw/ir-report.env` 에 `INBOX`, `REPORT_REPO`, `SSH_KEY`, `VAULT` 를 적습니다. 항목의 뜻은 `bin/klaw-ir-report` 머리말에 있습니다. `REPORT_REPO` 를 비우면 vault 에만 두고, 나중에 채우면 그동안 쌓인 지표가 함께 올라갑니다.
5. `ops/server/install.sh` 를 돌립니다.

## GitHub Actions self-hosted runner (#161, #322)

서버에 전용 계정(관리자·docker 무리 밖)의 시스템 서비스로 runner 를 둡니다. 라벨은 `klaw-corpus` 입니다. 같은 라벨로 runner 인스턴스를 여럿(별도 폴더에 `klaw-corpus-1`, `klaw-corpus-2`, …) 등록하면 여러 PR 의 `server-check` 를 병렬로 받을 수 있습니다.

| 워크플로 | 계기 | 하는 일 |
|---|---|---|
| `corpus-build` | develop 에 결과에 닿는 파일이 바뀐 push, 새 스냅샷(`repository_dispatch: snapshot`), 수동 | 전체 코퍼스 빌드 |
| `server-check` | develop·main push, 같은 저장소 브랜치의 PR(초안 제외), 수동 | `scripts/check.sh` |

- 둘 다 무거운 일은 `klaw-queue` 를 거칩니다. `corpus-build` 는 `concurrency: group: corpus-build` 로 러너가 여럿이어도 한 번에 하나만 돌고, `server-check` 는 `--serial-on-heavy` 로 큐에 대규모 빌드(`heavy`)가 없고 자원이 남으면 병렬로, 대규모 빌드가 있으면 순차(최대 1개)로 돕니다(#322). 손 빌드·자동 빌드와도 같은 잠금으로 줄을 섭니다.
- 복수 runner 가 같은 계정의 `$HOME/.cache/klaw-venv` 와 `$HOME/.elan` 을 함께 쓰므로 `server-check.yml` 에서 `flock` 으로 준비 단계를 직렬화합니다. `root/harden_runner.sh` 는 `/etc/systemd/system/actions.runner.*.service` 전체에 일괄 적용됩니다.
- concurrency 무리는 워크플로마다 따로입니다. 한 무리로 묶으면 GitHub 가 기다리던 작업을 새 작업으로 바꿔 버려(무리마다 대기 하나), PR 검사가 코퍼스 빌드를 밀어낼 수 있습니다.
- runner 쪽 환경변수는 runner 폴더의 `.env` 에 둡니다: `KLAW_SNAP_ROOT`(스냅샷 폴더), `KLAW_QUEUE`(`klaw-queue` 경로), `KLAW_IR_INBOX`(IR 보고서에 넣을 지표 파일을 둘 폴더. 없으면 넘기지 않음), `KLAW_OUT_ROOT`(코퍼스 빌드 출력 폴더, runner 계정이 쓸 수 있고 50G 넘게 남은 디스크. 없으면 runner 홈의 임시 폴더를 쓰고, 자리가 모자라면 시작 전에 실패합니다). 바꾸면 runner 서비스를 다시 띄워야 읽습니다. 워크플로에는 서버 경로를 적지 않습니다.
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

## 코퍼스 빌드 게시 (#936)

```
corpus-build(runner) ── corpus-<스냅샷> ──▶ KLAW_OUT_ROOT ── corpus-publish.sh ──▶ 동기화가 읽는 빌드 폴더 ──▶ store 동기화
```

- corpus-build 출력 폴더와 store 동기화가 읽는 빌드 폴더는 서로 다르다. 게시 단계가 없으면 동기화 입력이 옛 빌드에 고정된다.
- `corpus-publish.sh` 는 `build_status.json` 의 `result` 가 `ok` 인 가장 최근 빌드만 골라, 목적지 안 스테이징 폴더에 복사한 뒤 rename 으로 교체한다. 빌드 중 부분 상태나 부분 복사가 `corpus-*` 이름으로 보이지 않는다.
- 목적지의 `build_status.json` 해시와 산출물 목록·크기·mtime(`%T@`) 지문이 원본과 모두 같을 때만 건너뛴다. 목적지가 손상·누락됐거나 원본 산출물만 바뀌었으면 다시 게시하고, 복사 도중 원본이 바뀌면 게시를 포기한다. 지문은 파일 내용을 읽지 않으므로 같은 크기로 덮어쓴 변경(mtime 변경)은 잡지만, 크기와 mtime 까지 같은 내용 교체는 잡지 못한다(전체 내용 해시는 매 실행 코퍼스 전체를 여러 번 읽어야 해 비용이 크다). 교체 롤백까지 실패하면 옛 게시본을 지우지 않고 다음 실행이 복원한다. 정상 교체는 디렉터리만 옮기므로 일반 파일·심볼릭 링크(깨진 링크, 디렉터리 링크 포함)인 `.old` 잔재는 목적지 유무와 무관하게 경고하고 지운다. 동기화 잠금을 못 잡으면 잠금 없이 교체하지 않고 다음 타이머 실행으로 미룬다(#936, #957).
- 경로는 환경변수로 준다: `KLAW_CORPUS_SRC_ROOT`(corpus-build 출력), `KLAW_CORPUS_DEST_ROOT`(동기화 빌드 폴더), `KLAW_SYNC_LOCK`(선택, 동기화 잠금 파일), `KLAW_SYNC_LOCK_WAIT`(선택, 잠금 대기 초, 기본 10). 서버 경로는 저장소에 적지 않는다.
- 동기화 타이머보다 자주(예: 15분) 사용자 타이머로 돌린다. 할 일이 없으면 바로 끝난다. 복사는 빌드 한 번에 한 번만 일어나고, 디스크 부하를 줄이려면 유닛에 `Nice`·낮은 `IOSchedulingPriority`(idle 은 빌드와 겹치면 굶는다) 을 건다.
- 시험: `bash ops/server/tests/test_corpus_publish.sh`

## 코퍼스 빌드가 돌지 않을 때

1. `corpus-build` 실행이 `queued`로 오래 남으면 runner 에 배정되지 않은 것입니다. runner 서비스가 떠 있고 라벨이 맞으면 위의 runner group 설정(공개 저장소 허용)을 봅니다.
2. `queued` 실행 하나가 concurrency 자리를 쥐면 뒤의 push 실행은 `pending`이 되고, 더 새 push 가 오면 `cancelled`가 됩니다. 취소된 실행이 이어지면 그 앞의 `queued` 실행부터 봅니다.
3. 작업이 시작됐는데 로그가 없으면 빌드 줄에서 기다리는 중입니다. `klaw-queue --status`로 봅니다. 시간 제한(24시간)에는 기다리는 시간도 들어갑니다.

## 안전 규칙

- 이 도구들은 자기 계정의 사용자 유닛과 tmux 세션만 건드립니다. 다른 사람의 프로세스와 빌드는 멈추거나 죽이지 않습니다.
- 떠 있는 Remote Control 은 다시 띄우지 않습니다. 없을 때만 새로 띄웁니다.
- `bin/klaw-rc-start`·`root/apply_oom_server.sh`·`root/harden_runner.sh` 경계 시험: `bash ops/server/tests/test_root_scripts.sh` (root·systemd 를 건드리지 않음)
- 빌드처럼 한 번 도는 유닛은 `klaw-health` 대상이 아닙니다. 끊긴 빌드를 자동으로 다시 돌리면 여러 개가 한꺼번에 떠 메모리가 다시 모자랄 수 있습니다.

## Copilot 전용 러너 (#292, #698)

Copilot cloud agent 가 쓰는 조직 러너입니다(라벨 `klaw-copilot`). 작업마다 새 컨테이너를 띄우고, 작업 하나가 끝나면 컨테이너를 버립니다.

- 상한: 메모리 8G(swap 없음), CPU 3, 낮은 CPU 몫, 프로세스 수 제한, 권한 모두 뺌. 호스트 경로·도커 소켓·비밀값은 붙이지 않고, 러너 등록 정보만 읽기 전용으로 붙입니다.
- 컨테이너는 완료 신호 파일을 쓰지 않습니다. 러너가 한 작업만 받고 스스로 끝나면(`run.sh --once`) 그 종료 코드로 컨테이너가 끝나므로, 작업이 완료 표시를 미리 만들어도 컨테이너가 먼저 끝나지 않고 결과 보고도 잘리지 않습니다.
- 컨테이너 정지 신호는 `exec` 와 `RUNNER_MANUALLY_TRAP_SIG` 로 러너까지 그대로 전달됩니다.
- 빌드 줄이 새 일을 멈춘 동안(메모리 주의 이상)에는 다음 작업을 받지 않습니다. 이미 떠서 작업을 기다리는 유휴 컨테이너는 `QUEUE_LOCK` 의 `.pause` 표시를 주기적으로 보고 곧바로 멈추며, 이미 작업을 받아 실행 중인(`Runner.Worker`) 컨테이너는 그 한 작업(`--once`)만 끝낸 뒤 `.pause` 가 사라질 때까지 새 컨테이너를 띄우지 않습니다.
- 등록 정보는 `CREDS/current` 가 가리키는 버전 디렉터리에 세 파일과 `registered` 표시를 함께 모은 뒤 심볼릭 링크를 바꿔 끼웁니다. 등록이 중간에 끊기면 옛 판이 그대로 남고, 세 파일 중 하나가 없거나 표시가 없으면 loop 가 컨테이너를 띄우지 않고 재등록 안내와 함께 멈춥니다.
- 등록 토큰은 표준 입력으로만 컨테이너에 갑니다(호스트 프로세스 목록·`docker inspect` 에 남지 않음). `RUNNER_GROUP` 도 컨테이너로 전달됩니다.
- 이미지가 없거나 같은 실패가 `COPILOT_FAIL_MAX`(기본 3)번 이어지면 loop 가 종료 코드 3으로 멈춥니다(무한 재시도로 서비스만 정상처럼 보이는 상태를 없앰). 컨테이너 이름은 `klaw-copilot-runner` 하나로 고정해 같은 등록 정체성이 둘 동시에 온라인이 되지 않게 합니다.
- `runner.sh build` 는 저장소의 `lean/lean-toolchain`·`pilot/lean-toolchain` 둘 다에서 툴체인을 읽고, 러너 최신판 응답에 `tag_name` 이 없거나 조회가 실패하면 진단과 함께 멈춥니다. 네트워크 없이 빌드하려면 `RUNNER_VERSION=<버전>` 을 줍니다.
- 남은 위험: 러너는 작업을 자기 사용자로 실행하므로(upstream 동작, actions/runner#580), 컨테이너가 살아 있는 동안 작업 단계는 등록 정보를 읽을 수 있습니다. 작업마다 단명 등록을 발급하는 방식으로 줄이는 일은 등록 토큰 자동 발급이 필요해 별도 결정입니다.
- 준비: `copilot-runner/runner.sh build`, 조직 러너 등록 토큰으로 `runner.sh register <토큰>`, 그다음 `klaw-copilot-runner.service`를 켭니다.
- 시험: `bash ops/server/tests/test_copilot_runner.sh` (가짜 docker·curl 로 돌고 실제 컨테이너는 띄우지 않음)
- Copilot 을 self-hosted 에서 돌리려면 저장소 설정에서 Copilot 의 내장 방화벽을 꺼야 합니다(GitHub 문서). 그래서 격리는 이 컨테이너가 맡습니다.

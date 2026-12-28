# 코퍼스 빌드 원격 워커

코퍼스 빌드 샤드를 다른 머신(워커)에서 제작해 코디네이터 머신으로
가져와 주입하는 절차를 기계화한 도구다. 구현은
`scripts/remote_build_worker.py` (Python 표준 라이브러리만),
테스트는 `scripts/test_remote_build_worker.py` 다.

기존 수동 오프로드(다른 머신에서 샤드 제작 → 해시 확인 → 손으로
주입, gpu 차원이 slice key 에 들어 있어 매니페스트 슬라이스를 복제해야
스킵되던 우회)를 다음으로 대체한다.

- 작업 단위 (단계, 샤드)마다 명세 JSON 과 lease 를 발급한다.
- 워커 결과는 파일별 sha256·크기 매니페스트와 함께 스테이징으로 받고,
  전건 검증을 통과한 경우에만 원자적 rename 으로 주입한다.
- gpu 무관 단계는 gpu 차원을 `any` 로 정규화해, gpu off 제작본과
  gpu auto 드라이버의 작업이 같은 작업으로 식별된다.

원칙은 과소 무효화 0 > 재개 가능성 > 속도다. 검증에 실패한 결과는
주입하지 않고 작업을 재배정하며, 부분 기록은 신뢰하지 않는다.

## 아키텍처

역할은 둘이다.

- **코디네이터**: 빌드를 주도하는 머신. 작업 등록·할당·lease·결과
  검증·주입을 맡고, 상태 디렉터리의 유일한 작성자다.
- **워커**: 샤드를 제작하는 머신. 이름으로만 식별한다
  (예: `worker-a`). 주소·포트는 이 도구의 상태에 기록하지 않는다.

전송 암호화와 인증은 SSH/rsync 에 위임한다. 이 도구는 네트워크
리스너를 열지 않으며, 로컬 경로 인터페이스만 제공한다. 즉 코디네이터가
SSH 로 작업 명세와 lease 파일을 워커에 보내고, 워커가 만든 스테이징
디렉터리를 rsync 로 회수한 뒤 코디네이터가 검증·주입한다.

상태 배치 (코디네이터 루트 아래, 권한 0700/0600):

```text
<coordinator-root>/
  jobs/<job_id>.json            작업 명세와 상태 (pending/leased/done)
  leases/<worker>/<job_id>.json 워커별 lease 파일 (원자적 rename 기록)
  .coordinator.lock             배타 잠금 (중복 할당 방지)
```

스테이징 배치 (워커가 제출하고 코디네이터가 회수):

```text
<staging>/
  result/<기대 산출물...>       기대 산출물 집합과 정확히 일치해야 한다
  result-manifest.json          파일별 sha256·크기, 작업 바인딩, lease 토큰 해시
```

### 작업 명세

```json
{
  "stage": "tables",
  "shard": "p04",
  "gpu": "off",
  "slice_fields": {
    "date": "20261228",
    "eff_date": "20261228",
    "out": "<출력 차원의 불투명 토큰>",
    "store": "<스토어 차원의 불투명 토큰>",
    "gpu": "off"
  },
  "target_slice_key": "<드라이버 slice key 64자리 hex, 선택>",
  "input_hashes": {"inputs/shard.jsonl": "<sha256 hex>"},
  "expected_outputs": ["shard/out.jsonl", "shard/meta.json"],
  "expected_output_hashes": {"shard/out.jsonl": "<알려진 경우만>"},
  "command": ["<워커에서 실행할 argv, 선택>"]
}
```

- `slice_fields` 값은 경로가 아닌 불투명 토큰이어야 한다. 출력·스토어
  차원은 해시 같은 토큰으로 넘긴다. 내부 경로가 명세·로그에 실리지
  않게 하기 위해서다.
- `input_hashes` 와 `expected_outputs` 는 비어 있을 수 없다
  (INV-03 공허 통과 금지). 0바이트 산출물도 거부한다.
- `job_id` 를 생략하면 단계·샤드·정규화 slice key·입력 다이제스트·
  기대 산출물에서 결정적으로 파생된다. 같은 작업 재등록은 멱등하고,
  같은 `job_id` 에 다른 명세를 등록하면 거부한다.
- `target_slice_key` 는 코디네이터 드라이버의 실제 slice key 다.
  작업 동일성에는 포함하지 않으므로, gpu off 제작 작업과 gpu auto
  드라이버 작업이 같은 `job_id` 로 만나고 주입 대상만 코디네이터
  기준으로 정해진다. 매니페스트 슬라이스 복제 우회가 필요 없어지는
  지점이 여기다.

### gpu 차원 정규화

단계 이름은 드라이버의 단계 서명 DAG 이름을 따른다.

| 구분 | 단계 | 정규화 |
| --- | --- | --- |
| gpu 무관 | `parse`, `resolve`, `incremental`, `check`, `tables` | `gpu=any` 로 정규화 |
| gpu 의존 | `emit`, `sem`, `norm_checks`, `shards`, `state` | 실제 gpu 모드를 키에 유지 |

- gpu 의존 단계를 `gpu_dependent: false` 로 선언하거나 `gpu: "any"` 로
  넘기면 거부한다 (과소 무효화 방지).
- 모르는 단계는 `gpu_dependent` 명시가 필수이고, gpu 무관 선언은
  거부한다. 새 단계가 생기면 드라이버 서명에 gpu 차원이 들어가는지
  확인한 뒤 표에 추가한다.
- gpu 무관 단계를 보수적으로 gpu 의존으로 선언하는 것은 허용한다
  (과잉 무효화 방향이라 안전하다).

### lease 와 fencing

- 할당은 배타 잠금 아래에서 이뤄져 같은 작업이 두 워커에게 동시에
  가지 않는다. 워커별 동시 작업 상한(`--max-jobs`)을 둘 수 있다.
- lease 에는 만료 시각과 fencing 토큰·epoch 가 들어간다. heartbeat 는
  토큰이 맞고 아직 만료되지 않은 경우에만 만료를 연장한다. 만료된
  lease 는 heartbeat 로 되살릴 수 없다.
- 만료된 작업은 재배정할 수 있고 epoch 가 오른다. 만료된 워커가 늦게
  제출한 결과는 토큰·epoch 불일치로 거부되며, 그 거부가 현재 lease 를
  건드리지 않는다.
- 결과 매니페스트에는 토큰 원문이 아니라 토큰의 sha256 만 실린다.
  lease 파일 자체는 비밀값으로 취급해 SSH 로만 전달하고 로그에 남기지
  않는다 (`assign --lease-out` 은 토큰을 stdout 에 찍지 않는다).
- 시각 판정은 코디네이터 시계만 쓴다. 워커 시계 오차는 lease 에
  영향을 주지 않는다.

### 결과 검증과 주입

코디네이터 `accept` 는 다음을 모두 통과한 경우에만 주입한다.

1. 결과가 현재 lease(워커·epoch·토큰 해시)와 바인딩돼 있고 만료 전이다.
2. 매니페스트의 job·단계·샤드·정규화 slice key·입력 다이제스트가
   명세와 일치한다.
3. 스테이징 산출물 집합이 기대 산출물과 정확히 같다
   (누락·예상 외 파일·심링크·빈 디렉터리 거부).
4. 파일마다 크기·sha256 이 매니페스트와 같고, 알려진 기대 해시가
   있으면 그것과도 같다. 0바이트 파일은 거부한다.
5. 주입 대상이 없으면 스테이징 `result/` 를 원자적 rename 한다.
   이미 같은 내용이 있으면 멱등하게 완료로 보고(주입 직후 중단 후
   재개), 다른 내용이 있으면 덮어쓰지 않고 거부한다.

검증 실패 시 lease 를 회수하고 작업을 `pending` 으로 되돌려 재배정
대상으로 삼는다. 스테이징 자체가 없는 같은 운영 오류는 lease 를
유지한 채 보고만 한다.

스테이징과 주입 대상은 같은 파일시스템에 있어야 원자적 rename 을
보장할 수 있다. 다르면 주입을 거부하므로, 회수한 스테이징은 주입
대상과 같은 파일시스템에 둔다.

## 워커 1호(WSL2) 연결 절차

주소·경로·포트는 환경마다 다르므로 자리표시자로 적는다. 실제 값은
운영자 SSH 설정에만 두고 저장소·명세·로그에 쓰지 않는다.

전제:

- 워커 머신에 WSL2 Linux 환경과 Python 3 가 있다.
- 코디네이터에서 워커로 SSH 접속이 되고, rsync 를 쓸 수 있다.
- 워커는 코퍼스 샤드 제작 명령(드라이버 실행 등)을 스스로 돌릴 수
  있게 입력 스냅샷을 이미 갖고 있거나, 코디네이터가 SSH 로 전달한다.
  코퍼스 원본·스냅샷·산출물은 비공개 채널로만 오간다.

절차:

1. 코디네이터에서 작업을 등록하고 lease 를 발급한다.

   ```bash
   python3 scripts/remote_build_worker.py add-job \
     --root <coordinator-root> --spec <job-spec.json>
   python3 scripts/remote_build_worker.py assign \
     --root <coordinator-root> --job <job_id> --worker worker-a \
     --ttl 3600 --max-jobs 1 --lease-out <lease.json>
   python3 scripts/remote_build_worker.py show-job \
     --root <coordinator-root> --job <job_id> > <worker-spec.json>
   ```

2. 명세와 lease 파일을 SSH 로 워커에 보낸다. lease 파일은 비밀값이다.

   ```bash
   scp <worker-spec.json> <lease.json> <worker-host>:<worker-workdir>/
   ```

3. 워커(WSL2)에서 작업을 실행하고 제출한다. 명세에 실린 명령은
   운영자가 `--allow-job-command` 로 명시 허용한 경우에만 실행되며,
   운영자가 직접 준 명령이 항상 우선한다. 명령은 셸 없이 argv 로
   실행되고, 산출물은 `KLAW_OUTPUT_DIR` 환경변수가 가리키는 곳에
   기대 산출물 상대 경로 그대로 써야 한다.

   ```bash
   python3 scripts/remote_build_worker.py run \
     --spec <worker-spec.json> --lease <lease.json> \
     --workdir <worker-workdir> --output-dir <output-dir> \
     --staging <staging-dir> --timeout 7200 -- <제작 명령...>
   ```

   제작 명령을 따로 돌렸다면 `run` 대신 `submit` 으로 제출만 한다.

4. 긴 작업이면 lease 만료 전에 heartbeat 를 보낸다. 코디네이터 루트에
   직접 닿는 환경이면 `run --heartbeat-root <coordinator-root>` 가
   주기적으로 연장하고, 그렇지 않으면 코디네이터 쪽에서 SSH 경유로
   실행한다. 토큰은 인자가 아니라 파일·환경변수로 넘긴다.

   ```bash
   KLAW_LEASE_TOKEN=<토큰> python3 scripts/remote_build_worker.py heartbeat \
     --root <coordinator-root> --job <job_id> --worker worker-a
   ```

5. 스테이징을 코디네이터로 회수하고 검증·주입한다. 회수 위치는 주입
   대상과 같은 파일시스템이어야 한다.

   ```bash
   rsync -a <worker-host>:<staging-dir>/ <coordinator-staging>/
   python3 scripts/remote_build_worker.py accept \
     --root <coordinator-root> --job <job_id> \
     --staging <coordinator-staging> --dest <주입 대상 디렉터리>
   ```

6. 워커가 죽었거나 lease 가 만료됐으면 회수 후 재배정한다.

   ```bash
   python3 scripts/remote_build_worker.py expire --root <coordinator-root>
   python3 scripts/remote_build_worker.py status --root <coordinator-root>
   ```

## 다음 빌드 적용 방법

진행 중인 빌드에는 적용하지 않는다. 다음 빌드부터 다음 순서로 쓴다.

1. 드라이버가 만들 샤드 단계 목록에서 오프로드할 (단계, 샤드) 쌍을
   고른다. gpu 무관 단계(`parse`·`check`·`tables` 등)가 1순위다.
   gpu 의존 단계는 워커의 gpu 모드가 드라이버와 같을 때만 오프로드한다.
2. 쌍마다 작업 명세를 만든다. `slice_fields` 에는 날짜·출력·스토어·
   샤드·gpu 차원을 토큰으로 넣고, `target_slice_key` 에는 드라이버
   기준 slice key 를 넣는다. `input_hashes` 는 샤드 입력 파일 해시,
   `expected_outputs` 는 단계 산출물 상대 경로 목록이다.
3. 위 절차로 워커에 할당·제출·회수하고, `accept` 의 주입 대상은
   드라이버가 해당 샤드 산출물을 읽는 체크포인트 위치로 잡는다.
4. 드라이버를 실행한다. 드라이버 자체의 해시 검증 게이트(INV-03)를
   통과한 단계만 스킵되므로, 주입이 잘못됐으면 스킵이 아니라
   재실행으로 떨어진다. 스킵 여부와 산출물 동일성을 확인한 뒤
   오프로드 범위를 넓힌다.

## 한계

- **드라이버 본체는 아직 이 도구를 모른다.** 작업 열거·명세 작성·
  주입 대상 결정은 운영자(또는 코디네이터 쪽 스크립트)가 한다.
  드라이버 slice key 자체의 gpu 차원도 그대로다. 정규화는 작업
  식별 층에서 이뤄지고, 주입은 코디네이터의 target 기준으로 이뤄진다.
  드라이버가 정규화 키를 직접 읽게 하는 것은 후속 과제다.
- **해시 검증은 전송 무결성과 완전성을 보장할 뿐, 제작 correctness 를
  보장하지 않는다.** 워커는 신뢰하는 계산 자원으로 전제한다.
  알려진 기대 해시(`expected_output_hashes`)가 있으면 내용까지
  바인딩할 수 있고, 최종 방어는 드라이버의 자체 검증 게이트다.
- **코디네이터는 단일 작성자다.** 코디네이터를 여럿 띄우면 배타
  잠금이 닿는 범위(같은 상태 디렉터리) 안에서만 안전하다.
- **POSIX 전용이다.** 배타 잠금에 `fcntl.flock` 을 쓴다. WSL2·Linux
  에서는 동작하고, 네이티브 Windows 에서는 동작하지 않는다.
- **`accept` 는 검증 해싱 동안 코디네이터 잠금을 잡는다.** 큰 샤드면
  다른 heartbeat 가 그만큼 늦어질 수 있으므로 lease ttl 은 해싱
  시간보다 넉넉히 잡는다.
- **0바이트 산출물은 거부한다.** 빈 파일이 정상 산출물인 단계가
  생기면 명세에 명시 허용 필드를 추가하는 후속 변경이 필요하다.
- **heartbeat 전송은 운영자 몫이다.** 코디네이터 루트에 직접 닿지
  않는 워커는 SSH 경유 heartbeat 를 따로 걸어야 하고, 걸지 않으면
  ttl 안에 끝나는 작업만 안전하다.

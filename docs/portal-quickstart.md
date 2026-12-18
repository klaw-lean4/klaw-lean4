# Klaw 포털 & 원격 워커 빠른 시작 (Quickstart)

이 문서는 **포털 서버(`klaw-serve` + `web/`)**와 **원격 GPU/CPU 워커(`klaw-remote`)**를 한 줄 명령으로 빌드·실행·연결하는 방법을 안내합니다.

## 사전 요구 사항

- **서버**: Rust (`cargo`), Node.js (`npm`)
- **워커**: Rust (`cargo`)

---

## 1. 포털 서버 한 번에 실행하기

저장소가 아직 없다면 `--sample` 옵션으로 `tests/samples/sample` 견본 데이터를 자동 빌드(`klaw-build`) 및 적재(`klaw-store ingest`)한 뒤 백엔드(`127.0.0.1:18088`)와 프론트엔드(`http://127.0.0.1:5173`)를 동시에 기동합니다.

### Linux / macOS

```bash
bash scripts/start-portal-server.sh --sample
```

### Windows (PowerShell)

```powershell
powershell -ExecutionPolicy Bypass -File scripts\start-portal-server.ps1 --sample
```

### 주요 서버 옵션

| 옵션 | 기본값 | 설명 |
| --- | --- | --- |
| `--store <DIR>` | `./.klaw-portal-store` | Plane 1 `klaw-store` 디렉터리 경로 |
| `--bind <HOST:PORT>` | `127.0.0.1:18088` | `klaw-serve` 바인딩 주소 (외부 워커 접속 시 `0.0.0.0:18088`) |
| `--web-port <PORT>` | `5173` | Vite 개발 서버 포트 |
| `--sample` | 꺼짐 | `--store`가 없을 때 `tests/samples/sample` 자동 빌드·적재 |
| `--backend-only` | 꺼짐 | `klaw-serve`만 실행 |
| `--web-only` | 꺼짐 | `web/` Vite 개발 서버만 실행 |
| `--release` | 꺼짐 | Rust 바이너리를 `--release` 프로필로 빌드·실행 |

---

## 2. 원격 워커 한 번에 연결하기

`ops/remote` 바이너리가 아직 없으면 자동으로 빌드한 뒤 `klaw-remote worker connect`를 실행합니다.

### Linux / macOS

```bash
bash scripts/connect-worker.sh --server http://<SERVER_HOST>:18088
```

### Windows (PowerShell)

```powershell
powershell -ExecutionPolicy Bypass -File scripts\connect-worker.ps1 --server http://<SERVER_HOST>:18088
```

### 포털 UI에서 받은 `worker.toml` 사용하기

포털의 **Workers** 탭에서 내려받은 `worker.toml`을 그대로 지정할 수도 있습니다.

```bash
# Linux / macOS
bash scripts/connect-worker.sh --config ./worker.toml
```

```powershell
# Windows (PowerShell)
powershell -ExecutionPolicy Bypass -File scripts\connect-worker.ps1 --config .\worker.toml
```

### 주요 워커 옵션

| 옵션 | 기본값 | 설명 |
| --- | --- | --- |
| `--server <URL>` | `http://127.0.0.1:18088` | 코디네이터(`klaw-serve`) 서버 URL |
| `--worker-id <ID>` | 머신 호스트명 | 포털에 표시될 워커 식별자 |
| `--gpu-backend <BACKEND>` | `auto` | `auto`, `cuda`, `rocm`, `vulkan`, `wgpu`, `cpu` 중 선택 |
| `--config <worker.toml>` | 없음 | `worker.toml` 설정 파일 사용 |
| `--min-idle-vram-mb <MB>` | 설정/기본값 | GPU 배치를 수락할 최소 유휴 VRAM (MB) |
| `--heartbeat-sec <SEC>` | 설정/기본값 | 하트비트 전송 주기 (초) |
| `--once` | 꺼짐 | 하트비트 1회만 전송하고 종료 |
| `--release` | 꺼짐 | Rust 바이너리를 `--release` 프로필로 빌드·실행 |

---

## 3. 포털 뷰포트 자동 검증

`web/` 포털이 데스크톱(1440×900·1280×800)과 모바일(390×844) 뷰포트에서 가로로 잘리지 않고,
콘솔 오류 없이, 백엔드가 없을 때 `오프라인 스냅샷`으로 폴백하는지 Playwright로 확인합니다.
백엔드(`klaw-serve`)는 필요 없습니다. `/v1/**` 요청은 테스트가 끊고, 외부 웹폰트 CDN도 빈 CSS로 대체합니다.

```bash
cd web
npm ci
npm run test:viewport:install   # Chromium + 필요한 시스템 패키지 1회 설치
npm run test:viewport           # 3개 뷰포트 × 8개 테스트
```

- 결과 리포트: `web/playwright-report/index.html`, 실패 흔적(스크린샷·trace): `web/test-results/`
- 한 뷰포트만: `npx playwright test --project=mobile-390x844`
- 판정 기준: 문서와 하단 도크에 가로 스크롤이 없고, 뷰포트 밖으로 나간 요소가 없으며,
  앱이 남긴 콘솔 오류와 처리되지 않은 예외가 0건입니다. 다이어그램처럼 `overflow-x: auto`로
  감싼 영역 안의 내용은 스크롤해서 볼 수 있으므로 정상으로 봅니다.

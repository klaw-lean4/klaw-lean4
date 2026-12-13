#!/usr/bin/env python3
"""국세법령정보시스템 판례 본문 일괄 수집 (#349).

카탈로그(prec/catalog.jsonl)에서 출처가 '국세법령정보시스템'인 판례의 본문을
받아 스테이징 디렉터리에 klaw PrecService XML(<일련번호>.xml)로 저장한다.

  python3 scripts/fetch/nts_prec_batch.py --catalog snap/2026-12-09/prec/catalog.jsonl \
      --staging snap/2026-12-09/prec/body

전역 속도 제한: 모든 스레드가 RateLimiter(--rps, 기본 3.0)를 공유한다.
taxlaw.nts.go.kr 실측(2026-12-13) 성공 처리량 상한이 약 3 req/s라서 동시
요청이 쌓이면 502가 쏟아진다(50 동시 벤치에서 502 46%). 올리지 말 것.

재개 안전: 출력 XML이 이미 있고(200바이트 초과)인 일련번호는 건너뛴다.
502·타임아웃·연결 오류는 최대 2회 재시도(2초/5초 백오프).
진행 기록은 <staging>/nts_progress.jsonl, 실패 기록은 <staging>/nts_failed.jsonl에
append하고, 전부 끝나면 <staging>/nts_batch.DONE을 쓴다.
"""
import argparse
import json
import os
import threading
import time
from concurrent.futures import ThreadPoolExecutor, as_completed

import nts_prec_scraper as nts

SOURCE = "국세법령정보시스템"
RETRY_BACKOFF = [2.0, 5.0]
_log_lock = threading.Lock()


def _log(msg):
    line = time.strftime("%H:%M:%S ") + msg
    with _log_lock:
        print(line, flush=True)


def main():
    ap = argparse.ArgumentParser(description="국세법령정보시스템 판례 본문 일괄 수집")
    ap.add_argument("--catalog", required=True, help="prec/catalog.jsonl 경로")
    ap.add_argument("--staging", required=True, help="출력 디렉터리(<일련번호>.xml 저장)")
    ap.add_argument("--evt-map", help="선택: 일련번호 -> 사건종류명/코드 jsonl")
    ap.add_argument("--rps", type=float, default=3.0,
                    help="전역 요청 속도 (기본 3.0). 올리지 말 것")
    ap.add_argument("--workers", type=int, default=16, help="스레드 수 (기본 16)")
    ap.add_argument("--limit", type=int, help="처음 N건만 (시험용)")
    args = ap.parse_args()

    os.makedirs(args.staging, exist_ok=True)
    done_path = os.path.join(args.staging, "nts_batch.DONE")
    if os.path.exists(done_path):
        os.remove(done_path)

    evt = {}
    if args.evt_map:
        with open(args.evt_map, encoding="utf-8") as fh:
            for ln in fh:
                d = json.loads(ln)
                evt[str(d["serial"])] = d

    serials = []
    with open(args.catalog, encoding="utf-8") as fh:
        for ln in fh:
            ln = ln.strip()
            if not ln:
                continue
            d = json.loads(ln)
            if d.get("source") != SOURCE:
                continue
            s = str(d["serial"])
            out = os.path.join(args.staging, s + ".xml")
            if os.path.exists(out) and os.path.getsize(out) > 200:
                continue
            serials.append(s)
    if args.limit:
        serials = serials[: args.limit]
    _log(f"todo={len(serials)} workers={args.workers} rps={args.rps}")
    if not serials:
        open(done_path, "w").close()
        return

    limiter = nts.RateLimiter(args.rps)
    prog_path = os.path.join(args.staging, "nts_progress.jsonl")
    fail_path = os.path.join(args.staging, "nts_failed.jsonl")
    counters = {"ok": 0, "fail": 0, "empty": 0, "done": 0}
    c_lock = threading.Lock()
    t0 = time.time()

    def work(s):
        for attempt, backoff in enumerate([0.0] + RETRY_BACKOFF):
            if backoff:
                time.sleep(backoff)
            try:
                res = nts.scrape(s, evt.get(s), limiter)
            except Exception as exc:  # noqa: BLE001
                if attempt + 1 < len(RETRY_BACKOFF) + 1:
                    continue
                return s, "EXC", repr(exc)[:200]
            if res == "EMPTY_CONTENT":
                return s, "EMPTY", ""
            if res == "FAIL":
                continue
            return s, "OK", res

    with open(prog_path, "a", encoding="utf-8") as prog, \
            open(fail_path, "a", encoding="utf-8") as fail:
        with ThreadPoolExecutor(max_workers=args.workers) as pool:
            futs = [pool.submit(work, s) for s in serials]
            for fut in as_completed(futs):
                s, kind, detail = fut.result()
                with c_lock:
                    counters["done"] += 1
                    if kind == "OK":
                        counters["ok"] += 1
                    else:
                        counters["fail"] += 1
                        if kind == "EMPTY":
                            counters["empty"] += 1
                        fail.write(json.dumps(
                            {"serial": s, "kind": kind, "detail": detail},
                            ensure_ascii=False) + "\n")
                        fail.flush()
                    prog.write(json.dumps(
                        {"serial": s, "kind": kind}, ensure_ascii=False) + "\n")
                    if counters["done"] % 100 == 0:
                        prog.flush()
                        rate = counters["done"] / max(time.time() - t0, 1)
                        _log(f"{counters['done']}/{len(serials)} ok={counters['ok']} "
                             f"fail={counters['fail']} ({rate:.2f}/s)")
    _log(f"DONE ok={counters['ok']} fail={counters['fail']} empty={counters['empty']} "
         f"elapsed={time.time() - t0:.0f}s")
    open(done_path, "w").close()


if __name__ == "__main__":
    main()

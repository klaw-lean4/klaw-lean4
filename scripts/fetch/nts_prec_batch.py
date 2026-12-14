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
연속 실패가 --max-consecutive-fails(기본 30)에 도달하면 조기 중단한다.
진행 기록은 <staging>/nts_progress.jsonl, 실패 기록은 <staging>/nts_failed.jsonl에
append하고, 전부 끝나면 <staging>/nts_batch.DONE을 쓴다.
"""
import argparse
import json
import os
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor, as_completed

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import nts_prec_scraper as nts

SOURCE = "국세법령정보시스템"
RETRY_BACKOFF = [2.0, 5.0]
_log_lock = threading.Lock()


def _log(msg):
    line = time.strftime("%H:%M:%S ") + msg
    with _log_lock:
        print(line, flush=True)


def main(argv=None):
    ap = argparse.ArgumentParser(description="국세법령정보시스템 판례 본문 일괄 수집")
    ap.add_argument("--catalog", required=True, help="prec/catalog.jsonl 경로")
    ap.add_argument("--staging", required=True, help="출력 디렉터리(<일련번호>.xml 저장)")
    ap.add_argument("--evt-map", help="선택: 일련번호 -> 사건종류명/코드 jsonl")
    ap.add_argument("--rps", type=float, default=3.0,
                    help="전역 요청 속도 (기본 3.0). 올리지 말 것")
    ap.add_argument("--workers", type=int, default=16, help="스레드 수 (기본 16)")
    ap.add_argument("--limit", type=int, help="처음 N건만 (시험용)")
    ap.add_argument("--max-consecutive-fails", type=int, default=30,
                    help="연속 네트워크/API 실패 상한 도달 시 조기 중단 (기본 30, 0=비활성)")
    args = ap.parse_args(argv)

    os.makedirs(args.staging, exist_ok=True)
    done_path = os.path.join(args.staging, "nts_batch.DONE")
    if os.path.exists(done_path):
        os.remove(done_path)

    evt = {}
    if args.evt_map:
        with open(args.evt_map, encoding="utf-8") as fh:
            for ln in fh:
                ln = ln.strip()
                if not ln:
                    continue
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
        return 0

    limiter = nts.RateLimiter(args.rps)
    prog_path = os.path.join(args.staging, "nts_progress.jsonl")
    fail_path = os.path.join(args.staging, "nts_failed.jsonl")
    counters = {"ok": 0, "fail": 0, "empty": 0, "done": 0}
    consecutive_fails = 0
    stop_event = threading.Event()
    c_lock = threading.Lock()
    t0 = time.time()

    def work(s):
        last_kind = "EXC"
        last_detail = ""
        for attempt, backoff in enumerate([0.0] + RETRY_BACKOFF):
            if stop_event.is_set():
                return s, "SKIPPED", "circuit_breaker"
            if backoff:
                time.sleep(backoff)
            if stop_event.is_set():
                return s, "SKIPPED", "circuit_breaker"
            try:
                rec = nts.scrape(s, evt.get(s), limiter)
            except Exception as exc:  # noqa: BLE001
                last_kind = "EXC"
                last_detail = repr(exc)[:200]
                if attempt < len(RETRY_BACKOFF):
                    continue
                return s, last_kind, last_detail

            status = rec.get("status") if isinstance(rec, dict) else None
            if status == nts.STATUS_OK:
                xml_text = rec.get("xml") or ""
                if not xml_text:
                    return s, "EMPTY", "missing xml"
                out_path = os.path.join(args.staging, s + ".xml")
                try:
                    nts.write_xml_atomic(out_path, xml_text)
                except Exception as exc:  # noqa: BLE001
                    return s, "WRITE_ERR", repr(exc)[:200]
                return s, "OK", ""
            if status == nts.STATUS_EMPTY:
                return s, "EMPTY", ""
            if status == nts.STATUS_NO_DCM_ID:
                return s, "NO_DCM_ID", ""

            last_kind = str(status or "BAD_RESP")
            last_detail = str(rec.get("msg", "") if isinstance(rec, dict) else rec)[:200]
            if attempt < len(RETRY_BACKOFF):
                continue
        return s, last_kind, last_detail

    with open(prog_path, "a", encoding="utf-8") as prog, \
            open(fail_path, "a", encoding="utf-8") as fail:
        with ThreadPoolExecutor(max_workers=args.workers) as pool:
            futs = [pool.submit(work, s) for s in serials]
            for fut in as_completed(futs):
                if fut.cancelled():
                    continue
                s, kind, detail = fut.result()
                if kind == "SKIPPED":
                    continue
                with c_lock:
                    counters["done"] += 1
                    if kind == "OK":
                        counters["ok"] += 1
                        consecutive_fails = 0
                    elif kind == "EMPTY":
                        counters["fail"] += 1
                        counters["empty"] += 1
                        consecutive_fails = 0
                        fail.write(json.dumps(
                            {"serial": s, "kind": kind, "detail": detail},
                            ensure_ascii=False) + "\n")
                        fail.flush()
                    elif kind == "NO_DCM_ID":
                        counters["fail"] += 1
                        fail.write(json.dumps(
                            {"serial": s, "kind": kind, "detail": detail},
                            ensure_ascii=False) + "\n")
                        fail.flush()
                    else:
                        counters["fail"] += 1
                        consecutive_fails += 1
                        fail.write(json.dumps(
                            {"serial": s, "kind": kind, "detail": detail},
                            ensure_ascii=False) + "\n")
                        fail.flush()
                        if args.max_consecutive_fails > 0 and consecutive_fails >= args.max_consecutive_fails:
                            if not stop_event.is_set():
                                stop_event.set()
                                for pending in futs:
                                    pending.cancel()
                                _log(f"CIRCUIT BREAKER: consecutive_fails={consecutive_fails}; stopping early")

                    prog.write(json.dumps(
                        {"serial": s, "kind": kind}, ensure_ascii=False) + "\n")
                    if counters["done"] % 100 == 0:
                        prog.flush()
                        rate = counters["done"] / max(time.time() - t0, 1)
                        _log(f"{counters['done']}/{len(serials)} ok={counters['ok']} "
                             f"fail={counters['fail']} ({rate:.2f}/s)")

    _log(f"DONE ok={counters['ok']} fail={counters['fail']} empty={counters['empty']} "
         f"elapsed={time.time() - t0:.0f}s stopped={stop_event.is_set()}")
    if stop_event.is_set():
        return 2
    open(done_path, "w").close()
    return 0


if __name__ == "__main__":
    sys.exit(main())

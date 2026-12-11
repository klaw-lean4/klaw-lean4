#!/usr/bin/env python3
"""law.go.kr Open API 수집기: 속도 제한, 캐시, 이어받기 (#155).

릴리스에는 법령 원문이 들어 있지 않습니다. 이 수집기로 직접 받습니다.
인증키(OC)는 law.go.kr Open API(https://open.law.go.kr)에서 각자 받아
--oc 인자 또는 KLAW_OC / LAW_OC 환경변수로 넣습니다. 키는 저장소에 두지 않습니다.

  python3 scripts/fetch/fetch_law.py --target law --snapshot snap/2026-12-09 --oc <키>

받은 스냅샷이 릴리스의 입력과 같은지는 scripts/snapshot_manifest.py verify 로 확인합니다.

Features:
- Strictly enforces global request rate (--rps, default 4.0, clamped inside [1.0, 20.0]).
- Supports all official law.go.kr Open API targets:
    law, admrul, ordin, detc, expc, prec, trty, decc, licbyl
- Caches every list page and every body XML atomically (.part -> .xml) so re-runs
  skip already-cached items with zero redundant network requests.
- Detects unavailable records ("일치하는 ... 없습니다") immediately without wasting
  retries and caches their IDs in unavailable.jsonl.
- For prec, skips known non-DRF-XML source ('국세법령정보시스템') body requests while
  preserving them in the cached list XMLs.
- Writes manifest.jsonl compatible with compiler/build.py and body/*.xml compatible
  with ksem/klawc.py.
- Reads OC key from --oc, KLAW_OC or LAW_OC env var (never hardcoded, never logged).
"""
import argparse
import concurrent.futures
import datetime
import hashlib
import json
import math
import os
import re
import sys
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
import xml.etree.ElementTree as ET

# https 기본. 프록시 등으로 바꿔야 하면 --base-url 또는 KLAW_LAW_BASE_URL.
BASE_URL = os.environ.get("KLAW_LAW_BASE_URL", "https://www.law.go.kr/DRF")

TARGET_CFG = {
    "law": {
        "item_tag": "law",
        "serial_tag": "법령일련번호",
        "id_tag": "법령ID",
        "name_tag": "법령명한글",
        "kind_tag": "법령구분명",
        "eff_tag": "시행일자",
        "service_param": "MST",
    },
    "admrul": {
        "item_tag": "admrul",
        "serial_tag": "행정규칙일련번호",
        "id_tag": "행정규칙ID",
        "name_tag": "행정규칙명",
        "kind_tag": "행정규칙종류",
        "eff_tag": "시행일자",
        "service_param": "ID",
    },
    "ordin": {
        "item_tag": "law",
        "serial_tag": "자치법규일련번호",
        "id_tag": "자치법규ID",
        "name_tag": "자치법규명",
        "kind_tag": "자치법규종류",
        "eff_tag": "시행일자",
        "service_param": "MST",
    },
    "detc": {
        "item_tag": "Detc",
        "serial_tag": "헌재결정례일련번호",
        "id_tag": "헌재결정례일련번호",
        "name_tag": "사건명",
        "kind_tag": "사건번호",
        "eff_tag": "종국일자",
        "service_param": "ID",
    },
    "expc": {
        "item_tag": "expc",
        "serial_tag": "법령해석례일련번호",
        "id_tag": "법령해석례일련번호",
        "name_tag": "안건명",
        "kind_tag": "안건번호",
        "eff_tag": "회신일자",
        "service_param": "ID",
    },
    "prec": {
        "item_tag": "prec",
        "serial_tag": "판례일련번호",
        "id_tag": "판례일련번호",
        "name_tag": "사건명",
        "kind_tag": "사건번호",
        "eff_tag": "선고일자",
        "source_tag": "데이터출처명",
        "skip_sources": {"국세법령정보시스템"},
        "service_param": "ID",
    },
    "trty": {
        "item_tag": "Trty",
        "serial_tag": "조약일련번호",
        "id_tag": "조약번호",
        "name_tag": "조약명",
        "kind_tag": "조약구분명",
        "eff_tag": "발효일자",
        "service_param": "ID",
    },
    "decc": {
        "item_tag": "decc",
        "serial_tag": "행정심판재결례일련번호",
        "id_tag": "행정심판재결례일련번호",
        "name_tag": "사건명",
        "kind_tag": "사건번호",
        "eff_tag": "의결일자",
        "service_param": "ID",
    },
    "licbyl": {
        "item_tag": "licbyl",
        "serial_tag": "별표일련번호",
        "id_tag": "관련법령ID",
        "name_tag": "별표명",
        "kind_tag": "별표종류",
        "eff_tag": "공포일자",
        "service_param": "ID",
    },
}


class UnavailableError(Exception):
    """Raised when law.go.kr explicitly reports the item has no XML record."""


class RateLimiter:
    """Strict global token pacing so outbound requests never exceed `rps`."""

    def __init__(self, rps: float):
        self.interval = 1.0 / max(1.0, min(rps, 20.0))
        self.lock = threading.Lock()
        self.next_slot = time.monotonic()

    def acquire(self):
        with self.lock:
            now = time.monotonic()
            if now < self.next_slot:
                wait = self.next_slot - now
                self.next_slot += self.interval
            else:
                wait = 0.0
                self.next_slot = now + self.interval
        if wait > 0:
            time.sleep(wait)


def fetch_xml(url: str, limiter: RateLimiter, retries: int = 5, timeout: int = 25) -> bytes:
    last_err = None
    for attempt in range(retries):
        limiter.acquire()
        req = urllib.request.Request(url, headers={"User-Agent": "klaw-lean4-fetch/1.2"})
        try:
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                data = resp.read()
            if not data or len(data) < 40:
                raise ValueError(f"empty/short response ({len(data)} bytes)")
            root = ET.fromstring(data)
            if root.tag.lower() == "html":
                raise ValueError("received HTML instead of API XML")
            if root.tag.lower() == "ccmsservice" or root.find("resultCode") is not None:
                code = (root.findtext("resultCode") or "").strip()
                msg = (root.findtext("resultMsg") or root.findtext("resultmsg") or "").strip()
                raise ValueError(f"API Error ({code}): {msg}")
            if root.tag == "Law" and len(list(root)) == 0 and "없습니다" in (root.text or ""):
                raise UnavailableError((root.text or "").strip())
            return data
        except UnavailableError:
            raise
        except Exception as e:
            last_err = e
            backoff = min(20.0, (2 ** attempt) * 1.5)
            time.sleep(backoff)
    raise RuntimeError(f"Failed after {retries} attempts for {redact(url)}: {last_err}")


def redact(url: str) -> str:
    """로그·오류에 인증키가 남지 않게 OC 값을 가린다."""
    return re.sub(r"([?&]OC=)[^&]*", r"\1***", url)


def atomic_write(path: str, data: bytes):
    tmp = path + ".part"
    with open(tmp, "wb") as f:
        f.write(data)
    os.replace(tmp, path)


def valid_cached_xml(path: str) -> bool:
    if not os.path.exists(path) or os.path.getsize(path) < 40:
        return False
    try:
        root = ET.parse(path).getroot()
        if root.tag.lower() == "ccmsservice" or root.find("resultCode") is not None:
            return False
        return True
    except Exception:
        return False


def update_status(snapshot: str, target: str, info: dict):
    status_path = os.path.join(snapshot, "status.json")
    try:
        cur = json.load(open(status_path, encoding="utf-8")) if os.path.exists(status_path) else {}
    except Exception:
        cur = {}
    info["updated_at"] = datetime.datetime.now().strftime("%Y-%m-%d %H:%M:%S")
    cur[target] = info
    atomic_write(status_path, json.dumps(cur, ensure_ascii=False, indent=2).encode("utf-8"))


def fetch_list(target: str, oc: str, out_dir: str, snapshot: str, limiter: RateLimiter, display: int = 100):
    cfg = TARGET_CFG[target]
    list_dir = os.path.join(out_dir, "list")
    os.makedirs(list_dir, exist_ok=True)

    def get_page(page: int) -> tuple[ET.Element, bool]:
        p = os.path.join(list_dir, f"page_{page:05d}.xml")
        p_old = os.path.join(list_dir, f"page_{page:04d}.xml")
        for cand in (p, p_old):
            if valid_cached_xml(cand):
                return ET.parse(cand).getroot(), True
        qs = urllib.parse.urlencode({
            "OC": oc,
            "target": target,
            "type": "XML",
            "display": display,
            "page": page,
        })
        url = f"{BASE_URL}/lawSearch.do?{qs}"
        data = fetch_xml(url, limiter)
        atomic_write(p, data)
        return ET.fromstring(data), False

    r1, hit1 = get_page(1)
    total_cnt = int((r1.findtext("totalCnt") or "0").strip())
    pages = max(1, math.ceil(total_cnt / display))
    print(f"[list] target={target} totalCnt={total_cnt} pages={pages} (display={display})", flush=True)
    update_status(snapshot, target, {"phase": "list", "total_cnt": total_cnt, "pages_done": 1, "pages_total": pages})

    roots = {1: r1}
    cached_pages = 1 if hit1 else 0
    for pg in range(2, pages + 1):
        root, hit = get_page(pg)
        if hit:
            cached_pages += 1
        roots[pg] = root
        if pg % 50 == 0 or pg == pages:
            print(f"[list] {target}: {pg}/{pages} pages (cached={cached_pages})", flush=True)
            update_status(snapshot, target, {"phase": "list", "total_cnt": total_cnt, "pages_done": pg, "pages_total": pages})

    items = []
    seen = set()
    src_tag = cfg.get("source_tag")
    for pg in range(1, pages + 1):
        for el in roots[pg].findall(cfg["item_tag"]):
            serial = (el.findtext(cfg["serial_tag"]) or "").strip()
            if not serial or serial in seen:
                continue
            seen.add(serial)
            rec = {
                "serial": serial,
                "law_id": (el.findtext(cfg["id_tag"]) or "").strip(),
                "name": (el.findtext(cfg["name_tag"]) or "").strip(),
                "kind": (el.findtext(cfg["kind_tag"]) or "").strip(),
                "eff": (el.findtext(cfg["eff_tag"]) or "").strip(),
            }
            if src_tag:
                rec["source"] = (el.findtext(src_tag) or "").strip()
            items.append(rec)
    print(f"[list] {target}: unique items={len(items)} (reused cached pages={cached_pages})", flush=True)
    return items


def load_unavailable(path: str) -> set[str]:
    out = set()
    if os.path.exists(path):
        for line in open(path, encoding="utf-8"):
            try:
                out.add(json.loads(line)["serial"])
            except Exception:
                pass
    return out


def main():
    global BASE_URL
    ap = argparse.ArgumentParser()
    ap.add_argument("--oc", default=os.environ.get("KLAW_OC") or os.environ.get("LAW_OC", ""),
                    help="law.go.kr Open API 인증키(OC). 없으면 KLAW_OC, LAW_OC 환경변수")
    ap.add_argument("--base-url", default=None, help=f"API 주소 (기본 {BASE_URL})")
    ap.add_argument("--target", default="law", choices=list(TARGET_CFG.keys()))
    ap.add_argument("--snapshot", required=True, help="Snapshot root dir (e.g. snap/2026-12-09)")
    ap.add_argument("--rps", type=float, default=4.0, help="Max requests per second (clamped to [1.0, 20.0])")
    ap.add_argument("--workers", type=int, default=4, help="Concurrent HTTP workers (paced by global limiter)")
    ap.add_argument("--limit", type=int, default=0, help="Optional max items to fetch (0 = all)")
    ap.add_argument("--list-only", action="store_true", help="Only cache list pages and catalog manifest")
    args = ap.parse_args()

    if not args.oc:
        sys.exit("ERROR: 인증키가 없습니다. --oc <키> 또는 KLAW_OC 환경변수 (https://open.law.go.kr 에서 신청)")
    if args.base_url:
        BASE_URL = args.base_url.rstrip("/")
    if not (1.0 <= args.rps <= 20.0):
        print(f"WARN: clamping rps={args.rps} into [1.0, 20.0]", flush=True)
        args.rps = max(1.0, min(20.0, args.rps))

    out_dir = os.path.join(args.snapshot, args.target)
    body_dir = os.path.join(out_dir, "body")
    os.makedirs(body_dir, exist_ok=True)

    limiter = RateLimiter(args.rps)
    items = fetch_list(args.target, args.oc, out_dir, args.snapshot, limiter)
    if args.limit:
        items = items[: args.limit]

    # Always write full catalog.jsonl from cached list pages
    cat_path = os.path.join(out_dir, "catalog.jsonl")
    cat_tmp = cat_path + ".part"
    with open(cat_tmp, "w", encoding="utf-8") as cf:
        for it in items:
            cf.write(json.dumps(it, ensure_ascii=False) + "\n")
    os.replace(cat_tmp, cat_path)

    if args.list_only:
        update_status(args.snapshot, args.target, {
            "phase": "done_list_only",
            "total": len(items),
            "cached": len(items),
        })
        print(f"[done] target={args.target} list-only catalog={len(items)}", flush=True)
        return

    cfg = TARGET_CFG[args.target]
    skip_sources = cfg.get("skip_sources", set())
    unavail_path = os.path.join(out_dir, "unavailable.jsonl")
    known_unavail = load_unavailable(unavail_path)

    to_fetch = []
    cached_count = 0
    skipped_source = 0
    skipped_unavail = 0
    for it in items:
        dst = os.path.join(body_dir, f"{it['serial']}.xml")
        if os.path.exists(dst) and os.path.getsize(dst) >= 40:
            cached_count += 1
        elif skip_sources and it.get("source") in skip_sources:
            skipped_source += 1
        elif it["serial"] in known_unavail:
            skipped_unavail += 1
        else:
            to_fetch.append(it)

    print(
        f"[body] target={args.target} total={len(items)} already_cached={cached_count} "
        f"skipped_source={skipped_source} known_unavail={skipped_unavail} to_fetch={len(to_fetch)} "
        f"rps={args.rps} workers={args.workers}",
        flush=True,
    )
    update_status(args.snapshot, args.target, {
        "phase": "body",
        "total": len(items),
        "cached": cached_count,
        "to_fetch": len(to_fetch),
        "skipped_source": skipped_source,
        "unavailable": skipped_unavail,
        "failed": 0,
    })

    t0 = time.monotonic()
    fetched = 0
    unavail_now = 0
    failed = []
    lock = threading.Lock()
    unavail_f = open(unavail_path, "a", encoding="utf-8")

    def fetch_one(it):
        nonlocal fetched, unavail_now
        serial = it["serial"]
        dst = os.path.join(body_dir, f"{serial}.xml")
        qs = urllib.parse.urlencode({
            "OC": args.oc,
            "target": args.target,
            cfg["service_param"]: serial,
            "type": "XML",
        })
        url = f"{BASE_URL}/lawService.do?{qs}"
        try:
            data = fetch_xml(url, limiter)
            atomic_write(dst, data)
            with lock:
                fetched += 1
                done_now = fetched + unavail_now + len(failed)
                if done_now % 200 == 0 or done_now == len(to_fetch):
                    dt = max(0.1, time.monotonic() - t0)
                    rate = done_now / dt
                    rem = (len(to_fetch) - done_now) / max(0.1, rate)
                    print(
                        f"[body] {args.target}: {cached_count + fetched}/{len(items)} "
                        f"(fetched={fetched}, unavail={unavail_now}, failed={len(failed)}, "
                        f"{rate:.2f} req/s, eta={rem/60:.1f}m)",
                        flush=True,
                    )
                    update_status(args.snapshot, args.target, {
                        "phase": "body",
                        "total": len(items),
                        "cached": cached_count + fetched,
                        "fetched_now": fetched,
                        "skipped_source": skipped_source,
                        "unavailable": skipped_unavail + unavail_now,
                        "failed": len(failed),
                        "rps": round(rate, 2),
                        "eta_min": round(rem / 60.0, 1),
                    })
        except UnavailableError as ue:
            with lock:
                unavail_now += 1
                unavail_f.write(json.dumps({"serial": serial, "name": it["name"], "reason": str(ue)}, ensure_ascii=False) + "\n")
                unavail_f.flush()
        except Exception as e:
            with lock:
                failed.append({"serial": serial, "name": it["name"], "error": str(e)})
                print(f"[body] FAIL {args.target} {serial} ({it['name']}): {e}", flush=True)

    try:
        if to_fetch:
            with concurrent.futures.ThreadPoolExecutor(max_workers=args.workers) as ex:
                list(ex.map(fetch_one, to_fetch))
    finally:
        unavail_f.close()

    # Write manifest.jsonl atomically with sha256 + byte size for every cached XML
    manifest_path = os.path.join(out_dir, "manifest.jsonl")
    manifest_tmp = manifest_path + ".part"
    written = 0
    with open(manifest_tmp, "w", encoding="utf-8") as mf:
        for it in items:
            dst = os.path.join(body_dir, f"{it['serial']}.xml")
            if not os.path.exists(dst) or os.path.getsize(dst) < 40:
                continue
            with open(dst, "rb") as f:
                raw = f.read()
            rec = dict(it)
            rec["bytes"] = len(raw)
            rec["sha256"] = hashlib.sha256(raw).hexdigest()
            mf.write(json.dumps(rec, ensure_ascii=False) + "\n")
            written += 1
    os.replace(manifest_tmp, manifest_path)

    if failed:
        fail_path = os.path.join(out_dir, "failed.jsonl")
        with open(fail_path, "w", encoding="utf-8") as ff:
            for r in failed:
                ff.write(json.dumps(r, ensure_ascii=False) + "\n")

    dt = time.monotonic() - t0
    update_status(args.snapshot, args.target, {
        "phase": "done",
        "total": len(items),
        "cached": written,
        "fetched_now": fetched,
        "skipped_source": skipped_source,
        "unavailable": skipped_unavail + unavail_now,
        "failed": len(failed),
        "elapsed_sec": round(dt, 1),
    })
    print(
        f"[done] target={args.target} manifest={written}/{len(items)} "
        f"fetched_now={fetched} unavail={unavail_now} failed={len(failed)} elapsed={dt:.1f}s",
        flush=True,
    )


if __name__ == "__main__":
    main()

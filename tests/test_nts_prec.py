#!/usr/bin/env python3
"""오프라인 단위·통합 시험: scripts/fetch/nts_prec_scraper.py & nts_prec_batch.py."""
import json
import os
import subprocess
import sys
import tempfile
import urllib.error
import xml.etree.ElementTree as ET
from unittest import mock

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
FETCH_DIR = os.path.join(ROOT, "scripts", "fetch")
sys.path.insert(0, FETCH_DIR)

import nts_prec_batch as batch
import nts_prec_scraper as nts


def test_rate_limiter_allows_sub_1_rps():
    lim = nts.RateLimiter(0.5)
    assert abs(lim.interval - 2.0) < 1e-9
    lim_hi = nts.RateLimiter(100.0)
    assert abs(lim_hi.interval - 0.05) < 1e-9


def test_build_xml_escapes_cdata_and_strips_ctrl_chars():
    rec = {
        "serial": "1001",
        "title": "제목]]>테스트\x00\x0b",
        "case_no": "대법원-2026-두-1\x1f",
        "date": "20261201",
        "court": "대법원",
        "evt_kind": "세무",
        "evt_kind_code": "10",
        "type": "국승",
        "gist": "요지]]>내용",
        "refs": "국세기본법 제1조",
        "ref_precs": "",
        "content": "본문]]>끝\x07",
    }
    xml_text = nts.build_xml(rec)
    root = ET.fromstring(xml_text)
    assert root.tag == "PrecService"
    assert root.findtext("사건명") == "제목]]>테스트"
    assert root.findtext("사건번호") == "대법원-2026-두-1"
    assert root.findtext("판례내용") == "본문]]>끝"
    assert root.findtext("법원종류코드") == "400201"


def test_resolve_dcm_id_stops_at_nts_redirect():
    class _FakeOpener:
        def open(self, req, timeout=30):
            raise urllib.error.HTTPError(
                req.full_url,
                302,
                "Found",
                {"Location": "https://taxlaw.nts.go.kr/qt/USEQTA002P.do?ntstDcmId=200000000000016870"},
                None,
            )

    with mock.patch("urllib.request.build_opener", return_value=_FakeOpener()):
        dcm_id = nts.resolve_dcm_id("613735")
    assert dcm_id == "200000000000016870", dcm_id

    handler = nts._StopAtNtsRedirect()
    req = nts.urllib.request.Request("https://www.law.go.kr/LSW/precInfoP.do?precSeq=613735&mode=0")
    assert handler.redirect_request(
        req, None, 302, "Found", {},
        "https://taxlaw.nts.go.kr/qt/USEQTA002P.do?ntstDcmId=123"
    ) is None


def test_batch_saves_xml_handles_statuses_and_resumes():
    with tempfile.TemporaryDirectory() as tmp:
        cat = os.path.join(tmp, "catalog.jsonl")
        staging = os.path.join(tmp, "staging")
        os.makedirs(staging, exist_ok=True)
        # 1000은 이미 저장되어 있어야 함(>200B)
        existing_xml = os.path.join(staging, "1000.xml")
        with open(existing_xml, "w", encoding="utf-8") as fh:
            fh.write("<PrecService>" + ("x" * 250) + "</PrecService>")

        rows = [
            {"serial": "1000", "source": "국세법령정보시스템"},
            {"serial": "1001", "source": "국세법령정보시스템"},
            {"serial": "1002", "source": "국세법령정보시스템"},
            {"serial": "1003", "source": "국세법령정보시스템"},
            {"serial": "1004", "source": "국세법령정보시스템"},
            {"serial": "1005", "source": "국세법령정보시스템"},
            {"serial": "9999", "source": "대법원"},
        ]
        with open(cat, "w", encoding="utf-8") as fh:
            for r in rows:
                fh.write(json.dumps(r, ensure_ascii=False) + "\n")

        seen_calls = []

        def fake_scrape(serial, evt=None, limiter=None):
            seen_calls.append(serial)
            if serial == "1001":
                return {
                    "serial": serial,
                    "status": nts.STATUS_OK,
                    "xml": nts.build_xml({
                        "serial": serial, "title": "사건1", "case_no": "대법원-2026-두-1",
                        "date": "20261201", "court": "대법원", "type": "국승",
                        "gist": "요지", "refs": "", "ref_precs": "", "content": "본문",
                    }),
                }
            if serial == "1002":
                return {"serial": serial, "status": nts.STATUS_EMPTY, "content": ""}
            if serial == "1003":
                return {"serial": serial, "status": nts.STATUS_NO_DCM_ID, "content": ""}
            if serial == "1004":
                return {"serial": serial, "status": nts.STATUS_API_FAIL, "msg": "err", "content": ""}
            raise RuntimeError("boom 502")

        with mock.patch.object(batch, "RETRY_BACKOFF", [0.0, 0.0]), \
                mock.patch.object(nts, "scrape", side_effect=fake_scrape):
            rc = batch.main([
                "--catalog", cat,
                "--staging", staging,
                "--rps", "20",
                "--workers", "1",
                "--max-consecutive-fails", "10",
            ])

        assert rc == 0
        assert "1000" not in seen_calls and "9999" not in seen_calls
        assert os.path.exists(os.path.join(staging, "nts_batch.DONE"))
        # 1001만 XML 저장됨
        out_1001 = os.path.join(staging, "1001.xml")
        assert os.path.exists(out_1001)
        assert ET.parse(out_1001).getroot().findtext("사건명") == "사건1"
        for bad in ("1002", "1003", "1004", "1005"):
            assert not os.path.exists(os.path.join(staging, bad + ".xml"))
        # .part 임시 파일이 남지 않아야 함
        assert not [f for f in os.listdir(staging) if f.endswith(".part")]

        fails = [
            json.loads(ln)
            for ln in open(os.path.join(staging, "nts_failed.jsonl"), encoding="utf-8")
        ]
        fail_map = {f["serial"]: f["kind"] for f in fails}
        assert fail_map == {
            "1002": "EMPTY",
            "1003": "NO_DCM_ID",
            "1004": "API_FAIL",
            "1005": "EXC",
        }, fail_map


def test_circuit_breaker_stops_early():
    with tempfile.TemporaryDirectory() as tmp:
        cat = os.path.join(tmp, "catalog.jsonl")
        staging = os.path.join(tmp, "staging")
        with open(cat, "w", encoding="utf-8") as fh:
            for i in range(10):
                fh.write(json.dumps({"serial": str(2000 + i), "source": "국세법령정보시스템"}, ensure_ascii=False) + "\n")

        def failing_scrape(serial, evt=None, limiter=None):
            import time
            time.sleep(0.01)
            raise RuntimeError("HTTP 502")

        with mock.patch.object(batch, "RETRY_BACKOFF", [0.0]), \
                mock.patch.object(nts, "scrape", side_effect=failing_scrape):
            rc = batch.main([
                "--catalog", cat,
                "--staging", staging,
                "--rps", "20",
                "--workers", "1",
                "--max-consecutive-fails", "3",
            ])
        assert rc == 2
        assert not os.path.exists(os.path.join(staging, "nts_batch.DONE"))
        prog = open(os.path.join(staging, "nts_progress.jsonl"), encoding="utf-8").read().splitlines()
        assert len(prog) == 3, f"expected stop at 3 fails, got {len(prog)}"


def test_isolated_python_help():
    res = subprocess.run(
        [sys.executable, "-I", os.path.join(FETCH_DIR, "nts_prec_batch.py"), "--help"],
        capture_output=True,
        text=True,
        check=False,
    )
    assert res.returncode == 0, res.stderr
    assert "--max-consecutive-fails" in res.stdout


if __name__ == "__main__":
    test_rate_limiter_allows_sub_1_rps()
    test_build_xml_escapes_cdata_and_strips_ctrl_chars()
    test_resolve_dcm_id_stops_at_nts_redirect()
    test_batch_saves_xml_handles_statuses_and_resumes()
    test_circuit_breaker_stops_early()
    test_isolated_python_help()
    print("test_nts_prec: ALL OK")

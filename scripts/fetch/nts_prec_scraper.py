#!/usr/bin/env python3
"""국세법령정보시스템 판례 본문 수집기: 판례일련번호 -> klaw PrecService XML (#349).

fetch_law.py가 DRF XML이 없는 출처('국세법령정보시스템') 판례 본문은
건너뛰는데, 그 본문을 이 수집기가 받는다. 일련번호 1건당 요청은 두 번이고,
두 요청 모두 전역 속도 제한(RateLimiter)에 차감된다.

  1. GET  https://www.law.go.kr/LSW/precInfoP.do?precSeq=<serial>&mode=0 (리다이렉트 중단)
     -> Location 헤더의 ntstDcmId만 추출하고 taxlaw.nts.go.kr JSP 페이지는 받지 않는다
  2. POST https://taxlaw.nts.go.kr/action.do  actionId=ASIQTB002PR01
     paramData={"dcmDVO":{"ntstDcmId":"<id>","mode":"0"}} (form-urlencoded)
     -> JSON: 메타데이터(dcmDVO) + HTML 본문(dcmHwpEditorDVOList[].dcmFleByte)

주의: taxlaw.nts.go.kr는 동시 요청이 쌓이면 502를 뱉는다(2026-12-13 실측:
50 동시에서 502 46%, 성공 처리량 상한 약 3 req/s). 그래서 기본 속도를
3 req/s로 두고, Referer 헤더는 보내지 않는다(보내면 차단 페이지를 받는다).
인증키(OC)를 쓰지 않는 경로라 키는 필요 없다.
"""
import html as htmllib
import json
import os
import re
import threading
import time
import urllib.error
import urllib.parse
import urllib.request

UA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0 Safari/537.36"
PREC_URL = "https://www.law.go.kr/LSW/precInfoP.do?precSeq={serial}&mode=0"
ACTION_URL = "https://taxlaw.nts.go.kr/action.do"
ACTION_ID = "ASIQTB002PR01"

STATUS_OK = "OK"
STATUS_EMPTY = "EMPTY_CONTENT"
STATUS_NO_DCM_ID = "NO_DCM_ID"
STATUS_API_FAIL = "API_FAIL"

_XML_CTRL_RE = re.compile(r"[\x00-\x08\x0b\x0c\x0e-\x1f]")

# ntstDcmClCd (문서구분, 코드 그룹 19378)
# ntstDcmDcsClCd (결정구분, 코드 그룹 19375)
DCS_MAP = {
    "01": "각하", "02": "채택", "03": "불채택", "04": "일부채택", "05": "기각",
    "06": "경정", "07": "인용", "08": "일부인용", "09": "재조사", "10": "국승",
    "11": "국패", "12": "일부국패", "13": "일부국승", "14": "합헌", "15": "위헌",
    "16": "헌법불합치", "19": "수범", "20": "지적", "22": "유죄", "23": "일부유죄",
    "24": "무죄", "99": "기타", "ZZ": "",
}

CL_CD_MAP = {
    "01": "사전답변", "02": "질의회신", "03": "과세기준자문", "04": "고시서면질의",
    "05": "과세적부", "06": "이의신청", "07": "심사청구", "08": "심판청구",
    "09": "판례", "10": "헌재", "11": "감사", "12": "부실", "13": "쟁점",
    "14": "납세자보호위원회심의사례", "20": "주요대법원판결", "21": "주요세법해석사례",
    "31": "해석정비", "32": "해석유보", "41": "법제처해석례",
}


class RateLimiter:
    """Strict global token pacing so outbound requests never exceed `rps`."""

    def __init__(self, rps: float):
        self.interval = 1.0 / max(0.1, min(rps, 20.0))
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


class _StopAtNtsRedirect(urllib.request.HTTPRedirectHandler):
    """www.law.go.kr -> taxlaw.nts.go.kr 리다이렉트는 따라가지 않고 Location만 읽는다."""

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        if "ntstDcmId=" in newurl or "taxlaw.nts.go.kr" in newurl:
            return None
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def http_get(url, limiter=None, timeout=30):
    if limiter is not None:
        limiter.acquire()
    req = urllib.request.Request(url, headers={"User-Agent": UA})
    with urllib.request.urlopen(req, timeout=timeout) as r:
        return r.geturl(), r.read()


def resolve_dcm_id(serial, limiter=None, timeout=30):
    if limiter is not None:
        limiter.acquire()
    req = urllib.request.Request(PREC_URL.format(serial=serial), headers={"User-Agent": UA})
    opener = urllib.request.build_opener(_StopAtNtsRedirect())
    try:
        with opener.open(req, timeout=timeout) as r:
            final_url = r.geturl()
            m = re.search(r"ntstDcmId=(\d+)", final_url)
            if m:
                return m.group(1)
            body = r.read().decode("utf-8", "replace")
            m = re.search(r"ntstDcmId=(\d+)", body)
            return m.group(1) if m else None
    except urllib.error.HTTPError as exc:
        if 300 <= exc.code < 400:
            loc = exc.headers.get("Location", "") if exc.headers else ""
            m = re.search(r"ntstDcmId=(\d+)", loc)
            return m.group(1) if m else None
        raise


def fetch_detail(ntst_dcm_id, limiter=None, timeout=30):
    if limiter is not None:
        limiter.acquire()
    param = json.dumps({"dcmDVO": {"ntstDcmId": ntst_dcm_id, "mode": "0"}}, ensure_ascii=False)
    body = urllib.parse.urlencode({"actionId": ACTION_ID, "paramData": param}).encode()
    req = urllib.request.Request(ACTION_URL, data=body, headers={
        "User-Agent": UA,
        "Content-Type": "application/x-www-form-urlencoded",
    })
    with urllib.request.urlopen(req, timeout=timeout) as r:
        return json.loads(r.read().decode("utf-8", "replace"))


def html_to_text(h):
    h = re.sub(r"<(script|style)[^>]*>.*?</\1>", " ", h, flags=re.S | re.I)
    h = re.sub(r"<br\s*/?>", "\n", h, flags=re.I)
    h = re.sub(r"</(p|div|tr|li|h\d)>", "\n", h, flags=re.I)
    h = re.sub(r"<[^>]+>", " ", h)
    h = htmllib.unescape(h)
    lines = [re.sub(r"[ \t\u00a0]+", " ", ln).strip() for ln in h.split("\n")]
    return "\n".join(ln for ln in lines if ln)


def _clean_xml_text(v):
    return _XML_CTRL_RE.sub("", v or "")


def cdata(v):
    return _clean_xml_text(v).replace("]]>", "]]]]><![CDATA[>")


def write_xml_atomic(out_path, xml_text):
    tmp = out_path + ".part"
    with open(tmp, "w", encoding="utf-8") as fh:
        fh.write(xml_text)
    os.replace(tmp, out_path)


def build_xml(rec):
    """klaw PrecService XML(15태그 세트). 기존 스냅샷 본문과 태그 구성이 같다."""
    parts = ['<?xml version="1.0" encoding="UTF-8"?><PrecService>']

    def tag(name, val, is_cdata=False):
        val = val or ""
        if is_cdata:
            parts.append("<%s><![CDATA[%s]]></%s>" % (name, cdata(val), name))
        else:
            parts.append("<%s>%s</%s>" % (name, htmllib.escape(_clean_xml_text(val)), name))

    tag("판례정보일련번호", rec["serial"])
    tag("사건명", rec["title"], True)
    tag("사건번호", rec["case_no"])
    tag("선고일자", rec["date"])
    tag("선고", "선고")
    tag("법원명", rec["court"])
    court_code = "400201" if (rec["court"] or "") == "대법원" else "400202"
    tag("법원종류코드", court_code)
    tag("사건종류명", rec.get("evt_kind") or "", True)
    tag("사건종류코드", rec.get("evt_kind_code") or "")
    tag("판결유형", rec["type"])
    tag("판시사항", rec["gist"], True)
    tag("판결요지", rec["gist"], True)
    tag("참조조문", rec["refs"], True)
    tag("참조판례", rec["ref_precs"], True)
    tag("판례내용", rec["content"], True)
    parts.append("</PrecService>")
    return "".join(parts)


def scrape(serial, evt=None, limiter=None):
    dcm_id = resolve_dcm_id(serial, limiter)
    if not dcm_id:
        return {"serial": serial, "status": STATUS_NO_DCM_ID, "content": ""}
    data = fetch_detail(dcm_id, limiter)
    if data.get("status") != "SUCCESS":
        return {"serial": serial, "status": STATUS_API_FAIL, "msg": str(data.get("message"))[:80], "content": ""}
    a = (data.get("data") or {}).get(ACTION_ID) or {}
    dvo = a.get("dcmDVO") or {}
    body_html = ""
    for it in a.get("dcmHwpEditorDVOList") or []:
        if it.get("dcmFleTy") == "html" and it.get("dcmFleByte"):
            body_html = it["dcmFleByte"]
            break
    content = html_to_text(body_html)
    case_no = (dvo.get("ntstDcmDscmCntn") or "").strip()
    court = case_no.split("-")[0].strip() if case_no else ""
    cl_cd = (dvo.get("ntstDcmClCd") or "").strip()
    refs = "<br/>".join(
        (it.get("ntstTextNm") or "").strip()
        for it in (a.get("dcmRltnStttList") or []) if (it.get("ntstTextNm") or "").strip()
    )
    ref_precs = "<br/>".join(
        (it.get("ntstDcmDscmCntn") or "").strip()
        for it in (a.get("trilPsagList") or [])
        if (it.get("ntstDcmDscmCntn") or "").strip() != case_no
    )
    rec = {
        "serial": serial,
        "status": STATUS_OK if content else STATUS_EMPTY,
        "ntstDcmId": dcm_id,
        "title": (dvo.get("ntstDcmTtl") or "").strip(),
        "case_no": case_no,
        "date": (dvo.get("ntstDcmRgtDt") or "").strip(),
        "court": court,
        "type": DCS_MAP.get((dvo.get("ntstDcmDcsClCd") or "").strip(), "판결") if cl_cd == "09" else CL_CD_MAP.get(cl_cd, cl_cd),
        "dcs_cl_cd": (dvo.get("ntstDcmDcsClCd") or "").strip(),
        "evt_kind": (evt or {}).get("kind_name", ""),
        "evt_kind_code": (evt or {}).get("kind_code", ""),
        "gist": (dvo.get("ntstDcmGistCntn") or "").strip(),
        "refs": refs,
        "ref_precs": ref_precs,
        "content": content,
        "clCd": cl_cd,
    }
    rec["xml"] = build_xml(rec)
    return rec


if __name__ == "__main__":
    import sys

    serials = sys.argv[1:] or ["613735"]
    lim = RateLimiter(1.0)
    for s in serials:
        try:
            rec = scrape(s, limiter=lim)
            print("== serial", s, rec["status"], "| content", len(rec.get("content", "")),
                  "| gist", len(rec.get("gist", "")), "| refs", len(rec.get("refs", "")))
            print("   title:", rec.get("title", "")[:80])
        except Exception as e:
            print("== serial", s, "ERROR", type(e).__name__, str(e)[:120])

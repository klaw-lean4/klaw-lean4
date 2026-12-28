//! 날짜·시각 처리 (#921: 유지보수 중단된 chrono 에서 time 으로 전환).
//!
//! 기존 chrono 호출부의 의미를 이 모듈 한곳에 모아 보존한다.
//! - `parse_date` 는 chrono `NaiveDate::parse_from_str(s, "%Y-%m-%d")` 의 관용을
//!   유지한다: 선행 공백, 부호 있는 연도, 1~2자리 월·일을 받고, 달력에 없는
//!   날짜와 뒤에 붙은 쓰레기는 거부한다. 연도는 1~4자리만 받는다
//!   (chrono 도 `02026-02-05` 를 거부했다).
//! - RFC3339 파싱은 time 의 `Rfc3339` 를 쓴다. 월말 윤초(`23:59:60`)는
//!   `:59.999999999` 로 접어 받고, 월말이 아닌 윤초는 거부한다(chrono 는
//!   나노초 1_000_000_000 으로 받았다). 자체 산출물 시각은 윤초를 만들지
//!   않는다.
//! - `parse_rfc3339_or_basic_offset` 은 chrono `%z` 보다 넓게 받는다:
//!   `+09` 2자리 오프셋, 소문자 `t`/공백 구분자, 소수 초 뒤 기본 오프셋.
//! - 날짜 표현 범위는 time 의 ±9999년이다. 오프셋 변환이 범위를 넘으면
//!   `checked_to_offset` 로 `None` 을 돌려 호출부가 오류·폴백으로 닫는다
//!   (`to_offset` 는 이 구간에서 패닉하므로 쓰지 않는다).

use time::format_description::well_known::Rfc3339;
use time::{Date, Duration, Month, OffsetDateTime, UtcOffset};

pub fn kst_offset() -> UtcOffset {
    UtcOffset::from_hms(9, 0, 0).expect("KST +09:00 is a valid offset")
}

pub fn date_from_ymd(year: i32, month: u32, day: u32) -> Option<Date> {
    let month = Month::try_from(u8::try_from(month).ok()?).ok()?;
    Date::from_calendar_date(year, month, u8::try_from(day).ok()?).ok()
}

fn digits(s: &str, max_len: usize) -> Option<i32> {
    if s.is_empty() || s.len() > max_len || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// chrono `parse_from_str(s, "%Y-%m-%d")` 와 같은 관용으로 날짜를 읽는다.
pub fn parse_date(s: &str) -> Option<Date> {
    let s = s.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let (sign, rest) = if let Some(r) = s.strip_prefix('+') {
        (1, r)
    } else if let Some(r) = s.strip_prefix('-') {
        (-1, r)
    } else {
        (1, s)
    };
    let mut parts = rest.split('-');
    let year = digits(parts.next()?, 4)?;
    let month = digits(parts.next()?, 2)?;
    let day = digits(parts.next()?, 2)?;
    if parts.next().is_some() {
        return None;
    }
    date_from_ymd(
        sign * year,
        u32::try_from(month).ok()?,
        u32::try_from(day).ok()?,
    )
}

pub fn format_date(d: Date) -> String {
    // chrono `%Y` 와 같이 부호를 제외하고 4자리로 채운다 (음수 연도 포함).
    let y = d.year();
    let sign = if y < 0 { "-" } else { "" };
    format!(
        "{sign}{:04}-{:02}-{:02}",
        y.unsigned_abs(),
        u8::from(d.month()),
        d.day()
    )
}

pub fn format_month_day(d: Date) -> String {
    format!("{:02}-{:02}", u8::from(d.month()), d.day())
}

pub fn format_datetime_min(dt: OffsetDateTime) -> String {
    format!(
        "{} {:02}:{:02}",
        format_date(dt.date()),
        dt.hour(),
        dt.minute()
    )
}

/// `YYYY-MM-DDTHH:MM:SS±HH:MM` (chrono `"%Y-%m-%dT%H:%M:%S%:z"` 와 같은 모양).
pub fn format_offset_seconds(dt: OffsetDateTime) -> String {
    let offset_secs = dt.offset().whole_seconds();
    let sign = if offset_secs < 0 { '-' } else { '+' };
    let abs = offset_secs.unsigned_abs();
    format!(
        "{}T{:02}:{:02}:{:02}{}{:02}:{:02}",
        format_date(dt.date()),
        dt.hour(),
        dt.minute(),
        dt.second(),
        sign,
        abs / 3600,
        (abs % 3600) / 60
    )
}

/// RFC3339 문자열 (chrono `DateTime::to_rfc3339` 와 같은 모양, 소수 초 포함).
pub fn format_rfc3339(dt: OffsetDateTime) -> String {
    dt.format(&Rfc3339)
        .unwrap_or_else(|_| format_offset_seconds(dt))
}

pub fn parse_rfc3339(s: &str) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(s, &Rfc3339).ok()
}

/// RFC3339 를 먼저 시도하고, chrono `"%Y-%m-%dT%H:%M:%S%z"` 가 받던
/// 콜론 없는 오프셋(`+0900`, `+09`)도 받는다.
pub fn parse_rfc3339_or_basic_offset(s: &str) -> Option<OffsetDateTime> {
    if let Some(dt) = parse_rfc3339(s) {
        return Some(dt);
    }
    // 꼬리 오프셋 부호 위치: 날짜 부분의 '-' 와 구분하려고 'T' 뒤에서 찾는다.
    let t_pos = s.find(['T', 't', ' '])?;
    let tail = &s[t_pos..];
    let sign_pos = tail.rfind(['+', '-'])? + t_pos;
    let offset = &s[sign_pos + 1..];
    if offset.is_empty() || !offset.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let normalized = match offset.len() {
        2 => format!("{}:00", &s[..sign_pos + 3]),
        4 => format!("{}:{}", &s[..sign_pos + 3], &s[sign_pos + 3..sign_pos + 5]),
        _ => return None,
    };
    parse_rfc3339(&normalized)
}

pub fn today_utc() -> Date {
    OffsetDateTime::now_utc().date()
}

pub fn now_kst() -> OffsetDateTime {
    // 현재 시각은 표현 범위 안이라 변환이 실패할 수 없다.
    to_kst(OffsetDateTime::now_utc()).expect("now is within representable range")
}

/// 오프셋을 KST 로 옮긴다. 로컬 날짜가 ±9999년을 넘으면 패닉 대신 None.
pub fn to_kst(dt: OffsetDateTime) -> Option<OffsetDateTime> {
    dt.checked_to_offset(kst_offset())
}

pub fn today_kst() -> Date {
    now_kst().date()
}

#[cfg(test)]
pub fn add_days(d: Date, days: i64) -> Option<Date> {
    d.checked_add(Duration::days(days))
}

pub fn sub_days_dt(dt: OffsetDateTime, days: i64) -> Option<OffsetDateTime> {
    dt.checked_sub(Duration::days(days))
}

/// Unix 초·나노초를 KST 오프셋 시각으로 바꾼다 (표현 범위 밖이면 None).
pub fn from_unix_kst(secs: i64, nanos: u32) -> Option<OffsetDateTime> {
    let total_nanos = (secs as i128) * 1_000_000_000 + nanos as i128;
    OffsetDateTime::from_unix_timestamp_nanos(total_nanos)
        .ok()
        .and_then(to_kst)
}

/// 날짜 자정(KST) 시각.
pub fn kst_midnight(d: Date) -> OffsetDateTime {
    d.with_hms(0, 0, 0)
        .expect("midnight is valid")
        .assume_offset(kst_offset())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_921_parse_date_preserves_chrono_leniency() {
        // Positive: chrono 가 받던 표기는 그대로 받는다.
        for (raw, want) in [
            ("2026-12-15", "2026-12-15"),
            ("2026-2-5", "2026-02-05"),
            ("26-02-05", "0026-02-05"),
            ("+2026-02-05", "2026-02-05"),
            (" 2026-12-15", "2026-12-15"),
            ("0000-01-01", "0000-01-01"),
            ("9999-12-31", "9999-12-31"),
            ("2024-02-29", "2024-02-29"),
        ] {
            assert_eq!(
                parse_date(raw).map(format_date).as_deref(),
                Some(want),
                "{raw}"
            );
        }
        // Negative: 달력에 없는 날짜·쓰레기·범위 밖은 거부한다.
        for raw in [
            "2026-02-30",
            "2023-02-29",
            "2026-13-01",
            "2026-00-10",
            "2026-12-00",
            "02026-02-05",
            "2026-12-15 ",
            "2026/12/15",
            "2026-12",
            "2026-12-15-01",
            "",
            "abcd-ef-gh",
        ] {
            assert_eq!(parse_date(raw), None, "{raw}");
        }
    }

    #[test]
    fn issue_921_rfc3339_kst_conversion_and_rejections() {
        // Positive: UTC 자정은 KST 같은 날 09:00, 전날 저녁 UTC 는 KST 다음 날.
        let dt = parse_rfc3339("2026-12-14T20:00:00Z").unwrap();
        let kst = dt.to_offset(kst_offset());
        assert_eq!(format_date(kst.date()), "2026-12-15");
        assert_eq!(format_month_day(kst.date()), "12-15");
        assert_eq!(format_datetime_min(kst), "2026-12-15 05:00");
        assert_eq!(format_offset_seconds(kst), "2026-12-15T05:00:00+09:00");
        // 소수 초와 소문자 t/z, 공백 구분자도 chrono 와 같이 받는다.
        assert!(parse_rfc3339("2026-12-15t00:00:00.123456789z").is_some());
        assert!(parse_rfc3339("2026-12-15 00:00:00+09:00").is_some());
        // Negative: 오프셋 없음·콜론 없는 오프셋·윤초·범위 밖은 거부한다.
        for raw in [
            "2026-12-15T00:00:00",
            "2026-12-15T00:00:00+0900",
            "2026-12-15T23:59:60Z",
            "2026-12-15T24:00:00Z",
            "2026-12-15",
        ] {
            assert_eq!(parse_rfc3339(raw), None, "{raw}");
        }
        // 기본 오프셋 폴백은 +0900/+09 만 추가로 받는다.
        let basic = parse_rfc3339_or_basic_offset("2026-12-15T00:00:00+0900").unwrap();
        assert_eq!(basic.unix_timestamp(), 1_797_260_400);
        assert!(parse_rfc3339_or_basic_offset("2026-12-15T00:00:00+09").is_some());
        assert_eq!(parse_rfc3339_or_basic_offset("2026-12-15T00:00:00"), None);
    }

    #[test]
    fn issue_921_kst_conversion_boundary_does_not_panic() {
        // UTC 9999-12-31 마지막 9시간은 KST 로 옮기면 10000년이 된다.
        // to_offset 은 여기서 패닉했으므로 checked 변환으로 None 이어야 한다.
        assert_eq!(from_unix_kst(253_402_268_400, 0), None);
        assert_eq!(from_unix_kst(253_402_300_799, 0), None);
        let ok = from_unix_kst(253_402_268_399, 0).unwrap();
        assert_eq!(format_offset_seconds(ok), "9999-12-31T23:59:59+09:00");
        let dt = parse_rfc3339("9999-12-31T23:59:59Z").unwrap();
        assert_eq!(to_kst(dt), None);
        // 음성 대조: 범위 안 변환은 그대로 된다.
        let dt = parse_rfc3339("2026-12-15T00:00:00Z").unwrap();
        assert_eq!(format_offset_seconds(to_kst(dt).unwrap()), "2026-12-15T09:00:00+09:00");
        // 월말 윤초는 접어 받고, 월말 아닌 윤초는 거부한다.
        assert!(parse_rfc3339("2026-12-31T23:59:60Z").is_some());
        assert!(parse_rfc3339("2026-12-15T23:59:60Z").is_none());
        // 음수 연도 포맷은 부호 제외 4자리.
        assert_eq!(format_date(date_from_ymd(-1, 1, 2).unwrap()), "-0001-01-02");
    }

    #[test]
    fn issue_921_date_arithmetic_boundaries() {
        let d = parse_date("2026-12-15").unwrap();
        assert_eq!(
            add_days(d, 30).map(format_date).as_deref(),
            Some("2027-01-14")
        );
        assert_eq!(
            add_days(d, -15).map(format_date).as_deref(),
            Some("2026-11-30")
        );
        // Negative: 표현 범위 끝에서는 넘침을 None 으로 드러낸다.
        assert_eq!(add_days(Date::MAX, 1), None);
        assert_eq!(Date::MAX.next_day(), None);
        assert_eq!(format_date(Date::MAX), "9999-12-31");
        // Unix 변환 왕복과 범위 밖 거부.
        let dt = from_unix_kst(1_797_260_400, 123).unwrap();
        assert_eq!(format_offset_seconds(dt), "2026-12-15T00:00:00+09:00");
        assert_eq!(dt.nanosecond(), 123);
        assert_eq!(from_unix_kst(i64::MAX, 0), None);
    }
}

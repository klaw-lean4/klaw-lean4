//! 이슈 #910: klaw-num LbRe 재스캔·karith 재귀 상한 회귀 시험.

use klaw_num::karith;
use klaw_num::kfine;
use std::time::{Duration, Instant};

#[test]
fn amounts_do_not_rescan_suffix_for_every_digit_position() {
    let long = "1 ".repeat(40_000);
    let t = Instant::now();
    assert!(kfine::amounts(&long).is_empty());
    assert!(t.elapsed() < Duration::from_secs(1), "amounts too slow: {:?}", t.elapsed());

    // `원` 이 있는 정상 입력은 그대로 읽는다.
    let got = kfine::amounts("과태료는 100원 입니다");
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].0, 100.into());
    assert_eq!((got[0].1, got[0].2), (5, 9));
}

#[test]
fn karith_parser_rejects_deep_nesting_without_stack_overflow() {
    let deep = format!("{}1+1{}", "[".repeat(20_000), "]".repeat(20_000));
    let (e, why) = karith::parse_expr(&deep, &[], false);
    assert!(e.is_none());
    assert_eq!(why.as_deref(), Some("depth"));

    let neg = format!("{}1", "- ".repeat(1000));
    let (e, why) = karith::parse_expr(&neg, &[], false);
    assert!(e.is_none());
    assert_eq!(why.as_deref(), Some("depth"));

    let flat = format!("{}1", "1+".repeat(1000));
    let (e, why) = karith::parse_expr(&flat, &[], false);
    assert!(e.is_none());
    assert_eq!(why.as_deref(), Some("depth"));

    let (e, why) = karith::parse_expr("1+2*3", &[], false);
    assert!(e.is_some(), "why={why:?}");
}

#[test]
fn phrases_skip_without_required_literals_and_handle_long_tokens() {
    let long_no_literals = "가".repeat(50_000);
    let t = Instant::now();
    assert!(karith::phrases(&long_no_literals, &[]).is_empty());
    assert!(t.elapsed() < Duration::from_secs(1), "phrases gate missing: {:?}", t.elapsed());

    let ok = format!("{}에 5원을 곱한 금액", "가".repeat(20_000));
    let ps = karith::phrases(&ok, &[]);
    assert_eq!(ps.len(), 1);
}

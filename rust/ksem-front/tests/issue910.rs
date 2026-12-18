//! 이슈 #910: ksem-front 중첩 괄호·선두 번호·style 재스캔·karith 재귀 상한 회귀 시험.

use ksem_front::karith;
use ksem_front::lexer::{clean, lex_refs};
use std::time::{Duration, Instant};

#[test]
fn deeply_nested_parentheses_in_lex_refs_are_linear() {
    let k = 40_000;
    let input = format!("{}가{}한다", "(".repeat(k), ")".repeat(k));
    let t = Instant::now();
    let l = lex_refs(&input, None);
    assert_eq!(l.s, "한다");
    assert!(t.elapsed() < Duration::from_secs(2), "lex_refs too slow: {:?}", t.elapsed());
}

#[test]
fn nested_paren_order_matches_pass_order() {
    // 안쪽 깊이 1(왼쪽부터) → 바깥 순서로 판정하고, 짝 없는 괄호는 남긴다.
    let l = lex_refs("신고(가(나(다(라를 포함한다))))하여야 한다", None);
    assert_eq!(l.s, "신고하여야 한다");
    assert_eq!(l.incl, vec!["라"]);

    let l = lex_refs("a((b)c", None);
    assert_eq!(l.s, "a(c");
}

#[test]
fn leading_number_bundle_stripping_is_linear() {
    let input = format!("{}신고할 것", "①".repeat(200_000));
    let t = Instant::now();
    assert_eq!(clean(&input, false), "신고할 것");
    assert!(t.elapsed() < Duration::from_secs(1), "clean too slow: {:?}", t.elapsed());
    // 여러 종류가 섞여도 종전과 같다.
    assert_eq!(clean("① 1. 가. 신고할 것", false), "신고할 것");
}

#[test]
fn unclosed_style_repeats_do_not_rescan_quadratically_and_closed_ones_are_removed() {
    let unclosed = "<style>".repeat(5000);
    let t = Instant::now();
    assert_eq!(clean(&unclosed, false), unclosed);
    assert!(t.elapsed() < Duration::from_secs(1), "style scan too slow: {:?}", t.elapsed());

    assert_eq!(
        clean("가<style>.a{color:red}</style>나<script>x=1</script>다", false),
        "가 나 다"
    );
    // 대소문자·공백 닫힘 태그도 원래 식과 같다.
    assert_eq!(clean("가<STYLE type='x'>a</STYLE >나", false), "가 나");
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

    // 정상 식은 그대로 파싱된다.
    let (e, why) = karith::parse_expr("1+2*3", &[], false);
    assert!(e.is_some(), "why={why:?}");
}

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

    // 정상 쌍이 많아도 열림마다 닫힘 전체를 순회하지 않는다.
    let pairs = "<style>x</style>가".repeat(30_000);
    let t = Instant::now();
    assert_eq!(clean(&pairs, false), vec!["가"; 30_000].join(" "));
    assert!(t.elapsed() < Duration::from_secs(1), "style pairs too slow: {:?}", t.elapsed());

    // 닫힘이 앞에 몰리고 미닫힘 열림이 뒤에 이어져도 이차가 되지 않는다.
    // 절대 상한만으로는 선형 회귀를 놓치므로 절반 크기와의 비율도 본다:
    // 선형이면 약 2배, 이차로 되돌아가면 약 4배가 된다.
    // 벽시계 지터(병렬 경합·스로틀링)가 한쪽에만 얹히는 간헐 실패를 줄이려고
    // 각 크기를 3회 재서 최소값을 쓴다. 최소값끼리 비교하면 바닥 여유도
    // 500ms에서 100ms로 줄일 수 있어 빠른 빌드의 이차 회귀 탐지가 살아난다.
    let measure_min = |input: &str| {
        (0..3)
            .map(|_| {
                let t = Instant::now();
                let _ = clean(input, false);
                t.elapsed()
            })
            .min()
            .unwrap()
    };
    let orphan_half = format!("{}{}", "</style>".repeat(15_000), "<style>".repeat(15_000));
    let half_elapsed = measure_min(&orphan_half);
    let orphan = format!("{}{}", "</style>".repeat(30_000), "<style>".repeat(30_000));
    let orphan_elapsed = measure_min(&orphan);
    assert!(orphan_elapsed < Duration::from_secs(5), "orphan tags too slow: {orphan_elapsed:?}");
    assert!(
        orphan_elapsed < half_elapsed * 3 + Duration::from_millis(100),
        "orphan tags scale superlinearly: half {half_elapsed:?}, full {orphan_elapsed:?}"
    );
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

/// 참조 복제 지수 폭주: 깊이는 얕아도 노드 수 상한에서 거부된다.
#[test]
fn karith_ref_duplication_is_node_bounded() {
    let mut exprs: Vec<karith::Expr> = Vec::new();
    exprs.push(karith::parse_expr("1+1", &exprs, false));
    assert!(exprs[0].0.is_some());
    let t = Instant::now();
    let mut rejected = None;
    for k in 1..32usize {
        let src = format!("⟦E{}⟧+⟦E{}⟧", k - 1, k - 1);
        let p = karith::parse_expr(&src, &exprs, false);
        if p.0.is_none() {
            rejected = Some(p.1.clone());
            break;
        }
        exprs.push(p);
    }
    assert!(t.elapsed() < Duration::from_secs(1), "ref duplication too slow: {:?}", t.elapsed());
    assert!(exprs.len() > 5 && exprs.len() < 32, "exprs {}", exprs.len());
    assert_eq!(rejected, Some(Some("depth".to_string())));
}

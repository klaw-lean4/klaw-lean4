//! PR #871 판정 리뷰 비차단 5건 회귀 시험.
//! 고치기 전에는 실패해야 한다.

use klaw_num::frac::Frac;
use klaw_num::karith;
use klaw_num::kcap::{self, CapsCache};
use klaw_num::kfine::{self, Ctx, Memo};
use klaw_num::laws::{Law, INVALID_CODE};
use num_bigint::BigInt;
use num_traits::One;
use serde_json::json;
use std::panic::{catch_unwind, AssertUnwindSafe};

fn bi(v: i64) -> BigInt {
    BigInt::from(v)
}

/// 비차단 1: 한도 채움 구간에 조 번호 숫자가 끼어도 한도를 놓치지 않고,
/// 다른 금액 문구는 여전히 삼키지 않는다.
#[test]
fn issue871_1_cap_gap_allows_article_number_but_not_another_amount() {
    let caps = kcap::caps_for(
        "기준은 100만원 이하의 범위에서 법 제5조에 따라 대통령령으로 정하는 기준",
        "기준",
        &mut CapsCache,
    );
    assert_eq!(caps.len(), 1, "조 번호가 낀 한도 문구를 놓침: {:?}", caps);

    // 앞 금액 문구가 뒤 금액 문구를 삼켜 한도로 잡으면 안 된다.
    let caps = kcap::caps_for(
        "기준은 100만원 이하의 범위에서 200만원 이하의 범위에서 대통령령으로 정하는 기준",
        "기준",
        &mut CapsCache,
    );
    assert!(
        caps.iter().all(|c| c.bounds.iter().all(|b| b.2 != klaw_num::frac::Frac::from_i64(1_000_000))),
        "앞 금액 100만원이 뒤 문구를 삼켜 한도가 됨: {:?}",
        caps
    );
}

/// 비차단 2: 이름 뒤 `인`·`만`·`부터` 경계가 낱말 중간에서 통과하지 않는다.
#[test]
fn issue871_2_name_boundary_not_inside_word() {
    for text in [
        "기준은 100분의 20 이하의 범위에서 대통령령으로 정하는 기준인원",
        "기준은 100분의 20 이하의 범위에서 대통령령으로 정하는 기준부분",
        "기준은 100분의 20 이하의 범위에서 대통령령으로 정하는 기준만료",
    ] {
        let caps = kcap::caps_for(text, "기준", &mut CapsCache);
        assert!(caps.is_empty(), "낱말 중간 경계로 한도를 잡음: {text} -> {:?}", caps);
    }
    for text in [
        "기준은 100분의 20 이하의 범위에서 대통령령으로 정하는 기준인 경우에는 적용한다.",
        "기준은 100분의 20 이하의 범위에서 대통령령으로 정하는 기준만 적용한다.",
        "기준은 100분의 20 이하의 범위에서 대통령령으로 정하는 기준부터 적용한다.",
        "기준은 100분의 20 이하의 범위에서 대통령령으로 정하는 기준인으로 본다.",
    ] {
        let caps = kcap::caps_for(text, "기준", &mut CapsCache);
        assert_eq!(caps.len(), 1, "정상 경계에서 한도를 놓침: {text} -> {:?}", caps);
    }
}

/// 비차단 3: `뿐`·`밖에`·`만큼` 꼬리 금액을 읽고, 글머리표 뒤 다른 절의
/// `삭제`를 음수 부호로 오인하지 않는다.
#[test]
fn issue871_3_won_tail_and_bullet_delete() {
    for t in [
        "100만원뿐인 과태료",
        "100만원밖에 부과하지 않는다",
        "100만원만큼 부과한다",
    ] {
        let a: Vec<BigInt> = kfine::amounts(t).into_iter().map(|x| x.0).collect();
        assert_eq!(a, vec![bi(1_000_000)], "정상 금액 꼬리를 놓침: {t}");
    }
    assert!(kfine::amounts("100만원금을 기준으로 한다.").is_empty());

    let a: Vec<BigInt> = kfine::amounts("- 100만원 이하: 제1호 규정을 삭제한 경우")
        .into_iter()
        .map(|x| x.0)
        .collect();
    assert_eq!(a, vec![bi(1_000_000)], "글머리표 뒤 삭제 절을 음수로 오인함");
    // 감액 문맥의 음수는 계속 제외한다.
    assert!(kfine::amounts("- 100원을 감액한다").is_empty());
}

/// 비차단 4: 공백 섞인 구분선과 굵은 선 `┃` 상자를 표로 탈락시키지 않는다.
#[test]
fn issue871_4_box_spaced_rule_and_heavy_bar() {
    let bx = "┌───────────┐\n│ A = B + C │\n│ ─ ─ ─ ─ ─ │\n│ D = A + 1 │\n└───────────┘";
    let lines = karith::box_lines(bx).expect("공백 섞인 구분선 상자가 table 로 탈락함");
    assert!(lines.iter().any(|l| l.contains("A = B")), "{lines:?}");

    let bx = "┌───────────┐\n┃ A = B + C ┃\n┃ D = A + 1 ┃\n└───────────┘";
    let lines = karith::box_lines(bx).expect("┃ 상자가 table 로 탈락함");
    assert!(lines.iter().any(|l| l.contains("A = B")), "{lines:?}");

    let bx = "┌───────────┐\n│ A = B + C │\n┃━━━━━━━━━━━┃\n│ D = A + 1 │\n└───────────┘";
    assert!(karith::box_lines(bx).is_some(), "┃ 구분선 상자가 table 로 탈락함");

    let bx = "┌───────────┐\n│ A = B + C │\n─ ─ ─ ─ ─ ─\n│ D = A + 1 │\n└───────────┘";
    assert!(karith::box_lines(bx).is_some(), "공백 섞인 구분선 상자가 table 로 탈락함");

    // 칸이 갈린 상자는 여전히 표다.
    let bx = "┌───────────┐\n│ A │ B │\n└───────────┘";
    assert!(karith::box_lines(bx).is_none(), "칸 갈린 상자를 표로 보지 않음");
}

/// 독립 리뷰 5: `karith::phrases` 가 문장 주어·용언을 변수에 삼키지 않고,
/// 숫자 피연산자 앞 한정어를 변수로 둔갑시키지 않으며, 깨진 토큰·센티널을 걸러낸다.
#[test]
fn issue871_5_karith_phrases_sentence_boundary_and_broken_tokens() {
    let cs = karith::phrases("수수료는 기준금액의 100분의 20으로 한다", &[]);
    assert_eq!(cs.len(), 1);
    assert_eq!(karith::variables(Some(&cs[0].expr)), vec!["기준금액".to_string()]);

    let cs = karith::phrases("기준 금액의 100분의 20", &[]);
    assert_eq!(cs.len(), 1);
    assert_eq!(karith::variables(Some(&cs[0].expr)), vec!["기준 금액".to_string()]);

    for s in ["해당 100만원의 백분의 20", "금액은 100만원의 백분의 20"] {
        let cs = karith::phrases(s, &[]);
        assert_eq!(cs.len(), 1, "{s}");
        assert!(
            karith::variables(Some(&cs[0].expr)).is_empty(),
            "숫자 피연산자가 변수로 바뀜({s}): {:?}",
            cs[0].expr
        );
    }

    let cs = karith::phrases("1억 2천만원의 100분의 20", &[]);
    assert_eq!(cs.len(), 1);
    assert!(karith::variables(Some(&cs[0].expr)).is_empty(), "{:?}", cs[0].expr);

    let cs = karith::phrases("기준금액에 만원을 더한 금액", &[]);
    assert_eq!(cs.len(), 1);
    assert_eq!(karith::show(Some(&cs[0].expr)), "(기준금액 + 10000원)");

    assert!(karith::phrases("금액⟧에 2를 곱한 금액", &[]).is_empty());
    assert!(karith::phrases("1.2.3에 2를 곱한 금액", &[]).is_empty());
    for bad in ["1.2.3％+4", "１.２.３+4", "1.2.3퍼센트+4", "100분의1.2.3+4", "금액⟦E+1"] {
        assert!(karith::tokens(bad).is_none(), "깨진 토큰이 통과함: {bad}");
    }
}

/// 독립 리뷰 6: `kfine` 복합 단위(`1천5백억원`, `2천500만원`), 명시적 과태료 상한,
/// 금액 꼬리(`인`/`일`/`임`), 쉼표 병렬 과태료 절을 놓치지 않는다.
#[test]
fn issue871_6_kfine_compound_units_caps_and_clauses() {
    assert_eq!(kfine::won_checked("1천5백억"), Ok(bi(150_000_000_000)));
    assert_eq!(kfine::won_checked("2천500만"), Ok(bi(25_000_000)));
    assert!(kfine::won_checked("1백5천만").is_err());
    let comp: Vec<BigInt> = kfine::amounts("1천5백억원과 2천500만원의 과태료")
        .into_iter()
        .map(|x| x.0)
        .collect();
    assert_eq!(comp, vec![bi(150_000_000_000), bi(25_000_000)]);

    assert_eq!(
        kfine::fine_caps("위반금액 5백만원 이하시 100만원 이하의 과태료를 부과한다"),
        vec![bi(1_000_000)]
    );
    assert_eq!(
        kfine::fine_caps("과태료 금액은 500만원 이하로 한다"),
        vec![bi(5_000_000)]
    );
    assert_eq!(
        kfine::fine_caps("수입 미신고 시 500만원의 과태료를 부과한다"),
        vec![bi(5_000_000)]
    );

    let a: Vec<BigInt> = kfine::amounts("100만원인 경우와 200만원일 때")
        .into_iter()
        .map(|x| x.0)
        .collect();
    assert_eq!(a, vec![bi(1_000_000), bi(2_000_000)]);
    assert!(kfine::amounts("100만원인원").is_empty());

    let lf: Vec<BigInt> = kfine::local_fines("과태료, 수수료는 각각 100만원과 200만원으로 한다.", "과태료")
        .into_iter()
        .map(|x| x.0)
        .collect();
    assert_eq!(lf, vec![bi(1_000_000), bi(2_000_000)]);
}

/// 독립 리뷰 7: 홑따옴표·범위 한정 약칭 정의를 항·별표로 전파하고,
/// 인용 상한과 조문 전체 상한이 다를 때 `ambiguous` 를 남긴다.
#[test]
fn issue871_7_kfine_alias_propagation_and_cited_bcaps_ambiguity() {
    let parent = Law::from_value(&json!({
        "id": "P", "name": "식품위생법", "kind": "법률", "context": false,
        "articles": [{
            "code": 101_000, "title": "과태료", "deleted": false,
            "text": "제101조(과태료) ① 위반한 자에게는 1천만원 이하의 과태료를 부과한다. ② 다른 위반에는 500만원 이하의 과태료를 부과한다.",
            "paras": [
                { "no": 1, "text": "① 위반한 자에게는 1천만원 이하의 과태료를 부과한다.", "items": [] },
                { "no": 2, "text": "② 다른 위반에는 500만원 이하의 과태료를 부과한다.", "items": [] }
            ]
        }],
        "annexes": []
    }));
    let dec = Law::from_value(&json!({
        "id": "D", "name": "위생관리규정", "kind": "대통령령", "context": false,
        "articles": [{
            "code": 10_000, "title": "과태료의 부과기준", "deleted": false,
            "text": "제10조(과태료의 부과기준) ① 「식품위생법」(이하 이 조에서 '법'이라 한다)에 따른 기준을 정한다. ② 법 제101조제2항에 따른 과태료의 부과기준은 별표 1과 같다.",
            "paras": [
                { "no": 1, "text": "① 「식품위생법」(이하 이 조에서 '법'이라 한다)에 따른 기준을 정한다.", "items": [] },
                { "no": 2, "text": "② 법 제101조제2항에 따른 과태료의 부과기준은 별표 1과 같다.", "items": [] }
            ]
        }],
        "annexes": [{
            "kind": 1, "code": 1000,
            "title": "과태료의 부과기준(제10조제2항 관련)",
            "text": "┌──────┬──────────┐\n│ 위반행위 │ 과태료 금액 │\n├──────┼──────────┤\n│ 가. 법 제101조제2항 위반 │ 600만원 │\n└──────┴──────────┘"
        }]
    }));
    let laws = vec![parent, dec];
    let ctx = Ctx::new(&laws);
    let mut memo = Memo::default();
    let recs = kfine::law_fines(&ctx, &mut memo, 1);
    assert!(!recs.is_empty(), "약칭 전파로 별표 과태료 기록이 생성되어야 함");
    let dumped = format!("{recs:?}");
    assert!(dumped.contains("5000000"), "제101조제2항 상한 500만원이 연결되지 않음: {dumped}");
    drop(ctx);

    // 조례 과태료: 본문 인용 상한(500만원)과 근거법 과태료 조문 전체 상한(1천만원·500만원)이 다르면 ambiguous 표시
    let ord = Law::from_value(&json!({
        "id": "O", "name": "서울특별시 위생 조례", "kind": "조례", "context": false,
        "articles": [{
            "code": 15_000, "title": "과태료", "deleted": false,
            "text": "제15조(과태료) 「식품위생법」 제101조제2항에 따라 600만원 이하의 과태료를 부과한다.",
            "paras": []
        }],
        "annexes": []
    }));
    let parent2 = laws.into_iter().next().unwrap();
    let laws2 = vec![parent2, ord];
    let ctx2 = Ctx::new(&laws2);
    let mut memo2 = Memo::default();
    let recs2 = kfine::law_fines(&ctx2, &mut memo2, 1);
    let dumped2 = format!("{recs2:?}");
    assert!(dumped2.contains("Bool(true)"), "인용 상한과 근거 상한 불일치 시 ambiguous 가 true 여야 함: {dumped2}");
}

/// 독립 리뷰 8: `Frac::to_f64` 비정규 구간이 2단계 반올림으로 절반 경계를 잘못 넘기지 않는다.
#[test]
fn issue871_8_frac_subnormal_single_rounding() {
    let min_sub = f64::from_bits(1);
    let two_sub = f64::from_bits(2);

    // (2^125 + 1) / 2^1200 = (1/2 + 2^-126) * 2^-1074 > 0.5 ulp -> 2^-1074
    let f1 = Frac::new((BigInt::one() << 125usize) + 1, BigInt::one() << 1200usize);
    assert_eq!(f1.to_f64().to_bits(), min_sub.to_bits());

    // (3 * 2^53 - 1) / 2^1128 = (1.5 - 2^-54) * 2^-1074 < 1.5 ulp -> 2^-1074
    let f2 = Frac::new((BigInt::from(3) << 53usize) - 1, BigInt::one() << 1128usize);
    assert_eq!(f2.to_f64().to_bits(), min_sub.to_bits());

    // 정확히 1.5 ulp -> 짝수 쪽 반올림으로 2 * 2^-1074
    let f3 = Frac::new(BigInt::from(3) << 53usize, BigInt::one() << 1128usize);
    assert_eq!(f3.to_f64().to_bits(), two_sub.to_bits());
}

/// 독립 리뷰 9: `kcap` 경계(`으뜸`, `같은 항로`), `범위에서` 뒤 하한 보존,
/// 다중 조문 사슬(`법 제5조 및 제6조제1항, 제2항`), `같은 조 제0항` 무효 처리.
#[test]
fn issue871_9_kcap_boundaries_multi_article_chain_and_zero_para() {
    assert!(
        kcap::caps_for(
            "기준은 100분의 20 이하의 범위에서 대통령령으로 정하는 기준으뜸",
            "기준",
            &mut CapsCache
        )
        .is_empty()
    );
    let caps = kcap::caps_for(
        "비율은 100분의 10을 초과하는 범위에서 100분의 20 이하의 범위에서 대통령령으로 정하는 비율",
        "비율",
        &mut CapsCache,
    );
    assert_eq!(caps.len(), 1, "{caps:?}");
    assert_eq!(caps[0].bounds.len(), 2, "초과하는 범위에서 하한이 소실됨: {:?}", caps[0].bounds);

    let asg = kcap::assignments(
        "법 제5조 및 제6조제1항, 제2항에 따른 기준은 100분의 10으로 한다.",
    );
    assert!(
        asg.iter().any(|(_, loc, _)| *loc == (6000, 2, 0)),
        "다중 조문 사슬에서 제2항이 제6조제2항으로 매핑되지 않음: {asg:?}"
    );
    assert!(
        !asg.iter().any(|(_, loc, _)| *loc == (5000, 2, 0)),
        "제2항이 앞선 제5조로 잘못 매핑됨: {asg:?}"
    );

    let asg_zero = kcap::assignments(
        "법 제5조제1항에 따른 기준 및 같은 조 제0항에 따른 기준은 100분의 10으로 한다.",
    );
    assert!(
        asg_zero.iter().any(|(_, loc, _)| loc.1 == INVALID_CODE),
        "같은 조 제0항이 전체 조문(0)으로 오인됨: {asg_zero:?}"
    );

    // "같은 항로"는 `definitions` 의 "같은 항" 자기참조가 아니다(받침 있는 `항` 뒤 `로`는 합성어 `항로`).
    let defs_route = kcap::definitions(
        "법 제5조제1항에서 “대통령령으로 정하는 기준”이란 100분의 20을 말한다. 같은 항로를 따라 “대통령령으로 정하는 비율”이란 100분의 30을 말한다.",
    );
    assert_eq!(defs_route.len(), 2, "{defs_route:?}");
    assert_eq!(defs_route[1].1, None, "같은 항로가 앞 참조 위치를 이어받음: {:?}", defs_route[1]);
    assert_eq!(defs_route[1].3, Some("noLawRef"));

    let defs_same = kcap::definitions(
        "법 제5조제1항에서 “대통령령으로 정하는 기준”이란 100분의 20을 말하고, 같은 항에서 “대통령령으로 정하는 한도”란 100분의 30을 말한다.",
    );
    assert_eq!(defs_same.len(), 2, "{defs_same:?}");
    assert_eq!(defs_same[1].1, Some((5000, 1, 0)));
}

/// 독립 리뷰 10: 문맥 전용(`context`) 입력이어도 잘못된 조·항 번호는 건너뛰기 전에 거부한다.
#[test]
fn issue871_10_laws_context_skeleton_validates_locations() {
    let bad_art = json!({
        "id": "C1", "name": "문맥법", "kind": "법률", "context": "제1조",
        "articles": [{
            "title": "제0조", "deleted": false, "paras": [], "text": "제0조 본문"
        }],
        "annexes": []
    });
    assert!(
        catch_unwind(AssertUnwindSafe(|| Law::from_value(&bad_art))).is_err(),
        "문맥 골격 건너뛰기가 제0조 검증을 우회함"
    );

    let bad_para = json!({
        "id": "C2", "name": "문맥법", "kind": "법률", "context": "제1조",
        "articles": [{
            "code": 2000, "title": "목적", "deleted": false,
            "paras": [{ "no": "0", "text": "잘못된 항", "items": [] }],
            "text": "제2조 본문"
        }],
        "annexes": []
    });
    assert!(
        catch_unwind(AssertUnwindSafe(|| Law::from_value(&bad_para))).is_err(),
        "문맥 골격 건너뛰기가 항 번호 0 검증을 우회함"
    );
}

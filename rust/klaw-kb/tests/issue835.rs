//! 이슈 #835 재현 테스트: 부사 폐쇄류, 표준 용어·관형형 치환 거부.
use klaw_kb::gate::{validate_noun, validate_sub};
use klaw_kb::model::REL_SYNONYM;

#[test]
fn adverbial_eojeols_are_not_noun_candidates() {
    for w in [
        "각각",
        "계속",
        "다시",
        "매년",
        "매월",
        "매일",
        "모두",
        "미리",
        "즉시",
        "지체없이",
        "최대한",
        "서로",
    ] {
        assert!(validate_noun(w, false).is_some(), "{w}");
    }
    // 명사·부사 양쪽으로 쓰이는 항목은 의도적으로 남긴다.
    for w in ["월할", "일할", "지체", "상호", "역할"] {
        assert_eq!(validate_noun(w, false), None, "{w}");
    }
}

#[test]
fn standard_term_and_adnominal_substitutions_are_rejected() {
    assert!(validate_sub("징계", "징벌", REL_SYNONYM, false, 1).is_some());
    assert!(validate_sub("새로운", "신규", REL_SYNONYM, false, 1).is_some());
    assert!(validate_sub("자연스러운", "자연", REL_SYNONYM, false, 1).is_some());
    // 명사→명사 동의어는 그대로 허용한다.
    assert_eq!(validate_sub("지급", "지불", REL_SYNONYM, false, 1), None);
}

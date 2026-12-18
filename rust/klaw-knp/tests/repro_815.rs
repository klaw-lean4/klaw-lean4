//! 이슈 #815 재현 시험(공개 API 만 쓴다). 수정 전 `develop` 소스에서도 그대로 돌려 실패를 재는 데 쓴다.

use klaw_knp::np::{self, np_key, Ir, Res, K};
use klaw_knp::store::Store;
use std::path::PathBuf;

fn tmpdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("klaw_knp_repro815_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn s(x: &str) -> Ir {
    Ir::S(x.to_string())
}

fn d(pairs: Vec<(&str, Ir)>) -> Ir {
    Ir::D(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

#[test]
fn flush_success_clears_pending() {
    let dir = tmpdir("flush");
    let db = dir.join("knp.sqlite");
    let mut st = Store::open(&db, "test-model-815").unwrap();
    for i in 0..kas_morph_batch() {
        st.put_morph(&format!("본문{i}"), 0, "Qref", &Some(vec![(K::N, "본문".to_string())]));
    }
    assert_eq!(
        st.pending_len(),
        0,
        "flush 가 성공했는데도 pending 이 남아 다음 입력마다 전건을 다시 넣습니다"
    );
    st.put_morph("마지막", 0, "Qref", &None);
    assert_eq!(
        st.flush().unwrap(),
        1,
        "flush 반환값이 이미 저장한 건수까지 다시 세었습니다"
    );
    assert_eq!(st.pending_len(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 캐시가 스스로 비우는 배치 크기(512). 구현 상수를 시험에서 직접 참조할 수 없어 여기 적는다.
fn kas_morph_batch() -> usize {
    512
}

#[test]
fn failed_grammar_result_is_not_trusted_from_cache() {
    let dir = tmpdir("gramfail");
    let db = dir.join("knp.sqlite");
    let units = vec![(K::N, "승인".to_string())];
    let fail = Res { ok: false, why: Some("grammar"), readings: vec![], heads: vec![], truncated: false };
    {
        let mut st = Store::open(&db, "test-model-815-fail").unwrap();
        st.put_gram(&units, &fail);
        st.flush().unwrap();
    }
    let mut st = Store::open(&db, "test-model-815-fail").unwrap();
    assert!(
        st.get_gram(&units).is_none(),
        "실패 결과가 단위 대조 없이 캐시에서 그대로 최종 결과가 되었습니다"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn np_key_does_not_merge_different_values() {
    let comma = d(vec![("a", s("x,b=y"))]);
    let two = d(vec![("a", s("x")), ("b", s("y"))]);
    assert_ne!(
        np_key(&comma),
        np_key(&two),
        "값 안의 구분자가 이스케이프되지 않아 서로 다른 dict 가 한 열쇠로 접혔습니다: {}",
        np_key(&comma)
    );

    let text = s("[a,b]");
    let list = Ir::L(vec![s("a"), s("b")]);
    assert_ne!(
        np_key(&text),
        np_key(&list),
        "문자열과 목록이 같은 열쇠가 되었습니다: {}",
        np_key(&text)
    );
}

#[test]
fn ir_dict_equality_keeps_duplicate_keys_apart() {
    let dup = d(vec![("k", s("1")), ("k", s("1"))]);
    let other = d(vec![("k", s("1")), ("x", s("1"))]);
    assert_ne!(
        dup, other,
        "중복 열쇠 dict 와 다른 열쇠 dict 가 같은 값으로 판정되었습니다(읽기 중복 제거에서 사라집니다)"
    );
}

#[test]
fn units_cache_rejects_out_of_range_placeholder() {
    // 인용이 1개뿐인 본문에 100번 자리표시자가 든 단위가 캐시되어 있으면, finish 가 되돌릴 수 없어
    // 제어 문자가 든 표기가 최종 결과에 남는다.
    let body = "승인 Qrefa";
    let units = vec![(K::N, "승인\u{1}100\u{1}".to_string())];
    assert!(
        !np::units_match_body(&units, body, 1, "Qref"),
        "인용 개수를 넘는 자리표시자가 든 캐시 값이 그대로 통과했습니다"
    );
}

#[test]
fn units_cache_rejects_particle_unit() {
    // 단위 열은 형태소 층이 만든 것이므로 동사(V) 단위를 담을 수 없다(만들면 None 이 된다).
    let units = vec![(K::V, "승인하다".to_string())];
    assert!(
        !np::units_match_body(&units, "승인하다", 0, "Qref"),
        "이 층이 만들 수 없는 동사 단위가 캐시 대조를 통과했습니다"
    );
}

#[test]
fn gram_cache_requires_every_unit_occurrence() {
    let units = vec![(K::N, "승인".to_string()), (K::Gen, "의".to_string()), (K::N, "승인".to_string())];
    let once = vec![d(vec![("head", s("승인"))])];
    assert!(
        !np::readings_match_units(&units, &once),
        "같은 표기가 두 번 필요한 단위 열에 한 번만 든 읽기가 통과했습니다"
    );
    let twice = vec![d(vec![("head", s("승인")), ("gen", Ir::L(vec![d(vec![("head", s("승인"))])]))])];
    assert!(np::readings_match_units(&units, &twice), "정상 읽기를 거부했습니다");
}

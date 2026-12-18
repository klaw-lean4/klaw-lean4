//! ksem 문장층 앞단의 Rust 판 (#180).
//!
//! `ksem/ksem.py` 의 clean·sentences·clauses·lex_refs·lex_pred·_compute_tags·GRAMMAR·K-최선 의미 평가·IR 과
//! `ksem/karith.py`(산술 IR), `ksem/ktax.py` 의 `krw` 를 옮겼습니다. Earley 인식과 공유 포리스트는
//! `ksem-earley` 를 씁니다. 같은 입력에서 파이썬과 같은 결과(dict 의 키 순서까지)를 냅니다.
pub mod analyze;
pub mod eval;
pub mod gpu_client;
pub mod grammar;
pub mod karith;
pub mod knorm;
pub mod kterm;
pub mod lexer;
#[macro_use]
pub mod py;
pub mod prov;
mod pytables;

pub use analyze::{
    analyze_clause, analyze_cleaned_item, analyze_cleaned_text, analyze_item, analyze_item_with_table,
    analyze_text, analyze_text_with_table,
};
pub use gpu_client::{
    gpu_earley_stats, gpu_earley_stats_json, gpu_mode_active, prewarm_earley_for_cleaned_units,
    shutdown_gpu_worker,
};
pub use lexer::clean;
pub use prov::{analyze_item_with_prov, analyze_item_with_prov_table, analyze_text_with_prov, analyze_text_with_prov_table, Provenance12};
pub use py::V;

/// 오류 응답 한 줄(`{"err": ...}`).
pub fn err_line(msg: &str) -> String {
    let mut s = String::new();
    dict! {"err" => V::s(msg)}.dumps(&mut s);
    s
}

/// 한 줄 요청을 처리해 결과 JSON 한 줄을 돌려준다.
/// 요청: `{"op": "text"|"item"|"clean"|"karith", "text": str, "article": bool}` (article 은 text·clean 에만).
/// `op` 를 생략한 옛 호출자(문장 회귀 검사 등)는 `text` 로 본다. `text` 와 `op`·`article` 의
/// 타입이 틀리거나 `text` 가 없으면 빈 입력으로 조용히 처리하지 않고 `err` 를 돌려준다.
/// 응답: text → `{"out": [절 결과...]}`, item → `{"ok": bool, "res": {...}}`, clean → `{"out": str}`,
/// karith → 산술 함수(is_arith, parse_expr, phrases, formulas, has_table)를 글 하나에 바로 돌린 값(시험용).
pub fn handle(line: &str) -> String {
    let req: serde_json::Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return err_line(&e.to_string()),
    };
    let Some(obj) = req.as_object() else {
        return err_line("요청은 JSON 객체여야 한다");
    };
    let op = match obj.get("op") {
        None => "text",
        Some(serde_json::Value::String(s)) => s.as_str(),
        Some(_) => return err_line("op 는 문자열이어야 한다"),
    };
    let text = match obj.get("text") {
        Some(serde_json::Value::String(s)) => s.as_str(),
        Some(_) => return err_line("text 는 문자열이어야 한다"),
        None => return err_line("text 필드가 없다"),
    };
    let article = match obj.get("article") {
        None => false,
        Some(serde_json::Value::Bool(b)) => *b,
        Some(_) => return err_line("article 은 불리언이어야 한다"),
    };
    let v = match op {
        "text" => dict! {"out" => V::List(analyze_text(text, article))},
        "item" => {
            let (ok, r) = analyze_item(text);
            dict! {"ok" => V::Bool(ok), "res" => r}
        }
        "prov_text" => {
            let pairs = analyze_text_with_prov(text, article);
            let mut outs = Vec::with_capacity(pairs.len());
            let mut provs = Vec::with_capacity(pairs.len());
            for (r, p) in pairs {
                outs.push(r);
                provs.push(p.to_v());
            }
            dict! {"out" => V::List(outs), "prov" => V::List(provs)}
        }
        "prov_item" => {
            let (ok, r, p) = analyze_item_with_prov(text);
            dict! {"ok" => V::Bool(ok), "res" => r, "prov" => p.to_v()}
        }
        "clean" => dict! {"out" => V::s(&clean(text, article))},
        "karith" => {
            let (e, why) = karith::parse_expr(text, &[], true);
            dict! {"is_arith" => V::Bool(karith::is_arith(text)), "parse_expr" => V::List(vec![e.unwrap_or(V::Null), V::opt_s(&why)]),
                "phrases" => V::List(karith::phrases(text, &[])), "formulas" => V::List(karith::formulas(text)),
                "has_table" => V::Bool(karith::has_table(text))}
        }
        _ => dict! {"err" => V::s("unknown op")},
    };
    let mut s = String::new();
    v.dumps(&mut s);
    s
}

#[cfg(test)]
mod tests {
    use super::handle;

    fn parsed(line: &str) -> serde_json::Value {
        serde_json::from_str(&handle(line)).unwrap()
    }

    #[test]
    fn malformed_requests_return_err_instead_of_silent_defaults() {
        for line in [
            "123",
            "null",
            "[]",
            "{}",
            "{\"op\":\"text\",\"text\":123}",
            "{\"op\":\"clean\",\"text\":\"…\",\"article\":\"yes\"}",
            "{\"op\":123,\"text\":\"가\"}",
            "{\"op\":\"text\"}",
            "{\"op\":\"item\",\"text\":null}",
            "{\"op\":\"text\",\"text\":\"가\",\"article\":1}",
        ] {
            let v = parsed(line);
            assert!(v.get("err").is_some(), "err 가 없음: {line} -> {v}");
            assert!(v.get("out").is_none() && v.get("ok").is_none(), "정상 응답처럼 보임: {line} -> {v}");
        }
        let v = parsed("{\"op\":\"no-such-op\",\"text\":\"가\"}");
        assert_eq!(v["err"], "unknown op");
    }

    #[test]
    fn documented_and_legacy_requests_still_work() {
        // op 를 생략한 옛 호출자(문장 회귀 검사 등)는 text 로 처리한다.
        let v = parsed("{\"id\":1,\"text\":\"신고하여야 한다\"}");
        assert!(v["out"].is_array(), "legacy 요청 실패: {v}");

        let v = parsed("{\"op\":\"clean\",\"text\":\"1. 가. 신고할 것\"}");
        assert_eq!(v["out"], "신고할 것");

        let v = parsed("{\"op\":\"clean\",\"text\":\"① 1. 신고할 것\",\"article\":true}");
        assert_eq!(v["out"], "신고할 것");

        let v = parsed("{\"op\":\"item\",\"text\":\"상호 또는 대표자의 변경\"}");
        assert!(v.get("ok").is_some(), "item 요청 실패: {v}");
    }
}

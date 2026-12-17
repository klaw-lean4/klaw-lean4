//! ksem 문장층 앞단의 Rust 판 (#180).
//!
//! `ksem/ksem.py` 의 clean·sentences·clauses·lex_refs·lex_pred·_compute_tags·GRAMMAR·K-최선 의미 평가·IR 과
//! `ksem/karith.py`(산술 IR), `ksem/ktax.py` 의 `krw` 를 옮겼습니다. Earley 인식과 공유 포리스트는
//! `ksem-earley` 를 씁니다. 같은 입력에서 파이썬과 같은 결과(dict 의 키 순서까지)를 냅니다.
pub mod analyze;
pub mod eval;
pub mod grammar;
pub mod karith;
pub mod knorm;
pub mod kterm;
pub mod lexer;
#[macro_use]
pub mod py;
mod pytables;

pub use analyze::{analyze_clause, analyze_item, analyze_item_with_table, analyze_text, analyze_text_with_table};
pub use lexer::clean;
pub use py::V;

/// 한 줄 요청을 처리해 결과 JSON 한 줄을 돌려준다.
/// 요청: `{"op": "text"|"item"|"clean"|"karith", "text": str, "article": bool}` (article 은 text·clean 에만).
/// 응답: text → `{"out": [절 결과...]}`, item → `{"ok": bool, "res": {...}}`, clean → `{"out": str}`,
/// karith → 산술 함수(is_arith, parse_expr, phrases, formulas, has_table)를 글 하나에 바로 돌린 값(시험용).
pub fn handle(line: &str) -> String {
    let req: serde_json::Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return format!("{{\"err\": {}}}", serde_json::to_string(&e.to_string()).unwrap()),
    };
    let Some(obj) = req.as_object() else {
        return "{\"err\": \"request must be a JSON object\"}".to_string();
    };
    let op = match obj.get("op") {
        None | Some(serde_json::Value::Null) => "text",
        Some(serde_json::Value::String(s)) => s.as_str(),
        Some(_) => return "{\"err\": \"op must be a string\"}".to_string(),
    };
    let text = match obj.get("text") {
        Some(serde_json::Value::String(s)) => s.as_str(),
        None => return "{\"err\": \"missing required field: text\"}".to_string(),
        Some(_) => return "{\"err\": \"text must be a string\"}".to_string(),
    };
    let article = match obj.get("article") {
        None | Some(serde_json::Value::Null) => false,
        Some(serde_json::Value::Bool(b)) => *b,
        Some(_) => return "{\"err\": \"article must be a boolean\"}".to_string(),
    };
    let v = match op {
        "text" => dict! {"out" => V::List(analyze_text(text, article))},
        "item" => {
            let (ok, r) = analyze_item(text);
            dict! {"ok" => V::Bool(ok), "res" => r}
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

    #[test]
    fn malformed_front_requests_return_err_instead_of_empty_analysis() {
        for bad in [
            "123",
            "[]",
            "null",
            r#"{"op":"text"}"#,
            r#"{"op":123,"text":"가"}"#,
            r#"{"op":"text","text":42}"#,
            r#"{"op":"text","text":"가","article":"yes"}"#,
        ] {
            let out: serde_json::Value = serde_json::from_str(&handle(bad)).unwrap();
            assert!(out.get("err").is_some(), "expected err for {bad}, got {out}");
        }
        // 기존 호출 형식(op/article 생략, text 문자열)은 계속 허용
        let ok: serde_json::Value = serde_json::from_str(&handle(r#"{"id":1,"text":"이 법은 목적을 정한다."}"#)).unwrap();
        assert!(ok.get("err").is_none(), "unexpected err: {ok}");
        assert!(ok.get("out").is_some(), "expected out: {ok}");
    }
}

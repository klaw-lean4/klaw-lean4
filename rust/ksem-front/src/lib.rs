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

/// 한 줄 요청을 처리해 결과 JSON 한 줄을 돌려준다.
/// 요청: `{"op": "text"|"item"|"clean"|"karith", "text": str, "article": bool}` (article 은 text·clean 에만).
/// 응답: text → `{"out": [절 결과...]}`, item → `{"ok": bool, "res": {...}}`, clean → `{"out": str}`,
/// karith → 산술 함수(is_arith, parse_expr, phrases, formulas, has_table)를 글 하나에 바로 돌린 값(시험용).
pub fn handle(line: &str) -> String {
    let req: serde_json::Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return format!("{{\"err\": {}}}", serde_json::to_string(&e.to_string()).unwrap()),
    };
    let op = req.get("op").and_then(|x| x.as_str()).unwrap_or("text");
    let text = req.get("text").and_then(|x| x.as_str()).unwrap_or("");
    let article = req.get("article").and_then(|x| x.as_bool()).unwrap_or(false);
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

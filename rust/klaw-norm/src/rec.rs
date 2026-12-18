//! 샤드 레코드에서 값을 꺼내는 도구와 ksem_label.
use crate::py::{dumps, truthy};
use num_integer::Integer;
use serde_json::Value;

pub fn field<'a>(v: &'a Value, k: &str) -> &'a Value {
    v.get(k)
        .unwrap_or_else(|| panic!("레코드에 키 {k:?} 가 없다 (파이썬 KeyError)"))
}

pub fn as_str<'a>(v: &'a Value, what: &str) -> &'a str {
    v.as_str()
        .unwrap_or_else(|| panic!("{what} 가 문자열이 아니다: {v}"))
}

pub fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    as_str(field(v, k), k)
}

pub fn int_of(v: &Value, what: &str) -> i128 {
    match v {
        Value::Number(n) => n
            .to_string()
            .parse::<i128>()
            .unwrap_or_else(|_| panic!("{what} 가 정수가 아니다: {n}")),
        Value::Bool(b) => *b as i128, // 파이썬 True == 1
        _ => panic!("{what} 가 정수가 아니다: {v}"),
    }
}

pub fn i(v: &Value, k: &str) -> i128 {
    int_of(field(v, k), k)
}

/// n.get(k, []) 의 문자열 목록
pub fn str_list(v: &Value, k: &str) -> Vec<String> {
    match v.get(k) {
        None => Vec::new(),
        Some(Value::Null) => panic!("{k} 가 null 이다 (목록이어야 한다)"),
        Some(Value::Array(a)) => a.iter().map(|x| as_str(x, k).to_string()).collect(),
        Some(x) => panic!("{k} 가 목록이 아니다: {x}"),
    }
}

/// json.dumps(n.get(k, default))
pub fn dumps_get(v: &Value, k: &str, default: &str) -> String {
    v.get(k).map(dumps).unwrap_or_else(|| default.to_string())
}

pub fn get_truthy(v: &Value, k: &str) -> bool {
    truthy(v.get(k))
}

/// ksem_label(r): r['art'], r.get('para'), r.get('item')
pub fn ksem_label(v: &Value) -> String {
    let art = i(v, "art");
    if art >= 100_000_000 {
        let k = art / 100_000_000;
        let sec = match k {
            1 => "주문",
            2 => "판결요지",
            3 => "결정요지",
            4 => "재결요지",
            5 => "회답",
            6 => "별표",
            7 => "서식",
            8 => "부록",
            _ => "",
        };
        if !sec.is_empty() {
            let n = art % 100_000_000;
            let mut out = if n != 0 {
                let (q, r) = n.div_mod_floor(&1000);
                if r != 0 {
                    format!("{sec} {q}의{r}")
                } else {
                    format!("{sec} {q}")
                }
            } else {
                sec.to_string()
            };
            if truthy(v.get("para")) {
                let para = int_of(&v["para"], "para");
                assert!(para > 0, "para 가 양수가 아니다: {para}");
                out.push_str(&format!(" 문단 {para}"));
            }
            return out;
        }
    }
    let (q, r) = art.div_mod_floor(&1000);
    let mut out = format!("제{q}조");
    if r != 0 {
        out.push_str(&format!("의{r}"));
    }
    if truthy(v.get("para")) {
        let para = int_of(&v["para"], "para");
        assert!(para > 0, "para 가 양수가 아니다: {para}");
        out.push_str(&format!(" 제{para}항"));
    }
    if truthy(v.get("item")) {
        let item = int_of(&v["item"], "item");
        assert!(item > 0, "item 이 양수가 아니다: {item}");
        let (q, r) = item.div_mod_floor(&1000);
        if r != 0 {
            out.push_str(&format!(" 제{q}호의{r}"));
        } else {
            out.push_str(&format!(" 제{q}호"));
        }
    }
    out
}

pub fn label_art(art: i128) -> String {
    // 별표·서식 등 큰 조 코드는 ksem_label 과 같은 표기를 쓴다 (#758)
    if art >= 100_000_000 {
        let sec = match art / 100_000_000 {
            1 => "주문",
            2 => "판결요지",
            3 => "결정요지",
            4 => "재결요지",
            5 => "회답",
            6 => "별표",
            7 => "서식",
            8 => "부록",
            _ => "",
        };
        if !sec.is_empty() {
            let n = art % 100_000_000;
            if n == 0 {
                return sec.to_string();
            }
            let (q, r) = n.div_mod_floor(&1000);
            return if r != 0 {
                format!("{sec} {q}의{r}")
            } else {
                format!("{sec} {q}")
            };
        }
    }
    let (q, r) = art.div_mod_floor(&1000);
    if r != 0 {
        format!("제{q}조의{r}")
    } else {
        format!("제{q}조")
    }
}

/// 참거짓 칸은 bool 이어야 한다. 문자열 "false" 같은 값이 참으로 접히지 않게 한다 (#758).
pub fn bool_field(v: &Value, k: &str) -> bool {
    match v.get(k) {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(x) => panic!("{k} 가 참거짓이 아니다: {x}"),
    }
}

/// text[:n] (코드포인트 단위)
pub fn head_chars(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((b, _)) => &s[..b],
        None => s,
    }
}

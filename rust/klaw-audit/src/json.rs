//! 파이썬 `json.dumps(obj, ensure_ascii=False, indent=2)` 와 같은 바이트를 내는 작은 JSON 값.
//! 키 순서는 넣은 순서(파이썬 dict 삽입 순서)를 그대로 지킨다.

use std::fmt::Write;

pub enum J {
    Null,
    Int(i64),
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(String, J)>),
}

static NULL: J = J::Null;

impl J {
    pub fn obj(kv: Vec<(&str, J)>) -> J {
        J::Obj(kv.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }
    pub fn get(&self, key: &str) -> &J {
        if let J::Obj(kv) = self {
            for (k, v) in kv {
                if k == key {
                    return v;
                }
            }
        }
        &NULL
    }
    pub fn get_int(&self, key: &str) -> i64 {
        match self.get(key) {
            J::Int(n) => *n,
            _ => 0,
        }
    }
    pub fn pretty(&self) -> String {
        let mut s = String::new();
        self.write(&mut s, Some(0));
        s
    }
    pub fn compact(&self) -> String {
        let mut s = String::new();
        self.write(&mut s, None);
        s
    }

    /// indent=None 이면 파이썬 기본 구분자(", ", ": "), 아니면 indent=2 와 (",", ": ").
    fn write(&self, s: &mut String, level: Option<usize>) {
        match self {
            J::Null => s.push_str("null"),
            J::Int(n) => write!(s, "{n}").unwrap(),
            J::Str(t) => esc(s, t),
            J::Arr(a) => {
                if a.is_empty() {
                    s.push_str("[]");
                    return;
                }
                s.push('[');
                for (i, v) in a.iter().enumerate() {
                    if i > 0 {
                        s.push_str(if level.is_some() { "," } else { ", " });
                    }
                    nl(s, level.map(|l| l + 1));
                    v.write(s, level.map(|l| l + 1));
                }
                nl(s, level);
                s.push(']');
            }
            J::Obj(kv) => {
                if kv.is_empty() {
                    s.push_str("{}");
                    return;
                }
                s.push('{');
                for (i, (k, v)) in kv.iter().enumerate() {
                    if i > 0 {
                        s.push_str(if level.is_some() { "," } else { ", " });
                    }
                    nl(s, level.map(|l| l + 1));
                    esc(s, k);
                    s.push_str(": ");
                    v.write(s, level.map(|l| l + 1));
                }
                nl(s, level);
                s.push('}');
            }
        }
    }
}

fn nl(s: &mut String, level: Option<usize>) {
    if let Some(l) = level {
        s.push('\n');
        for _ in 0..l * 2 {
            s.push(' ');
        }
    }
}

/// 파이썬 json 의 ensure_ascii=False 문자열 이스케이프.
fn esc(s: &mut String, t: &str) {
    s.push('"');
    for c in t.chars() {
        match c {
            '"' => s.push_str("\\\""),
            '\\' => s.push_str("\\\\"),
            '\n' => s.push_str("\\n"),
            '\r' => s.push_str("\\r"),
            '\t' => s.push_str("\\t"),
            '\u{8}' => s.push_str("\\b"),
            '\u{c}' => s.push_str("\\f"),
            c if (c as u32) < 0x20 => write!(s, "\\u{:04x}", c as u32).unwrap(),
            c => s.push(c),
        }
    }
    s.push('"');
}

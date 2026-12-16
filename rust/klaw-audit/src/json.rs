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

/// JSONL 한 줄이 공백 제외 최상위 RFC 8259 JSON 객체(`{...}`)인지 검사한다 (#608).
pub fn is_valid_json_object_line(line: &str) -> bool {
    const MAX_JSON_DEPTH: usize = 128;
    struct Jr<'a> {
        b: &'a [u8],
        i: usize,
        depth: usize,
    }
    impl<'a> Jr<'a> {
        fn ws(&mut self) {
            while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\r' | b'\n') {
                self.i += 1;
            }
        }
        fn str_lit(&mut self) -> bool {
            if self.b.get(self.i) != Some(&b'"') {
                return false;
            }
            self.i += 1;
            while self.i < self.b.len() {
                let c = self.b[self.i];
                if c == b'"' {
                    self.i += 1;
                    return true;
                }
                if c < 0x20 {
                    return false;
                }
                if c == b'\\' {
                    self.i += 1;
                    let Some(&esc) = self.b.get(self.i) else {
                        return false;
                    };
                    self.i += 1;
                    match esc {
                        b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {}
                        b'u' => {
                            if self.i + 4 > self.b.len() {
                                return false;
                            }
                            if !self.b[self.i..self.i + 4].iter().all(|x| x.is_ascii_hexdigit()) {
                                return false;
                            }
                            self.i += 4;
                        }
                        _ => return false,
                    }
                } else {
                    self.i += 1;
                }
            }
            false
        }
        fn num(&mut self) -> bool {
            if self.b.get(self.i) == Some(&b'-') {
                self.i += 1;
            }
            match self.b.get(self.i) {
                Some(b'0') => self.i += 1,
                Some(b'1'..=b'9') => {
                    self.i += 1;
                    while self.b.get(self.i).is_some_and(|c| c.is_ascii_digit()) {
                        self.i += 1;
                    }
                }
                _ => return false,
            }
            if self.b.get(self.i) == Some(&b'.') {
                self.i += 1;
                let st = self.i;
                while self.b.get(self.i).is_some_and(|c| c.is_ascii_digit()) {
                    self.i += 1;
                }
                if self.i == st {
                    return false;
                }
            }
            if matches!(self.b.get(self.i), Some(b'e' | b'E')) {
                self.i += 1;
                if matches!(self.b.get(self.i), Some(b'+' | b'-')) {
                    self.i += 1;
                }
                let st = self.i;
                while self.b.get(self.i).is_some_and(|c| c.is_ascii_digit()) {
                    self.i += 1;
                }
                if self.i == st {
                    return false;
                }
            }
            true
        }
        fn obj(&mut self) -> bool {
            if self.b.get(self.i) != Some(&b'{') || self.depth >= MAX_JSON_DEPTH {
                return false;
            }
            self.depth += 1;
            self.i += 1;
            self.ws();
            if self.b.get(self.i) == Some(&b'}') {
                self.i += 1;
                self.depth -= 1;
                return true;
            }
            loop {
                self.ws();
                if !self.str_lit() {
                    return false;
                }
                self.ws();
                if self.b.get(self.i) != Some(&b':') {
                    return false;
                }
                self.i += 1;
                if !self.val() {
                    return false;
                }
                self.ws();
                match self.b.get(self.i) {
                    Some(b',') => self.i += 1,
                    Some(b'}') => {
                        self.i += 1;
                        self.depth -= 1;
                        return true;
                    }
                    _ => return false,
                }
            }
        }
        fn arr(&mut self) -> bool {
            if self.b.get(self.i) != Some(&b'[') || self.depth >= MAX_JSON_DEPTH {
                return false;
            }
            self.depth += 1;
            self.i += 1;
            self.ws();
            if self.b.get(self.i) == Some(&b']') {
                self.i += 1;
                self.depth -= 1;
                return true;
            }
            loop {
                if !self.val() {
                    return false;
                }
                self.ws();
                match self.b.get(self.i) {
                    Some(b',') => self.i += 1,
                    Some(b']') => {
                        self.i += 1;
                        self.depth -= 1;
                        return true;
                    }
                    _ => return false,
                }
            }
        }
        fn val(&mut self) -> bool {
            self.ws();
            match self.b.get(self.i) {
                Some(b'{') => self.obj(),
                Some(b'[') => self.arr(),
                Some(b'"') => self.str_lit(),
                Some(b'-' | b'0'..=b'9') => self.num(),
                Some(b't') if self.b[self.i..].starts_with(b"true") => {
                    self.i += 4;
                    true
                }
                Some(b'f') if self.b[self.i..].starts_with(b"false") => {
                    self.i += 5;
                    true
                }
                Some(b'n') if self.b[self.i..].starts_with(b"null") => {
                    self.i += 4;
                    true
                }
                _ => false,
            }
        }
    }
    let trimmed = line.trim_matches(|c| matches!(c, ' ' | '\t' | '\r' | '\n'));
    if trimmed.is_empty() {
        return false;
    }
    let mut r = Jr {
        b: trimmed.as_bytes(),
        i: 0,
        depth: 0,
    };
    r.obj() && {
        r.ws();
        r.i == r.b.len()
    }
}

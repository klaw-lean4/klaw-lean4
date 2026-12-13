//! `ksem/source_audit.py` 의 `_scan_xml` 을 옮긴 엄격한 XML 1.0 스캐너.
//!
//! 파이썬은 `xml.etree.ElementTree.iterparse`(expat)로 읽는다. 이 스캐너는 expat 이 받아들이는
//! 문서 가운데 **확실히 판단할 수 있는 부분집합**만 직접 판정하고, 나머지는 모두 `Defer` 로 돌려
//! 파이썬 `_scan_xml` 이 그 파일만 다시 읽게 한다. 그래서 오류 문구(`str(ET.ParseError)`)와
//! 오류 파일의 부분 집계(오류 직전까지 센 요소·글자 수)도 파이썬과 같다.
//!
//! 직접 판정하는 부분집합:
//! - 인코딩: BOM 없음 또는 UTF-8 BOM, XML 선언이 없거나 `version="1.0"`·`encoding="UTF-8"`(대소문자 무시)·
//!   `standalone="yes|no"` 만 있는 선언.
//! - DOCTYPE 없음, 처리 지시(PI) 없음, 이름공간 없음(이름에 `:` 없음, `xmlns` 속성 없음).
//! - 이름 글자: ASCII `[A-Za-z_][A-Za-z0-9._-]*`, 한글 음절(U+AC00–D7A3), 한자(U+4E00–9FA5).
//!   다른 비ASCII 글자가 이름 자리에 오면 미룬다.
//! - 참조: `&lt; &gt; &amp; &apos; &quot;` 와 `&#N;`·`&#xH;`(XML Char 인 것).
//!
//! 이 부분집합 안에서 잘못된 문서(짝 안 맞는 태그, `]]>`, 주석 안의 `--`, 중복 속성,
//! 정의 안 된 엔티티 등)는 `Defer` 로 돌린다. 즉 이 스캐너가 `Valid` 를 내는 것은
//! "expat 도 받아들이고 집계가 같다"고 확신할 때뿐이다.
//!
//! 글자 수 규칙(파이썬과 같음): 뿌리 요소 안에서 태그(여는·닫는) 사이의 글자 조각마다,
//! 조각이 파이썬 `str.strip()` 기준 공백만이 아니면 `len()`(코드 포인트 수)을 더한다.
//! 주석은 조각을 끊지 않는다(TreeBuilder 가 주석을 버리고 글자를 이어 붙임).
//! expat 의 줄 끝 정규화(`\r\n`→`\n`, 홀로 선 `\r`→`\n`)를 따른다. `&#13;` 은 정규화하지 않는다.

use memchr::memmem;

pub enum Verdict {
    Valid { root: String, elements: u64, chars: u64 },
    Defer(&'static str),
}

type R<T> = Result<T, &'static str>;

/// 파이썬 `str.isspace()` 와 같은 공백 집합(XML Char 로 나올 수 있는 것과 아닌 것 모두).
#[inline]
pub fn py_isspace(c: char) -> bool {
    matches!(
        c as u32,
        0x09..=0x0D
            | 0x1C..=0x20
            | 0x85
            | 0xA0
            | 0x1680
            | 0x2000..=0x200A
            | 0x2028
            | 0x2029
            | 0x202F
            | 0x205F
            | 0x3000
    )
}

#[inline]
fn is_xml_char(c: u32) -> bool {
    matches!(c, 0x9 | 0xA | 0xD | 0x20..=0xD7FF | 0xE000..=0xFFFD | 0x10000..=0x10FFFF)
}

#[inline]
fn is_s(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}

struct Seg {
    len: u64,
    nonspace: bool,
}

struct P<'a> {
    s: &'a str,
    b: &'a [u8],
    i: usize,
}

impl<'a> P<'a> {
    #[inline]
    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }
    #[inline]
    fn starts(&self, pat: &[u8]) -> bool {
        self.b[self.i..].starts_with(pat)
    }
    fn skip_s(&mut self) -> usize {
        let st = self.i;
        while self.i < self.b.len() && is_s(self.b[self.i]) {
            self.i += 1;
        }
        self.i - st
    }
    #[inline]
    fn char_at(&self) -> Option<char> {
        self.s[self.i..].chars().next()
    }

    /// 이름을 읽는다. 부분집합 밖의 글자가 이름 자리에 있으면 미룬다.
    fn name(&mut self) -> R<&'a str> {
        let st = self.i;
        let mut first = true;
        loop {
            let Some(b) = self.peek() else { break };
            if b < 0x80 {
                let ok = b.is_ascii_alphabetic()
                    || b == b'_'
                    || (!first && (b.is_ascii_digit() || b == b'.' || b == b'-'));
                if b == b':' {
                    return Err("namespace");
                }
                if !ok {
                    break;
                }
                self.i += 1;
            } else {
                let c = self.char_at().unwrap();
                let u = c as u32;
                if (0xAC00..=0xD7A3).contains(&u) || (0x4E00..=0x9FA5).contains(&u) {
                    self.i += c.len_utf8();
                } else {
                    return Err("name-char");
                }
            }
            first = false;
        }
        if self.i == st {
            return Err("name-expected");
        }
        Ok(&self.s[st..self.i])
    }

    /// `&` 뒤의 참조를 읽어 글자 하나를 돌려준다.
    fn reference(&mut self) -> R<char> {
        debug_assert_eq!(self.peek(), Some(b'&'));
        self.i += 1;
        if self.peek() == Some(b'#') {
            self.i += 1;
            let hex = self.peek() == Some(b'x');
            if hex {
                self.i += 1;
            }
            let st = self.i;
            let mut v: u32 = 0;
            while let Some(b) = self.peek() {
                let d = if hex {
                    (b as char).to_digit(16)
                } else {
                    (b as char).to_digit(10)
                };
                let Some(d) = d else { break };
                v = v.saturating_mul(if hex { 16 } else { 10 }).saturating_add(d);
                self.i += 1;
            }
            if self.i == st || self.peek() != Some(b';') {
                return Err("bad-charref");
            }
            self.i += 1;
            if !is_xml_char(v) {
                return Err("bad-charref");
            }
            return char::from_u32(v).ok_or("bad-charref");
        }
        let n = self.name()?;
        if self.peek() != Some(b';') {
            return Err("bad-entityref");
        }
        self.i += 1;
        match n {
            "lt" => Ok('<'),
            "gt" => Ok('>'),
            "amp" => Ok('&'),
            "apos" => Ok('\''),
            "quot" => Ok('"'),
            _ => Err("undefined-entity"),
        }
    }

    /// `<!--` 뒤부터 주석 끝까지.
    fn comment(&mut self) -> R<()> {
        self.i += 4;
        match memmem::find(&self.b[self.i..], b"--") {
            Some(k) => {
                self.i += k + 2;
                if self.peek() != Some(b'>') {
                    return Err("comment-dashdash");
                }
                self.i += 1;
                Ok(())
            }
            None => Err("comment-eof"),
        }
    }

    fn eq(&mut self) -> R<()> {
        self.skip_s();
        if self.peek() != Some(b'=') {
            return Err("eq");
        }
        self.i += 1;
        self.skip_s();
        Ok(())
    }

    fn quoted_simple(&mut self) -> R<&'a str> {
        let q = self.peek().ok_or("eof")?;
        if q != b'"' && q != b'\'' {
            return Err("quote");
        }
        self.i += 1;
        let st = self.i;
        let k = memchr::memchr(q, &self.b[self.i..]).ok_or("eof")?;
        self.i += k + 1;
        Ok(&self.s[st..st + k])
    }

    /// 문서 맨 앞의 XML 선언(있으면). 부분집합 밖이면 미룬다.
    fn xml_decl(&mut self) -> R<()> {
        if !(self.starts(b"<?xml") && self.b.get(self.i + 5).map_or(false, |&b| is_s(b))) {
            return Ok(());
        }
        self.i += 5;
        self.skip_s();
        if !self.starts(b"version") {
            return Err("decl");
        }
        self.i += 7;
        self.eq()?;
        if self.quoted_simple()? != "1.0" {
            return Err("decl-version");
        }
        let mut seen_enc = false;
        let mut seen_sa = false;
        loop {
            let had_s = self.skip_s() > 0;
            if self.starts(b"?>") {
                self.i += 2;
                return Ok(());
            }
            if !had_s {
                return Err("decl");
            }
            if !seen_enc && !seen_sa && self.starts(b"encoding") {
                self.i += 8;
                self.eq()?;
                if !self.quoted_simple()?.eq_ignore_ascii_case("utf-8") {
                    return Err("decl-encoding");
                }
                seen_enc = true;
            } else if !seen_sa && self.starts(b"standalone") {
                self.i += 10;
                self.eq()?;
                let v = self.quoted_simple()?;
                if v != "yes" && v != "no" {
                    return Err("decl-standalone");
                }
                seen_sa = true;
            } else {
                return Err("decl");
            }
        }
    }

    /// 여는 태그(`<` 다음부터). 빈 요소면 true.
    fn start_tag(&mut self, attrs: &mut Vec<&'a str>) -> R<(&'a str, bool)> {
        let name = self.name()?;
        attrs.clear();
        loop {
            let had_s = self.skip_s() > 0;
            match self.peek() {
                Some(b'>') => {
                    self.i += 1;
                    return Ok((name, false));
                }
                Some(b'/') => {
                    self.i += 1;
                    if self.peek() != Some(b'>') {
                        return Err("empty-tag");
                    }
                    self.i += 1;
                    return Ok((name, true));
                }
                None => return Err("eof"),
                _ => {}
            }
            if !had_s {
                return Err("attr-space");
            }
            let an = self.name()?;
            if an == "xmlns" {
                return Err("namespace");
            }
            if attrs.iter().any(|&x| x == an) {
                return Err("dup-attr");
            }
            attrs.push(an);
            self.eq()?;
            let q = self.peek().ok_or("eof")?;
            if q != b'"' && q != b'\'' {
                return Err("quote");
            }
            self.i += 1;
            loop {
                match self.peek() {
                    None => return Err("eof"),
                    Some(b) if b == q => {
                        self.i += 1;
                        break;
                    }
                    Some(b'<') => return Err("lt-in-attr"),
                    Some(b'&') => {
                        self.reference()?;
                    }
                    Some(_) => self.i += 1,
                }
            }
        }
    }
}

/// 글자 조각에 날 글(raw) 구간을 더한다. 줄 끝 정규화를 따른다.
#[inline]
fn add_raw(seg: &mut Seg, s: &str) {
    let b = s.as_bytes();
    // 코드 포인트 수 = 연속 바이트가 아닌 바이트 수, `\r\n` 은 한 글자.
    let mut n = 0u64;
    for &x in b {
        n += ((x & 0xC0) != 0x80) as u64;
    }
    let crlf = memmem::find_iter(b, b"\r\n").count() as u64;
    seg.len += n - crlf;
    if !seg.nonspace {
        for c in s.chars() {
            if !py_isspace(c) {
                seg.nonspace = true;
                break;
            }
        }
    }
}

#[inline]
fn flush(seg: &mut Seg, chars: &mut u64) {
    if seg.nonspace {
        *chars += seg.len;
    }
    seg.len = 0;
    seg.nonspace = false;
}

pub fn scan_bytes(data: &[u8]) -> Verdict {
    match scan_inner(data) {
        Ok((root, elements, chars)) => Verdict::Valid { root, elements, chars },
        Err(e) => Verdict::Defer(e),
    }
}

fn scan_inner(data: &[u8]) -> R<(String, u64, u64)> {
    let mut data = data;
    if data.starts_with(&[0xEF, 0xBB, 0xBF]) {
        data = &data[3..];
    }
    if data.len() >= 2 && (data[0] == 0 || data[1] == 0 || data.starts_with(&[0xFE, 0xFF]) || data.starts_with(&[0xFF, 0xFE])) {
        return Err("utf16");
    }
    let s = std::str::from_utf8(data).map_err(|_| "utf8")?;
    // XML Char 가 아닌 글자: C0 제어 문자(탭·줄바꿈·CR 제외), U+FFFE, U+FFFF. 서로게이트는 UTF-8 검사에서 걸린다.
    if data.iter().any(|&b| b < 0x20 && b != 0x9 && b != 0xA && b != 0xD) {
        return Err("bad-char");
    }
    if memmem::find(data, b"\xEF\xBF\xBE").is_some() || memmem::find(data, b"\xEF\xBF\xBF").is_some() {
        return Err("bad-char");
    }
    let mut p = P { s, b: data, i: 0 };
    p.xml_decl()?;
    // 프롤로그: 공백과 주석만.
    loop {
        p.skip_s();
        if p.starts(b"<!--") {
            p.comment()?;
            continue;
        }
        if p.starts(b"<?") {
            return Err("pi");
        }
        if p.starts(b"<!") {
            return Err("doctype");
        }
        if p.peek() == Some(b'<') {
            break;
        }
        return Err("prolog");
    }
    let mut stack: Vec<&str> = Vec::with_capacity(64);
    let mut attrs: Vec<&str> = Vec::with_capacity(16);
    let mut root = String::new();
    let mut elements = 0u64;
    let mut chars = 0u64;
    let mut seg = Seg { len: 0, nonspace: false };
    // 뿌리 요소
    p.i += 1;
    let (name, empty) = p.start_tag(&mut attrs)?;
    root.push_str(name);
    if empty {
        elements += 1;
    } else {
        stack.push(name);
    }
    while !stack.is_empty() {
        let rest = &p.b[p.i..];
        let k = memchr::memchr2(b'<', b'&', rest).ok_or("eof")?;
        if k > 0 {
            let run = &p.s[p.i..p.i + k];
            if memmem::find(run.as_bytes(), b"]]>").is_some() {
                return Err("cdata-end-in-content");
            }
            add_raw(&mut seg, run);
            p.i += k;
        }
        if p.peek() == Some(b'&') {
            let c = p.reference()?;
            seg.len += 1;
            if !py_isspace(c) {
                seg.nonspace = true;
            }
            continue;
        }
        // '<'
        let nb = p.b.get(p.i + 1).copied();
        match nb {
            Some(b'/') => {
                p.i += 2;
                let n = p.name()?;
                p.skip_s();
                if p.peek() != Some(b'>') {
                    return Err("end-tag");
                }
                p.i += 1;
                if stack.pop() != Some(n) {
                    return Err("mismatch");
                }
                flush(&mut seg, &mut chars);
                elements += 1;
            }
            Some(b'!') => {
                if p.starts(b"<!--") {
                    p.comment()?;
                } else if p.starts(b"<![CDATA[") {
                    p.i += 9;
                    let k = memmem::find(&p.b[p.i..], b"]]>").ok_or("eof")?;
                    let run = &p.s[p.i..p.i + k];
                    add_raw(&mut seg, run);
                    p.i += k + 3;
                } else {
                    return Err("markup-decl");
                }
            }
            Some(b'?') => return Err("pi"),
            _ => {
                p.i += 1;
                let (n, empty) = p.start_tag(&mut attrs)?;
                flush(&mut seg, &mut chars);
                if empty {
                    elements += 1;
                } else {
                    stack.push(n);
                }
            }
        }
    }
    // 에필로그: 공백과 주석만.
    loop {
        p.skip_s();
        if p.i >= p.b.len() {
            break;
        }
        if p.starts(b"<!--") {
            p.comment()?;
            continue;
        }
        return Err("epilog");
    }
    Ok((root, elements, chars))
}

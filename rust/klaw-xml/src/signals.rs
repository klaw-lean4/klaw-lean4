//! `#142` / `#187` 문언 신호(`text_signals`, `days_in`): 인용 계층 순서, 달력에 없는 날짜, 같은 어절 연속.

use crate::json_str;
use crate::py::{decimal_class, decimal_value, is_decimal, is_space, space_class};
use regex::Regex;
use std::cell::OnceCell;
use std::sync::OnceLock;

const SIG_DAYS: [i64; 12] = [31, 0, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

/// `lean/KLawC/Core/Calendar.lean` 의 `daysIn` 과 같은 정의.
pub fn days_in(y: i64, m: i64) -> i64 {
    if m == 2 {
        if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) { 29 } else { 28 }
    } else if (1..=12).contains(&m) {
        SIG_DAYS[(m - 1) as usize]
    } else {
        0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SigInfo {
    CiteOrder { cite: String },
    InvalidDate { date: [i64; 3], text: String },
    RepeatedWord { word: String },
}

impl SigInfo {
    pub fn kind(&self) -> &'static str {
        match self {
            SigInfo::CiteOrder { .. } => "citeOrder",
            SigInfo::InvalidDate { .. } => "invalidDate",
            SigInfo::RepeatedWord { .. } => "repeatedWord",
        }
    }

    pub fn msg(&self) -> String {
        match self {
            SigInfo::CiteOrder { cite } => {
                format!("인용 '{}'의 단위가 조 > 항 > 호 > 목 순서로 내려가지 않는다", cite)
            }
            SigInfo::InvalidDate { date, text } => {
                format!("날짜 '{}'은 달력에 없다({}월은 {}일까지)", text, date[1], days_in(date[0], date[1]))
            }
            SigInfo::RepeatedWord { word } => {
                format!("같은 어절 '{}'가 잇달아 나온다", word)
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextSig {
    pub info: SigInfo,
    pub quote: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddSignal {
    pub date: String,
    pub sig: TextSig,
}

pub fn write_add_signal_json(out: &mut String, a: &AddSignal) {
    out.push('[');
    json_str(out, &a.date);
    out.push_str(", ");
    json_str(out, a.sig.info.kind());
    out.push_str(", ");
    match &a.sig.info {
        SigInfo::CiteOrder { cite } => {
            out.push_str("{\"cite\": ");
            json_str(out, cite);
            out.push('}');
        }
        SigInfo::InvalidDate { date, text } => {
            out.push_str(&format!("{{\"date\": [{}, {}, {}], \"text\": ", date[0], date[1], date[2]));
            json_str(out, text);
            out.push('}');
        }
        SigInfo::RepeatedWord { word } => {
            out.push_str("{\"word\": ");
            json_str(out, word);
            out.push('}');
        }
    }
    out.push_str(", ");
    json_str(out, &a.sig.quote);
    out.push(']');
}

struct Rx {
    seq: Regex,
    unit: Regex,
    seq_skip: Regex,
    date1: Regex,
    date2: Regex,
    quote: Regex,
    dup: Regex,
}

fn rx() -> &'static Rx {
    static R: OnceLock<Rx> = OnceLock::new();
    R.get_or_init(|| {
        let d = decimal_class();
        let sb = space_class();
        let s = format!("[{sb}]");
        let ns = format!("[^{sb}]");
        let mk = |p: &str| Regex::new(p).unwrap_or_else(|e| panic!("signals rx {p}: {e}"));
        Rx {
            seq: mk(&format!(r"(?:제[{d}]+(?:조|항|호)(?:의[{d}]+)?|[가-하]목)(?:제[{d}]+(?:조|항|호)(?:의[{d}]+)?|[가-하]목)+")),
            unit: mk(&format!(r"제[{d}]+(조|항|호)(?:의[{d}]+)?|[가-하](목)")),
            seq_skip: mk(&format!(r"(?:별표{s}*{ns}*{s}*|(?:법령|법률|령|규칙|고시|훈령|예규|조례|공고){s}*)\z")),
            date1: mk(&format!(r"((?:19|20)[{d}]{{2}})년{s}*([{d}]{{1,2}})월{s}*([{d}]{{1,2}})일")),
            date2: mk(&format!(r"((?:19|20)[{d}]{{2}})\.{s}*([{d}]{{1,2}})\.{s}*([{d}]{{1,2}})\.")),
            quote: mk(r#""[^"]*"|“[^”]*”|「[^」]*」|‘[^’]*’|'[^']*'"#),
            dup: mk(&format!(r"(및|또는|그|이|의|을|를|에|는|은|등){s}+")),
        }
    })
}

struct CharMap<'a> {
    s: &'a str,
    b: Vec<usize>,
}

impl<'a> CharMap<'a> {
    fn new(s: &'a str) -> Self {
        let mut b: Vec<usize> = s.char_indices().map(|(i, _)| i).collect();
        b.push(s.len());
        CharMap { s, b }
    }
    fn ci(&self, byte: usize) -> usize {
        self.b.binary_search(&byte).expect("char boundary")
    }
    fn sl(&self, a: usize, e: usize) -> &'a str {
        let n = self.b.len() - 1;
        let (a, e) = (a.min(n), e.min(n));
        if a >= e { "" } else { &self.s[self.b[a]..self.b[e]] }
    }
}

fn next_char_byte(s: &str, i: usize) -> usize {
    match s[i..].chars().next() {
        Some(c) => i + c.len_utf8(),
        None => s.len(),
    }
}

fn parse_small_dec(s: &str) -> i64 {
    s.chars().fold(0i64, |acc, c| acc * 10 + decimal_value(c).expect("decimal") as i64)
}

/// 한 단위 본문에서 `(정보, 원문 조각)` 목록을 뽑는다.
/// 종류 순서: `citeOrder`, `invalidDate`, `repeatedWord` (파이썬 `klawc.text_signals` 와 같다).
pub fn text_signals(text: &str) -> Vec<TextSig> {
    let mut out = Vec::new();
    let r = rx();
    let cm_cell: OnceCell<CharMap<'_>> = OnceCell::new();
    let cm = || cm_cell.get_or_init(|| CharMap::new(text));

    // 1. citeOrder
    if text.contains('제') || text.contains('목') {
        for m in r.seq.find_iter(text) {
            let mut rk: Vec<u8> = Vec::new();
            for uc in r.unit.captures_iter(m.as_str()) {
                let tag = uc.get(1).or_else(|| uc.get(2)).unwrap().as_str();
                rk.push(match tag {
                    "조" => 0,
                    "항" => 1,
                    "호" => 2,
                    "목" => 3,
                    _ => unreachable!(),
                });
            }
            if rk.is_empty() || rk[0] == 3 {
                continue;
            }
            let c = cm();
            let ms = c.ci(m.start());
            let me = c.ci(m.end());
            if r.seq_skip.is_match(c.sl(ms.saturating_sub(12), ms)) {
                continue;
            }
            if rk.windows(2).any(|w| w[1] <= w[0]) {
                out.push(TextSig {
                    info: SigInfo::CiteOrder { cite: m.as_str().to_string() },
                    quote: c.sl(ms.saturating_sub(30), me + 30).to_string(),
                });
            }
        }
    }

    // 2. invalidDate (패턴 1: YYYY년 M월 D일, 패턴 2: YYYY. M. D.)
    if text.contains('년') && text.contains('월') && text.contains('일') {
        let mut pos = 0;
        while pos <= text.len() {
            let Some(cap) = r.date1.captures_at(text, pos) else { break };
            let m = cap.get(0).unwrap();
            if text[..m.start()].chars().next_back().is_some_and(is_decimal) {
                pos = next_char_byte(text, m.start());
                continue;
            }
            let y = parse_small_dec(&cap[1]);
            let mo = parse_small_dec(&cap[2]);
            let d = parse_small_dec(&cap[3]);
            if mo != 0 && d != 0 && d > days_in(y, mo) {
                let c = cm();
                let ms = c.ci(m.start());
                let me = c.ci(m.end());
                out.push(TextSig {
                    info: SigInfo::InvalidDate { date: [y, mo, d], text: m.as_str().to_string() },
                    quote: c.sl(ms.saturating_sub(30), me + 30).to_string(),
                });
            }
            pos = m.end();
        }
    }
    if text.contains('.') {
        let mut pos = 0;
        while pos <= text.len() {
            let Some(cap) = r.date2.captures_at(text, pos) else { break };
            let m = cap.get(0).unwrap();
            let prev_bad = text[..m.start()].chars().next_back().is_some_and(|ch| is_decimal(ch) || ch == '.');
            let next_bad = text[m.end()..].chars().next().is_some_and(is_decimal);
            if prev_bad || next_bad {
                pos = next_char_byte(text, m.start());
                continue;
            }
            let y = parse_small_dec(&cap[1]);
            let mo = parse_small_dec(&cap[2]);
            let d = parse_small_dec(&cap[3]);
            if mo != 0 && d != 0 && d > days_in(y, mo) {
                let c = cm();
                let ms = c.ci(m.start());
                let me = c.ci(m.end());
                out.push(TextSig {
                    info: SigInfo::InvalidDate { date: [y, mo, d], text: m.as_str().to_string() },
                    quote: c.sl(ms.saturating_sub(30), me + 30).to_string(),
                });
            }
            pos = m.end();
        }
    }

    // 3. repeatedWord: 인용 자리를 같은 글자 수의 'Q' 로 바꾸고, 표(│/┃) 줄을 같은 글자 수의 공백으로 바꾼다.
    let tq = if text.contains('"') || text.contains('“') || text.contains('「') || text.contains('‘') || text.contains('\'') {
        let mut buf = String::with_capacity(text.len());
        let mut last = 0;
        for m in r.quote.find_iter(text) {
            buf.push_str(&text[last..m.start()]);
            for _ in 0..m.as_str().chars().count() {
                buf.push('Q');
            }
            last = m.end();
        }
        buf.push_str(&text[last..]);
        buf
    } else {
        text.to_string()
    };
    let tq = if tq.contains('│') || tq.contains('┃') {
        let mut buf = String::with_capacity(tq.len());
        for (i, ln) in tq.split('\n').enumerate() {
            if i > 0 {
                buf.push('\n');
            }
            if ln.contains('│') || ln.contains('┃') {
                for _ in 0..ln.chars().count() {
                    buf.push(' ');
                }
            } else {
                buf.push_str(ln);
            }
        }
        buf
    } else {
        tq
    };

    let tq_cm_cell: OnceCell<CharMap<'_>> = OnceCell::new();
    let mut pos = 0;
    while pos <= tq.len() {
        let Some(cap) = r.dup.captures_at(&tq, pos) else { break };
        let m = cap.get(0).unwrap();
        let w = cap.get(1).unwrap().as_str();
        let prev_ok = tq[..m.start()].chars().next_back().is_none_or(|ch| is_space(ch) || ch == '(');
        let rest = &tq[m.end()..];
        let tail_ok = prev_ok && rest.starts_with(w) && rest[w.len()..].chars().next().is_some_and(is_space);
        if tail_ok {
            let end_b = m.end() + w.len();
            let tc = tq_cm_cell.get_or_init(|| CharMap::new(&tq));
            let c = cm();
            let ms = tc.ci(m.start());
            let me = tc.ci(end_b);
            out.push(TextSig {
                info: SigInfo::RepeatedWord { word: w.to_string() },
                quote: c.sl(ms.saturating_sub(30), me + 30).to_string(),
            });
            pos = end_b;
        } else {
            pos = m.end();
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_days_in() {
        assert_eq!(days_in(2024, 2), 29);
        assert_eq!(days_in(1900, 2), 28);
        assert_eq!(days_in(2000, 2), 29);
        assert_eq!(days_in(2023, 2), 28);
        assert_eq!(days_in(2023, 4), 30);
        assert_eq!(days_in(2023, 0), 0);
        assert_eq!(days_in(2023, 13), 0);
    }

    #[test]
    fn test_cite_order() {
        let s = text_signals("제2항제1조에 따라");
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].info, SigInfo::CiteOrder { cite: "제2항제1조".into() });
        assert!(text_signals("별표 2 가목제8호").is_empty());
        assert!(text_signals("군정법령제120호제2조").is_empty());
        assert!(text_signals("가목제1호").is_empty());
        assert!(text_signals("제1조제2항제3호가목").is_empty());
    }

    #[test]
    fn test_invalid_date() {
        let s = text_signals("2023년 2월 29일 시행 2024. 4. 31. 까지");
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].info, SigInfo::InvalidDate { date: [2023, 2, 29], text: "2023년 2월 29일".into() });
        assert_eq!(s[1].info, SigInfo::InvalidDate { date: [2024, 4, 31], text: "2024. 4. 31.".into() });
        assert!(text_signals("12023년 2월 29일").is_empty());
        assert!(text_signals("2023.02.29.1").is_empty());
        assert!(text_signals("1.2023. 2. 29.").is_empty());
        assert!(text_signals("2023년 6월 00일 및 2017. 5. 0.").is_empty());
        // 앞 19/20 자릿수가 겹치는 경우 뒤보기로 건너뛴 뒤 다음 후보를 찾는다
        let s2 = text_signals("11999년 2월 30일");
        assert!(s2.is_empty());
    }

    #[test]
    fn test_repeated_word() {
        let s = text_signals("「가 및 및 나」와 (및 및 다) 그리고 이 이 이 라");
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].info, SigInfo::RepeatedWord { word: "및".into() });
        assert_eq!(s[0].quote, "「가 및 및 나」와 (및 및 다) 그리고 이 이 이 라");
        assert_eq!(s[1].info, SigInfo::RepeatedWord { word: "이".into() });
        // 표 줄 제외
        assert!(text_signals("앞\n│ 및 및 │\n뒤").is_empty());
        // 인용부호 자리 맞춤이 멀티바이트 한글에서도 뒤 글자 인덱스를 어기지 않는다
        let q = "가나다「인용문」라 및 및 마";
        let s3 = text_signals(q);
        assert_eq!(s3.len(), 1);
        assert_eq!(s3[0].quote, q);
    }
}

//! `cases.txt` 의 문장을 읽어 있어야 할 구조와 없어야 할 구조를 확인합니다.

use klaw_syntax::{analyze, best_match, sentences, Grammar, Lattice};
use serde::Deserialize;

#[derive(Deserialize)]
struct Case {
    want: String,
    text: String,
    spans: Vec<(usize, usize)>,
    lattice: Lattice,
}

#[test]
fn cases() {
    let g = Grammar::parse(klaw_syntax::GRAMMAR).unwrap();
    let mut bad = vec![];
    for line in include_str!("cases.jsonl").lines() {
        let c: Case = serde_json::from_str(line).unwrap();
        let ss = sentences(&c.lattice, false);
        assert_eq!(ss.len(), 1, "{}", c.text);
        let o = analyze(&g, &ss[0]);
        let f = o.forest(&g, &ss[0]);
        if let Some(f) = &f {
            assert_eq!(f.violations(&g, &ss[0], &o.skipped, o.n_trees), Vec::<String>::new(), "{}", c.text);
        }
        let all = f.map_or(false, |f| best_match(&f, &ss[0], &c.spans).len() == c.spans.len());
        let ok = match c.want.as_str() {
            "+" => o.ok && all,
            "-" => o.ok && !all,
            n => o.n_reads == Some(n.parse().unwrap()),
        };
        if !ok {
            bad.push(format!("{} {} (읽기 {:?}, 건너뜀 {:?})", c.want, c.text, o.n_reads, o.skipped));
        }
    }
    assert!(bad.is_empty(), "\n{}", bad.join("\n"));
}

#[test]
fn grammar_errors() {
    for (text, why) in [
        ("%start S\nS → A ; 글", "모르는 기호"),
        ("%start S\nS → N ; 글\nS → N ; 글", "이미"),
        ("%start S\nS → T ; 글\nT → S ; 글\nT → N ; 글", "돈다"),
        ("%start X\nS → N ; 글", "시작 기호"),
        ("%start S\nS → N", "이름이 없음"),
    ] {
        assert!(Grammar::parse(text).unwrap_err().contains(why), "{text}");
    }
}

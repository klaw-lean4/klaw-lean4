//! 1단계 출력(`Lattice`)을 읽고 문장으로 자릅니다.

use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
pub struct Token {
    pub id: usize,
    pub kind: String,
    pub base: String,
    pub at: [usize; 2],
    pub from: usize,
    pub to: usize,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Lattice {
    pub n_vertex: usize,
    pub tokens: Vec<Token>,
}

/// 문장 하나. 꼭짓점 번호는 0부터 다시 매겼고, 토큰의 `id` 는 `Lattice` 의 번호 그대로입니다.
#[derive(Clone, Debug)]
pub struct Sentence {
    pub n_vertex: usize,
    pub tokens: Vec<Token>,
    /// 꼭짓점이 띄어 쓴 자리, 문장 부호 앞, 글 끝인가
    pub space: Vec<bool>,
}

impl Sentence {
    /// 여는 것과 닫는 것의 짝. 안쪽이 먼저 나옵니다.
    pub fn pairs(&self, open: &str, close: &str) -> Vec<(usize, usize)> {
        let (mut stack, mut out) = (vec![], vec![]);
        for t in &self.tokens {
            if t.kind == open {
                stack.push(t.from);
            } else if t.kind == close {
                if let Some(v) = stack.pop() {
                    out.push((v, t.to));
                }
            }
        }
        out
    }
}

/// 괄호와 따옴표 밖의 마침표에서 자릅니다. 조 제목, 항·호 번호, 개정 표지는 뺍니다.
pub fn sentences(l: &Lattice, article: bool) -> Vec<Sentence> {
    let end = l.n_vertex - 1;
    let mut out: Vec<Vec<&Token>> = vec![vec![]; l.n_vertex];
    for t in &l.tokens {
        out[t.from].push(t);
    }
    // 1단계가 정규식으로 자른 토큰은 그 자리에 하나뿐이다
    let only = |v: usize| if out[v].len() == 1 { out[v][0].kind.as_str() } else { "" };
    let mut skip = vec![false; l.n_vertex];
    let mut v = 0;
    if article && end > 0 && only(0) == "REF" {
        skip[0] = true;
        v = 1;
        if v < end && only(v) == "PO" {
            let mut depth = 0i32;
            while v < end {
                depth += (only(v) == "PO") as i32 - (only(v) == "PC") as i32;
                skip[v] = true;
                v += 1;
                if depth == 0 {
                    break;
                }
            }
        }
    }
    let (mut depth, mut cur, mut spans) = (0i32, vec![], vec![]);
    for w in v..end {
        let k = only(w);
        if k == "MARK" || k == "NOTE" {
            skip[w] = true;
            continue;
        }
        match k {
            "PO" | "QO" => depth += 1,
            "PC" | "QC" => depth = (depth - 1).max(0),
            _ => {}
        }
        cur.push(w);
        if k == "PE" && depth == 0 {
            spans.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        spans.push(cur);
    }
    spans
        .into_iter()
        .map(|vs| {
            let n = vs.len();
            let mut index = vec![n; l.n_vertex];
            for (i, &w) in vs.iter().enumerate() {
                index[w] = i;
            }
            let last = *vs.last().unwrap();
            let map = |mut x: usize| {
                while x <= last && skip[x] {
                    x += 1;
                }
                if x > last { n } else { index[x] }
            };
            let mut tokens: Vec<Token> = vs.iter().flat_map(|&w| out[w].iter()).map(|t| Token { from: index[t.from], to: map(t.to), ..(*t).clone() }).collect();
            tokens.sort_by_key(|t| (t.from, t.to, t.id));
            let mut space = vec![false; n + 1];
            space[n] = true;
            // 들어오는 토큰의 끝과 나가는 토큰의 시작 사이가 비었으면 띄어 쓴 자리다
            let (mut end, mut begin) = (vec![0; n + 1], vec![usize::MAX; n + 1]);
            for t in &tokens {
                end[t.to] = end[t.to].max(t.at[1]);
                begin[t.from] = begin[t.from].min(t.at[0]);
                if matches!(t.kind.as_str(), "PE" | "CM" | "DOT" | "PO" | "PC" | "QO" | "QC" | "OP") {
                    space[t.from] = true;
                    space[t.to] = true;
                }
            }
            for v in 1..n {
                space[v] |= begin[v] > end[v];
            }
            Sentence { n_vertex: n + 1, tokens, space }
        })
        .collect()
}

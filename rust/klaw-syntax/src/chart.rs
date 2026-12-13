//! 그래프 위의 CYK. 꼭짓점 두 개 사이를 덮는 기호를 모두 찾습니다.
//!
//! 글자열이 아니라 그래프를 읽으므로 칸은 (꼭짓점, 꼭짓점)입니다. 꼭짓점 번호는 위상 차례(1단계의 검사 L2)라서
//! 왼쪽 끝을 뒤에서부터, 오른쪽 끝을 앞에서부터 채우면 쓰는 칸이 늘 먼저 완성됩니다.

use crate::grammar::Grammar;

pub struct Chart {
    n: usize,
    words: usize,
    bits: Vec<u64>,
    /// 꼭짓점마다 비어 있지 않은 칸의 오른쪽 끝(오름차순)
    pub ends: Vec<Vec<usize>>,
}

impl Chart {
    pub fn has(&self, i: usize, j: usize, s: usize) -> bool {
        self.bits[(i * self.n + j) * self.words + s / 64] >> (s % 64) & 1 == 1
    }

    fn set(&mut self, i: usize, j: usize, s: usize) {
        self.bits[(i * self.n + j) * self.words + s / 64] |= 1 << (s % 64);
    }

    pub fn symbols(&self, i: usize, j: usize) -> Vec<usize> {
        let at = (i * self.n + j) * self.words;
        let mut out = vec![];
        for (w, &x) in self.bits[at..at + self.words].iter().enumerate() {
            let mut x = x;
            while x != 0 {
                out.push(w * 64 + x.trailing_zeros() as usize);
                x &= x - 1;
            }
        }
        out
    }

    /// `arcs`: (시작, 끝, 단말)
    pub fn build(g: &Grammar, space: &[bool], arcs: &[(usize, usize, usize)]) -> Chart {
        let n = space.len();
        let words = g.names.len().div_ceil(64);
        let mut c = Chart { n, words, bits: vec![0; n * n * words], ends: vec![vec![]; n] };
        for &(i, j, s) in arcs {
            c.set(i, j, s);
        }
        for i in (0..n.saturating_sub(1)).rev() {
            for k in i + 1..n {
                let at = (i * n + k) * words;
                if c.bits[at..at + words].iter().all(|&x| x == 0) {
                    continue;
                }
                for &(a, b) in &g.unary {
                    if c.has(i, k, b) && (space[k] || g.spaced[a].is_none()) {
                        c.set(i, k, a);
                    }
                }
                c.ends[i].push(k);
                let syms: Vec<usize> = c.symbols(i, k).into_iter().filter(|&s| !g.left[s].is_empty()).collect();
                if syms.is_empty() {
                    continue;
                }
                for q in 0..c.ends[k].len() {
                    let j = c.ends[k][q];
                    for &s in &syms {
                        for &(b, a) in &g.left[s] {
                            if c.has(k, j, b) {
                                c.set(i, j, a);
                            }
                        }
                    }
                }
            }
        }
        c
    }
}

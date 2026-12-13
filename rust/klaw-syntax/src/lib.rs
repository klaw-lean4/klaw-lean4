//! 2단계 구문 분석의 시범판. 명세는 `docs/proposals/compiler-phases-io.md` 5절.
//!
//! 1단계가 낸 형태소 후보 그래프를 받아, 문법이 허용하는 트리를 **모두** 공유 포리스트 하나에 담습니다.
//! 확률도 점수도 쓰지 않으므로 같은 입력과 같은 문법이면 결과가 같습니다.

pub mod chart;
pub mod forest;
pub mod grammar;
pub mod lattice;

pub use forest::{analyze, best_match, Forest, Outcome};
pub use grammar::Grammar;
pub use lattice::{sentences, Lattice, Sentence};

/// 저장소에 두는 문법.
pub const GRAMMAR: &str = include_str!("../grammar.txt");

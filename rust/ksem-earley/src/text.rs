//! 파이썬 쪽과 주고받는 줄 단위 텍스트 형식(의존성 없이 읽고 쓰기 위해).
//!
//! 입력:
//! ```text
//! G <기호 수> <비단말 마스크> <빈 규칙 기호 마스크> <Elems 또는 -1> <Args 또는 -1>
//! R <좌변> <요구 마스크> <우변 기호...>      (규칙 수만큼)
//! S <시작 기호>                              (문장마다)
//! L <품사 번호...>                           (어절마다)
//! E                                          (문장 끝)
//! ```
//! 출력(문장마다): `NO <best_k>` 또는 `OK <n> <기호 노드 수> <항목 노드 수>` 뒤에
//! `s <규칙>:<항목|->...` 줄과 `i <앞|->:t<어절>.<후보>|<앞|->:s<노드>...` 줄.
use crate::{extract_dag, recognize, Child, Grammar, Limits, Rule};
use std::fmt::Write;

fn nums<T: std::str::FromStr>(it: std::str::SplitWhitespace) -> Result<Vec<T>, String> {
    it.map(|x| x.parse::<T>().map_err(|_| format!("수가 아님: {x}"))).collect()
}

fn opt(v: i64) -> Option<usize> {
    if v < 0 { None } else { Some(v as usize) }
}

fn o(v: Option<usize>) -> String {
    v.map_or("-".into(), |x| x.to_string())
}

/// 입력 전체를 읽어 문장마다 결과를 이어 붙인 문자열을 돌려줍니다.
pub fn run(input: &str, limits: Limits) -> Result<String, String> {
    let mut lines = input.lines();
    let head = lines.next().ok_or("빈 입력")?;
    let mut w = head.split_whitespace();
    if w.next() != Some("G") {
        return Err("첫 줄은 G".into());
    }
    let h: Vec<i64> = nums(w)?;
    if h.len() != 5 {
        return Err("G 줄은 값 5개".into());
    }
    let mut rules = Vec::new();
    let mut out = String::new();
    let mut g: Option<Grammar> = None;
    let mut start = 0usize;
    let mut lat: Vec<Vec<usize>> = Vec::new();
    for line in lines {
        let mut w = line.split_whitespace();
        match w.next() {
            Some("R") => {
                let v: Vec<u64> = nums(w)?;
                if v.len() < 2 {
                    return Err("R 줄이 짧음".into());
                }
                rules.push(Rule { lhs: v[0] as usize, req: v[1], rhs: v[2..].iter().map(|&x| x as usize).collect() });
            }
            Some("S") => {
                if g.is_none() {
                    g = Some(
                        Grammar::new(h[0] as usize, h[1] as u64, h[2] as u64, std::mem::take(&mut rules),
                                     opt(h[3]), opt(h[4]), limits)
                            .map_err(|e| format!("문법 오류: {e:?}"))?,
                    );
                }
                start = nums::<usize>(w)?.first().copied().ok_or("S 줄에 시작 기호가 없음")?;
                lat.clear();
            }
            Some("L") => lat.push(nums(w)?),
            Some("E") => {
                let gr = g.as_ref().ok_or("S 없이 E")?;
                let c = recognize(gr, &lat, start).map_err(|e| format!("인식 오류: {e:?}"))?;
                if !c.parsed(start) {
                    writeln!(out, "NO {}", c.best_prefix()).unwrap();
                    continue;
                }
                let d = extract_dag(&c, start);
                writeln!(out, "OK {} {} {}", c.n, d.sym_nodes.len(), d.item_nodes.len()).unwrap();
                for s in &d.sym_nodes {
                    out.push('s');
                    for &(ri, iid) in s {
                        write!(out, " {}:{}", ri, o(iid)).unwrap();
                    }
                    out.push('\n');
                }
                for it in &d.item_nodes {
                    out.push('i');
                    for &(p, ch) in it {
                        match ch {
                            Child::Term { m, stem } => write!(out, " {}:t{}.{}", o(p), m, stem).unwrap(),
                            Child::Sym(s) => write!(out, " {}:s{}", o(p), s).unwrap(),
                        }
                    }
                    out.push('\n');
                }
            }
            Some(x) => return Err(format!("모르는 줄: {x}")),
            None => {}
        }
    }
    Ok(out)
}

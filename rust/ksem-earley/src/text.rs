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
    run_with(input, limits, false)
}

/// `cert` 이면 문장마다 인증서를 만들고 시험용 검사기로 확인한 줄(`C <항목 수> <근거 없음> <ok|bad@자리>`)을 덧붙입니다.
pub fn run_with(input: &str, limits: Limits, cert: bool) -> Result<String, String> {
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
                if cert {
                    let (ct, missing) = crate::certificate(&c);
                    let st = match crate::check_certificate(gr, &lat, &ct) {
                        Ok(()) => "ok".to_string(),
                        Err(i) => format!("bad@{i}"),
                    };
                    let pruned = crate::root_index(&c, &ct, start).map_or(0, |r| crate::prune_certificate(&ct, r).len());
                    let full = crate::recognize_with(gr, &lat, start, false).map_err(|e| format!("{e:?}"))?;
                    let cl = match crate::check_closed(gr, &lat, start, &full.items) {
                        Ok(()) => "closed".to_string(),
                        Err(e) => e.replace(' ', "_"),
                    };
                    let same = full.parsed(start) == c.parsed(start);
                    let req_same = {
                        let sr = crate::sym_req(gr);
                        gr.rules.iter().all(|r| r.req == r.rhs.iter().fold(0u64, |a, &x| a | sr[x]))
                    };
                    let pcl = crate::check_closed_with(gr, &lat, start, &c.items, true).is_ok();
                    if let Ok(dir) = std::env::var("KSEM_CLOSED_LEAN_DIR") {
                        // 파서가 실제로 쓰는 차트(요구 마스크로 예측을 줄인 것)를 그대로 인증한다.
                        crate::check_closed_with(gr, &lat, start, &c.items, true).map_err(|e| format!("줄인 차트 닫힘 실패: {e}"))?;
                        let (ts, bs, ws) = crate::lean_closed_tables(gr, &c.items, c.n);
                        let (srs, rrs) = crate::lean_req(gr);
                        let (gs, ls, _) = crate::lean_cert(gr, &lat, &[]);
                        let idx = std::fs::read_dir(&dir).map(|d| d.count()).unwrap_or(0);
                        let body = format!(
                            "import KLawC.Theories.EarleyCert\nopen KLawC.EarleyCert\nset_option maxRecDepth 1000000\n\n-- 항목 {}\ndef g : Gram := {gs}\ndef lat : Lat := {ls}\ndef T : Table := {ts}\ndef byLhs : List (List Nat) := {bs}\ndef W : Waits := {ws}\ndef symReq : List (List Nat) := {srs}\ndef ruleReq : List (List Nat) := {rrs}\n\nexample : reqOk g symReq ruleReq = true := by decide +kernel\nexample : closedT g lat {start} T byLhs W ruleReq = true := by decide +kernel\n",
                            c.items.len()
                        );
                        std::fs::write(format!("{dir}/Closed{idx:05}.lean"), body).map_err(|e| e.to_string())?;
                    }
                    writeln!(out, "C {} {} {} {} {} {} {} {} {}", ct.len(), missing, st, pruned, full.items.len(), cl, same, req_same, pcl).unwrap();
                    if let Ok(dir) = std::env::var("KSEM_CERT_LEAN_DIR") {
                        if let Some(r) = crate::root_index(&c, &ct, start) {
                            let pc = crate::prune_certificate(&ct, r);
                            if crate::check_certificate(gr, &lat, &pc).is_err() {
                                return Err("줄인 인증서 검사 실패".into());
                            }
                            let (gs, ls, cs) = crate::lean_cert(gr, &lat, &pc);
                            let idx = std::fs::read_dir(&dir).map(|d| d.count()).unwrap_or(0);
                            let body = format!(
                                "import KLawC.Theories.EarleyCert\nopen KLawC.EarleyCert\nset_option maxRecDepth 100000\n\ndef g : Gram := {gs}\ndef lat : Lat := {ls}\ndef cert : List Entry := {cs}\n\nexample : valid g lat cert = true := by decide +kernel\n"
                            );
                            std::fs::write(format!("{dir}/Cert{idx:05}.lean"), body).map_err(|e| e.to_string())?;
                        }
                    }
                }
                if !c.parsed(start) {
                    writeln!(out, "NO {}", c.best_prefix()).unwrap();
                    continue;
                }
                let d = extract_dag(&c, start);
                if cert {
                    writeln!(out, "T {}", crate::count_trees(&d)).unwrap();
                }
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

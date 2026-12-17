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

fn opt_special(s: &str) -> Result<Option<usize>, String> {
    let v: i64 = s.parse().map_err(|_| format!("수가 아님: {s}"))?;
    if v == -1 {
        Ok(None)
    } else if v >= 0 {
        usize::try_from(v).map(Some).map_err(|_| format!("범위 밖 기호 번호: {s}"))
    } else {
        Err(format!("특수 기호는 -1 또는 0 이상이어야 함: {s}"))
    }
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
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Phase {
        Rules,
        InSent(usize),
        AfterSent,
    }

    let mut lines = input.lines();
    let head = lines.next().ok_or("빈 입력")?;
    let mut w = head.split_whitespace();
    if w.next() != Some("G") {
        return Err("첫 줄은 G".into());
    }
    let g_toks: Vec<&str> = w.collect();
    if g_toks.len() != 5 {
        return Err("G 줄은 값 5개".into());
    }
    let num_syms: usize = g_toks[0].parse().map_err(|_| format!("수가 아님(기호 수): {}", g_toks[0]))?;
    let nonterm: u64 = g_toks[1].parse().map_err(|_| format!("유효하지 않은 비단말 마스크: {}", g_toks[1]))?;
    let nullable: u64 = g_toks[2].parse().map_err(|_| format!("유효하지 않은 빈 규칙 마스크: {}", g_toks[2]))?;
    let elems_sym = opt_special(g_toks[3])?;
    let args_sym = opt_special(g_toks[4])?;

    let mut rules = Vec::new();
    let mut out = String::new();
    let mut g: Option<Grammar> = None;
    let mut phase = Phase::Rules;
    let mut lat: Vec<Vec<usize>> = Vec::new();
    for line in lines {
        let mut w = line.split_whitespace();
        match w.next() {
            Some("R") => {
                if phase != Phase::Rules {
                    return Err("S 뒤에는 R 줄을 둘 수 없음".into());
                }
                let v: Vec<u64> = nums(w)?;
                if v.len() < 2 {
                    return Err("R 줄이 짧음".into());
                }
                let lhs = usize::try_from(v[0]).map_err(|_| "R 좌변 범위 초과".to_string())?;
                let mut rhs = Vec::with_capacity(v.len() - 2);
                for &x in &v[2..] {
                    rhs.push(usize::try_from(x).map_err(|_| "R 우변 범위 초과".to_string())?);
                }
                rules.push(Rule { lhs, req: v[1], rhs });
            }
            Some("S") => {
                if matches!(phase, Phase::InSent(_)) {
                    return Err("이전 문장 E 없이 S 중복".into());
                }
                let sv: Vec<usize> = nums(w)?;
                if sv.len() != 1 {
                    return Err("S 줄은 시작 기호 1개여야 함".into());
                }
                if g.is_none() {
                    g = Some(
                        Grammar::new(
                            num_syms,
                            nonterm,
                            nullable,
                            std::mem::take(&mut rules),
                            elems_sym,
                            args_sym,
                            limits,
                        )
                        .map_err(|e| format!("문법 오류: {e:?}"))?,
                    );
                }
                lat.clear();
                phase = Phase::InSent(sv[0]);
            }
            Some("L") => {
                if !matches!(phase, Phase::InSent(_)) {
                    return Err("열린 문장(S) 없이 L".into());
                }
                lat.push(nums(w)?);
            }
            Some("E") => {
                if w.next().is_some() {
                    return Err("E 줄에 여분 토큰이 있음".into());
                }
                let Phase::InSent(start) = phase else {
                    return Err("열린 문장(S) 없이 E".into());
                };
                phase = Phase::AfterSent;
                let cur_lat = std::mem::take(&mut lat);
                let gr = g.as_ref().ok_or("S 없이 E")?;
                let c = recognize(gr, &cur_lat, start).map_err(|e| format!("인식 오류: {e:?}"))?;
                if cert {
                    let (ct, missing) = crate::certificate(&c);
                    let st = match crate::check_certificate(gr, &cur_lat, &ct) {
                        Ok(()) => "ok".to_string(),
                        Err(i) => format!("bad@{i}"),
                    };
                    let pruned = crate::root_index(&c, &ct, start).map_or(0, |r| crate::prune_certificate(&ct, r).len());
                    let full = crate::recognize_with(gr, &cur_lat, start, false).map_err(|e| format!("{e:?}"))?;
                    let cl = match crate::check_closed(gr, &cur_lat, start, &full.items) {
                        Ok(()) => "closed".to_string(),
                        Err(e) => e.replace(' ', "_"),
                    };
                    let same = full.parsed(start) == c.parsed(start);
                    let req_same = {
                        let sr = crate::sym_req(gr);
                        gr.rules.iter().all(|r| r.req == r.rhs.iter().fold(0u64, |a, &x| a | sr[x]))
                    };
                    let pcl = crate::check_closed_with(gr, &cur_lat, start, &c.items, true).is_ok();
                    if let Ok(dir) = std::env::var("KSEM_CLOSED_LEAN_DIR") {
                        // 파서가 실제로 쓰는 차트(요구 마스크로 예측을 줄인 것)를 그대로 인증한다.
                        crate::check_closed_with(gr, &cur_lat, start, &c.items, true).map_err(|e| format!("줄인 차트 닫힘 실패: {e}"))?;
                        let (ts, bs, ws) = crate::lean_closed_tables(gr, &c.items, c.n);
                        let (srs, rrs) = crate::lean_req(gr);
                        let (gs, ls, _) = crate::lean_cert(gr, &cur_lat, &[]);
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
                            if crate::check_certificate(gr, &cur_lat, &pc).is_err() {
                                return Err("줄인 인증서 검사 실패".into());
                            }
                            let (gs, ls, cs) = crate::lean_cert(gr, &cur_lat, &pc);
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
    match phase {
        Phase::AfterSent => Ok(out),
        Phase::InSent(_) => Err("문장 끝 E 누락".into()),
        Phase::Rules => Err("문장(S..E)이 없음".into()),
    }
}

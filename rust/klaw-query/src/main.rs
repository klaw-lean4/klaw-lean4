//! `kq` CLI: Klaw Plane 1 그래프·영향분석·검색 도구 (`#388` Part 4).

use klaw_query::{analyze_impact, search_laws, ImpactMode};
use klaw_store::key::Provenance12;
use klaw_store::manifest::verify_store;
use serde_json::json;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

fn usage() {
    eprintln!(
        "usage: kq <subcommand> [args...] --store <DIR> [--json]\n\
         \n\
         subcommands:\n\
           law <law_id>\n\
           cites <law_id>\n\
           cited-by <law_id>\n\
           scc\n\
           dominators <root_law_id>\n\
           stats\n\
           impact --mode kterm|knorm|tag|pred|cfg [--req-mask N] [--target-id N]\n\
           search <query> [--limit N]"
    );
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        usage();
        return ExitCode::SUCCESS;
    }
    let cmd = args[0].as_str();
    let mut store_dir: Option<String> = None;
    let mut as_json = false;
    let mut mode = String::from("cfg");
    let mut req_mask: u32 = 0;
    let mut target_id: Option<u32> = None;
    let mut limit: usize = 20;
    let mut pos: Vec<String> = Vec::new();

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--store" if i + 1 < args.len() => { store_dir = Some(args[i + 1].clone()); i += 2; }
            "--json" => { as_json = true; i += 1; }
            "--mode" if i + 1 < args.len() => { mode = args[i + 1].clone(); i += 2; }
            "--req-mask" if i + 1 < args.len() => { req_mask = args[i + 1].parse().unwrap_or(0); i += 2; }
            "--target-id" if i + 1 < args.len() => { target_id = args[i + 1].parse().ok(); i += 2; }
            "--limit" if i + 1 < args.len() => { limit = args[i + 1].parse().unwrap_or(20); i += 2; }
            s if !s.starts_with('-') => { pos.push(s.to_string()); i += 1; }
            other => {
                eprintln!("알 수 없는 인자: {other}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(sdir) = store_dir else {
        eprintln!("--store <DIR> 가 필요합니다");
        return ExitCode::from(2);
    };
    let sdir_p = Path::new(&sdir);
    let (manifest, graph) = match verify_store(sdir_p) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("store 검증 실패: {e}");
            return ExitCode::from(1);
        }
    };

    match cmd {
        "stats" => {
            if as_json {
                println!("{}", serde_json::to_string_pretty(&manifest).unwrap());
            } else {
                println!("v{} ({}) laws={} edges={} ext_sentinels={}",
                    manifest.version, manifest.snap_date, manifest.laws_count, manifest.edges_count, manifest.ext_sentinels_count);
            }
        }
        "law" => {
            let Some(lid) = pos.first() else { eprintln!("law_id 필요"); return ExitCode::from(2); };
            let Some(idx) = graph.find_law_idx(lid) else { eprintln!("법령 없음: {lid}"); return ExitCode::from(1); };
            let l = &graph.laws[idx as usize];
            if as_json {
                println!("{}", serde_json::to_string_pretty(l).unwrap());
            } else {
                println!("{} | {} ({}) eff={}", l.law_id, l.name, l.kind, l.effective);
            }
        }
        "cites" => {
            let Some(lid) = pos.first() else { eprintln!("law_id 필요"); return ExitCode::from(2); };
            let Some(idx) = graph.find_law_idx(lid) else { eprintln!("법령 없음: {lid}"); return ExitCode::from(1); };
            let rows: Vec<_> = graph.cites(idx).into_iter().map(|(dst, m)| {
                json!({"dst": graph.node_label(dst), "kind": m.kind, "src_jo": m.src_art_jo, "dst_jo": m.dst_art_jo})
            }).collect();
            if as_json {
                println!("{}", serde_json::to_string_pretty(&rows).unwrap());
            } else {
                for r in rows { println!("{}", r); }
            }
        }
        "cited-by" => {
            let Some(lid) = pos.first() else { eprintln!("law_id 필요"); return ExitCode::from(2); };
            let Some(idx) = graph.find_law_idx(lid) else { eprintln!("법령 없음: {lid}"); return ExitCode::from(1); };
            let rows: Vec<_> = graph.cited_by(idx).into_iter().map(|(src, m)| {
                json!({"src": graph.node_label(src), "kind": m.kind, "src_jo": m.src_art_jo, "dst_jo": m.dst_art_jo})
            }).collect();
            if as_json {
                println!("{}", serde_json::to_string_pretty(&rows).unwrap());
            } else {
                for r in rows { println!("{}", r); }
            }
        }
        "scc" => {
            let sccs: Vec<Vec<String>> = graph
                .tarjan_scc()
                .into_iter()
                .map(|c| c.into_iter().map(|i| graph.node_label(i)).collect())
                .collect();
            if as_json {
                println!("{}", serde_json::to_string_pretty(&sccs).unwrap());
            } else {
                for c in sccs { println!("{}", c.join(" <-> ")); }
            }
        }
        "dominators" => {
            let Some(lid) = pos.first() else { eprintln!("root_law_id 필요"); return ExitCode::from(2); };
            let Some(idx) = graph.find_law_idx(lid) else { eprintln!("법령 없음: {lid}"); return ExitCode::from(1); };
            let doms: Vec<_> = graph.dominators(idx).into_iter().map(|(u, d)| {
                json!({"node": graph.node_label(u), "idom": graph.node_label(d)})
            }).collect();
            if as_json {
                println!("{}", serde_json::to_string_pretty(&doms).unwrap());
            } else {
                for r in doms { println!("{}", r); }
            }
        }
        "impact" => {
            let m = match ImpactMode::parse(&mode) {
                Ok(x) => x,
                Err(e) => { eprintln!("{e}"); return ExitCode::from(2); }
            };
            let prov: Vec<Provenance12> = match &manifest.provenance_file {
                Some(pf) => match fs::read(sdir_p.join(pf)).and_then(|b| {
                    serde_json::from_slice(&b).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
                }) {
                    Ok(v) => v,
                    Err(e) => { eprintln!("provenance 로드 실패: {e}"); return ExitCode::from(1); }
                },
                None => Vec::new(),
            };
            let rep = analyze_impact(&prov, m, req_mask, target_id);
            if as_json {
                println!("{}", serde_json::to_string_pretty(&rep).unwrap());
            } else {
                println!("mode={} total={} impacted={} full_fallback={}",
                    rep.mode, rep.total_units, rep.impacted_indices.len(), rep.full_fallback);
            }
        }
        "search" => {
            let Some(q) = pos.first() else { eprintln!("검색어 필요"); return ExitCode::from(2); };
            let hits = search_laws(&graph, q, limit);
            if as_json {
                println!("{}", serde_json::to_string_pretty(&hits).unwrap());
            } else {
                for h in hits { println!("{} | {} (score={})", h.law_id, h.name, h.score); }
            }
        }
        other => {
            eprintln!("알 수 없는 서브커맨드: {other}");
            usage();
            return ExitCode::from(2);
        }
    }
    ExitCode::SUCCESS
}

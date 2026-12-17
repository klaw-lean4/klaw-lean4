//! `klaw-kb`: 국가법령정보센터 법령정보 지식베이스 수집·게이트·단건 추적 CLI (#368).
use klaw_kb::client::{KbClient, DEFAULT_BASE_URL};
use klaw_kb::extract::{extract_query_terms, load_or_extract_failures};
use klaw_kb::gate::run_gate;
use klaw_kb::import_snap::import_snapshot_to_cache;
use klaw_kb::store::KbStore;
use ksem_front::kterm::TermTable;
use ksem_front::{analyze_item_with_table, analyze_text_with_table};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn usage() {
    eprintln!(
        "사용법: klaw-kb <명령> [인자...]\n\
         \n\
         명령:\n\
           fetch        --cache <DIR> [--from-build <OUT>] [--queries <FILE>] [--targets lstrmAI,dlytrm,dlytrmRlt,lstrmRlt]\n\
                        [--max-queries N] [--rps 4] [--oc <KEY>] [--base-url <URL>] [--refresh]\n\
           import-snap  --snap <SNAP_DIR> --cache <DIR> [--jobs N] [--limit N]\n\
           gate         --cache <DIR> --build <OUT> --work <DIR> [--min-gain 2] [--accept <OUT_JSON>]\n\
           inspect      --rules <JSON> --text <문장> [--item]"
    );
}

fn parse_args(args: &[String]) -> (BTreeMap<String, String>, Vec<String>) {
    let mut opts = BTreeMap::new();
    let mut flags = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if let Some(key) = a.strip_prefix("--") {
            if matches!(key, "refresh" | "item" | "help") {
                flags.push(key.to_string());
            } else if i + 1 < args.len() {
                opts.insert(key.to_string(), args[i + 1].clone());
                i += 1;
            } else {
                eprintln!("옵션 값이 없습니다: {a}");
                std::process::exit(2);
            }
        }
        i += 1;
    }
    (opts, flags)
}

fn load_queries(opts: &BTreeMap<String, String>, cache_dir: &Path) -> Result<Vec<String>, String> {
    let max_q: usize = opts
        .get("max-queries")
        .and_then(|s| s.parse().ok())
        .unwrap_or(300);
    if let Some(qf) = opts.get("queries") {
        let f = File::open(qf).map_err(|e| format!("질의 파일 열기 실패: {e}"))?;
        let mut rd = BufReader::new(f);
        let mut raw = Vec::new();
        let mut qs = Vec::new();
        let mut bad = 0usize;
        loop {
            raw.clear();
            match rd.read_until(b'\n', &mut raw) {
                Ok(0) => break,
                Ok(_) => {}
                Err(_) => {
                    bad += 1;
                    break;
                }
            }
            let Ok(line) = std::str::from_utf8(&raw) else {
                bad += 1;
                continue;
            };
            let t = line.trim();
            if !t.is_empty() && !t.starts_with('#') {
                qs.push(t.to_string());
            }
        }
        if bad > 0 {
            eprintln!("[klaw-kb] 경고: 질의 파일 손상 줄 {bad}건 건너뜀");
        }
        if max_q > 0 && qs.len() > max_q {
            qs.truncate(max_q);
        }
        return Ok(qs);
    }
    if let Some(build) = opts.get("from-build") {
        let failures = load_or_extract_failures(Path::new(build), &cache_dir.join("failures.jsonl"))?;
        return Ok(extract_query_terms(&failures, max_q));
    }
    Err("--queries <FILE> 또는 --from-build <OUT> 중 하나가 필요합니다.".to_string())
}

fn cmd_fetch(opts: &BTreeMap<String, String>, flags: &[String]) -> Result<(), String> {
    let cache_dir = opts
        .get("cache")
        .ok_or_else(|| "--cache <DIR>가 필요합니다.".to_string())?;
    let oc = opts
        .get("oc")
        .cloned()
        .or_else(|| std::env::var("KLAW_OC").ok())
        .or_else(|| std::env::var("LAW_OC").ok())
        .unwrap_or_default();
    if oc.trim().is_empty() {
        return Err("인증키(OC)가 없습니다. --oc 인자 또는 KLAW_OC/LAW_OC 환경변수를 설정하세요.".to_string());
    }
    let base_url = opts
        .get("base-url")
        .map(String::as_str)
        .unwrap_or(DEFAULT_BASE_URL);
    let rps: f64 = opts.get("rps").and_then(|s| s.parse().ok()).unwrap_or(4.0);
    let targets: Vec<String> = opts
        .get("targets")
        .map(|s| s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect())
        .unwrap_or_else(|| {
            vec![
                "lstrmAI".to_string(),
                "dlytrm".to_string(),
                "dlytrmRlt".to_string(),
                "lstrmRlt".to_string(),
            ]
        });
    let refresh = flags.iter().any(|f| f == "refresh");

    let store = KbStore::open(Path::new(cache_dir))?;
    let queries = load_queries(opts, Path::new(cache_dir))?;
    if targets.is_empty() || queries.is_empty() {
        return Err("수집할 타깃 또는 질의어가 비어 있습니다.".to_string());
    }
    let mut done = if refresh {
        Default::default()
    } else {
        store.load_done()
    };
    let mut client = KbClient::new(base_url, oc, rps, 20);

    let total_calls = (targets.len() * queries.len()) as u64;
    let mut ok_calls = 0u64;
    let mut fail_calls = 0u64;
    let mut skip_calls = 0u64;

    for target in &targets {
        for q in &queries {
            let key = (target.clone(), q.clone());
            if done.contains(&key) {
                skip_calls += 1;
                let done_now = ok_calls + fail_calls + skip_calls;
                if done_now % 500 == 0 || done_now == total_calls {
                    eprintln!("[klaw-kb fetch] 진행: {done_now}/{total_calls} (성공 {ok_calls}, 건너뜀 {skip_calls}, 실패 {fail_calls})");
                }
                continue;
            }
            let res: Result<usize, String> = match target.as_str() {
                "lstrmAI" => (|| -> Result<usize, String> {
                    const DISPLAY: u32 = 50;
                    let mut page: u32 = 1;
                    let mut fetched = 0usize;
                    loop {
                        let (items, total) = client.fetch_lstrm_ai(q, page, DISPLAY)?;
                        let n = items.len();
                        if n > 0 {
                            store.append_jsonl("lstrm_ai.jsonl", &items)?;
                        }
                        fetched += n;
                        if n == 0 || (total > 0 && fetched as u64 >= total) || n < DISPLAY as usize {
                            break;
                        }
                        page += 1;
                    }
                    Ok(fetched)
                })(),
                "dlytrm" => (|| -> Result<usize, String> {
                    const DISPLAY: u32 = 50;
                    let mut page: u32 = 1;
                    let mut fetched = 0usize;
                    loop {
                        let (items, total) = client.fetch_dlytrm(q, page, DISPLAY)?;
                        let n = items.len();
                        if n > 0 {
                            store.append_jsonl("dlytrm.jsonl", &items)?;
                        }
                        fetched += n;
                        if n == 0 || (total > 0 && fetched as u64 >= total) || n < DISPLAY as usize {
                            break;
                        }
                        page += 1;
                    }
                    Ok(fetched)
                })(),
                "dlytrmRlt" => client.fetch_dlytrm_rlt(q).and_then(|items| {
                    let n = items.len();
                    store.append_jsonl("dlytrm_rlt.jsonl", &items)?;
                    Ok(n)
                }),
                "lstrmRlt" => client.fetch_lstrm_rlt(q).and_then(|items| {
                    let n = items.len();
                    store.append_jsonl("lstrm_rlt.jsonl", &items)?;
                    Ok(n)
                }),
                "lstrmRltJo" => client.fetch_lstrm_rlt_jo(q).and_then(|items| {
                    let n = items.len();
                    store.append_jsonl("article_rlt.jsonl", &items)?;
                    Ok(n)
                }),
                "joRltLstrm" => client.fetch_jo_rlt_lstrm(q).and_then(|items| {
                    let n = items.len();
                    store.append_jsonl("article_rlt.jsonl", &items)?;
                    Ok(n)
                }),
                other => Err(format!("지원하지 않는 target: {other}")),
            };
            match res {
                Ok(n) => {
                    store.mark_done(target, q, n)?;
                    done.insert(key);
                    ok_calls += 1;
                }
                Err(e) => {
                    let redacted = client.redact(&e);
                    let _ = store.append_failed(target, q, &redacted);
                    eprintln!("[klaw-kb] 실패 ({target}, {q}): {redacted}");
                    fail_calls += 1;
                }
            }
            let done_now = ok_calls + fail_calls + skip_calls;
            if done_now % 100 == 0 || done_now == total_calls {
                eprintln!("[klaw-kb fetch] 진행: {done_now}/{total_calls} (성공 {ok_calls}, 건너뜀 {skip_calls}, 실패 {fail_calls})");
            }
        }
    }
    if ok_calls > 0 || skip_calls > 0 {
        store.write_manifest()?;
    }
    println!(
        "[klaw-kb fetch] 완료: 질의 {}개, 타깃 {:?}, 성공 {ok_calls}, 건너뜀 {skip_calls}, 실패 {fail_calls}",
        queries.len(),
        targets
    );
    if fail_calls > 0 {
        return Err(format!(
            "수집 중 실패 {fail_calls}건 발생 (성공 {ok_calls}, 건너뜀 {skip_calls})"
        ));
    }
    Ok(())
}

fn cmd_gate(opts: &BTreeMap<String, String>) -> Result<(), String> {
    let cache_dir = opts
        .get("cache")
        .ok_or_else(|| "--cache <DIR>가 필요합니다.".to_string())?;
    let build_dir = opts
        .get("build")
        .ok_or_else(|| "--build <OUT>이 필요합니다.".to_string())?;
    let work_dir = opts
        .get("work")
        .ok_or_else(|| "--work <DIR>가 필요합니다.".to_string())?;
    let min_gain: u64 = opts
        .get("min-gain")
        .and_then(|s| s.parse().ok())
        .unwrap_or(2);

    let store = KbStore::open_existing(Path::new(cache_dir))?;
    let legal_terms = store.read_lstrm_ai();
    let mut relations = store.read_dlytrm_rlt();
    relations.extend(store.read_lstrm_rlt());
    if legal_terms.is_empty() && relations.is_empty() {
        return Err(format!(
            "캐시에 유효한 용어·연계 데이터가 없습니다: {cache_dir}"
        ));
    }
    let failures = load_or_extract_failures(Path::new(build_dir), &store.path("failures.jsonl"))?;
    if failures.is_empty() {
        return Err(format!(
            "추출된 실패 문장이 0건입니다: {build_dir}"
        ));
    }
    fs::create_dir_all(work_dir).map_err(|e| format!("work 디렉터리 생성 실패: {e}"))?;

    let (table, verdicts) = run_gate(&legal_terms, &relations, &failures, min_gain);

    let verdict_path = PathBuf::from(work_dir).join("verdict.jsonl");
    let mut vf = File::create(&verdict_path).map_err(|e| format!("verdict.jsonl 생성 실패: {e}"))?;
    let mut reject_reasons: BTreeMap<String, u64> = BTreeMap::new();
    let mut total_gain = 0u64;
    let mut accepted = 0u64;
    for v in &verdicts {
        let line = serde_json::to_string(v).map_err(|e| format!("verdict 직렬화 실패: {e}"))?;
        writeln!(vf, "{line}").map_err(|e| format!("verdict 쓰기 실패: {e}"))?;
        if v.ok {
            accepted += 1;
            total_gain += v.gain;
        } else if let Some(why) = &v.why {
            *reject_reasons.entry(why.clone()).or_insert(0) += 1;
        }
    }

    println!(
        "[klaw-kb gate] 실패 문장 {}종, 후보 {}건, 채택 {}건(명사 {}·치환 {}), 새로 읽힌 건수(가중합) {}, 탈락 사유: {:?}",
        failures.len(),
        verdicts.len(),
        accepted,
        table.nouns.len(),
        table.substitutions.len(),
        total_gain,
        reject_reasons
    );

    if let Some(out_json) = opts.get("accept") {
        let out_path = Path::new(out_json);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("출력 상위 디렉터리 생성 실패: {e}"))?;
        }
        let data = serde_json::to_string_pretty(&table)
            .map_err(|e| format!("규칙 표 직렬화 실패: {e}"))?;
        let tmp = format!("{out_json}.tmp");
        fs::write(&tmp, format!("{data}\n")).map_err(|e| format!("임시 파일 쓰기 실패: {e}"))?;
        fs::rename(&tmp, out_path).map_err(|e| format!("규칙 표 교체 실패: {e}"))?;
        println!("[klaw-kb gate] 규칙 표 저장 완료: {out_json}");
    }
    Ok(())
}

fn cmd_inspect(opts: &BTreeMap<String, String>, flags: &[String]) -> Result<(), String> {
    let text = opts
        .get("text")
        .ok_or_else(|| "--text <문장>이 필요합니다.".to_string())?;
    let table = if let Some(path) = opts.get("rules") {
        let raw = fs::read_to_string(path).map_err(|e| format!("규칙 표 읽기 실패: {e}"))?;
        TermTable::from_json(&raw)?
    } else {
        TermTable::empty()
    };
    let is_item = flags.iter().any(|f| f == "item");
    let mut s = String::new();
    if is_item {
        let (ok, v) = analyze_item_with_table(text, &table);
        v.dumps(&mut s);
        println!("{{\"ok\": {ok}, \"res\": {s}}}");
    } else {
        let vs = analyze_text_with_table(text, false, &table);
        let parts: Vec<String> = vs
            .into_iter()
            .map(|v| {
                let mut buf = String::new();
                v.dumps(&mut buf);
                buf
            })
            .collect();
        println!("[{}]", parts.join(","));
    }
    Ok(())
}

fn cmd_import_snap(opts: &BTreeMap<String, String>) -> Result<(), String> {
    let snap_dir = opts
        .get("snap")
        .ok_or_else(|| "--snap <SNAP_DIR>가 필요합니다.".to_string())?;
    let cache_dir = opts
        .get("cache")
        .ok_or_else(|| "--cache <DIR>가 필요합니다.".to_string())?;
    let jobs: usize = opts
        .get("jobs")
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| {
            std::thread::available_parallelism()
                .map(|n| n.get().clamp(1, 8))
                .unwrap_or(4)
        });
    let limit: usize = opts
        .get("limit")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let rep = import_snapshot_to_cache(Path::new(snap_dir), Path::new(cache_dir), jobs, limit)?;
    println!("{}", serde_json::to_string_pretty(&rep).map_err(|e| e.to_string())?);
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        usage();
        return ExitCode::from(2);
    };
    let (opts, flags) = parse_args(&args[1..]);
    if flags.iter().any(|f| f == "help") || matches!(cmd, "-h" | "--help") {
        usage();
        return ExitCode::SUCCESS;
    }
    let res = match cmd {
        "fetch" => cmd_fetch(&opts, &flags),
        "import-snap" => cmd_import_snap(&opts),
        "gate" => cmd_gate(&opts),
        "inspect" => cmd_inspect(&opts, &flags),
        other => Err(format!("알 수 없는 명령: {other}")),
    };
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("[klaw-kb] 오류: {e}");
            ExitCode::from(1)
        }
    }
}

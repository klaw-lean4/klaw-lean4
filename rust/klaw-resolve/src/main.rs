//! klaw-resolve [--jobs N] [--annex] --out DIR INPUT.jsonl...
//!
//! 입력: 한 줄에 법령 dict 하나(JSONL). 두 가지 꼴을 받는다(첫 줄로 가린다).
//!   - 법령 dict 그대로 (`b.laws` 를 json.dumps 한 것)
//!   - klaw-xml parse 의 `{"file", "law", "err"}` 줄. 문맥 전용은 `klaw-xml parse --ctx` 의 출력을 뒤에 이어 준다
//! 어느 꼴이든 stage_parse 처럼 거른다: 오류·id 없는 법령은 빼고, 같은 id 는 먼저 읽은 것만 쓴다.
//! 입력 파일을 두 번 읽는다. 1차는 문맥(이름 → id, 살아 있는 조, 겹치는 이름)만, 2차는 법령을 창 단위로
//! 병렬로 풀고 바로 내보낸다. 문맥은 모든 스레드가 참조로 함께 읽는다.
//!
//! 출력: DIR/refs.jsonl, DIR/deleg.jsonl, DIR/junyong.jsonl (--annex 면 DIR/annex.jsonl).
//! 각 파일의 줄 순서는 파이썬 resolve 가 돌려주는 목록의 순서와 같다(법령 순서대로 이어 붙임).

use klaw_resolve::{
    annex_one, resolve_one, resolve_one_tracked, write_annex, write_deleg, write_ref, Ctx, Law,
    LawHead, ResolveWitness, Wrapped,
};
use rayon::prelude::*;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

const WINDOW: usize = 256;
const RESOLVE_SRC_HASH: &str = env!("KLAW_RESOLVE_SRC_HASH");
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn usage() -> ! {
    eprintln!("usage: klaw-resolve [--jobs N] [--annex] [--cache-dir DIR] --out DIR INPUT.jsonl...");
    std::process::exit(2);
}

fn die(msg: String) -> ! {
    eprintln!("klaw-resolve: {}", msg);
    std::process::exit(1);
}

/// 입력 줄을 창 단위로 읽어 f 에 넘긴다. 빈 줄은 건너뛴다.
fn for_windows(inputs: &[String], mut f: impl FnMut(Vec<String>)) {
    let mut win = Vec::with_capacity(WINDOW);
    for p in inputs {
        let fh = std::fs::File::open(p).unwrap_or_else(|e| die(format!("{}: {}", p, e)));
        for line in BufReader::with_capacity(1 << 20, fh).lines() {
            let line = line.unwrap_or_else(|e| die(format!("{}: {}", p, e)));
            if line.trim().is_empty() {
                continue;
            }
            win.push(line);
            if win.len() == WINDOW {
                f(std::mem::take(&mut win));
            }
        }
    }
    if !win.is_empty() {
        f(win);
    }
}

fn decode<L: DeserializeOwned>(line: &str, wrapped: bool) -> Result<Option<L>, String> {
    if wrapped {
        let w: Wrapped<L> = serde_json::from_str(line).map_err(|e| e.to_string())?;
        if w.err.is_some() {
            return Ok(None);
        }
        Ok(w.law)
    } else {
        serde_json::from_str::<L>(line).map(Some).map_err(|e| e.to_string())
    }
}

/// `klaw-resolve probe`: 한 줄에 JSON 문자열 하나를 받아 손으로 옮긴 정규식(CITE, REL_PI, ANNEX_A/B, mask_quotes)의
/// 맞춤을 낸다(위치는 글자 단위). compare.py --fuzz 가 파이썬 re 와 견준다.
fn probe() {
    use serde_json::{json, Value};
    let stdin = std::io::stdin();
    let mut out = BufWriter::new(std::io::stdout().lock());
    for line in stdin.lock().lines() {
        let s: String = serde_json::from_str(&line.unwrap()).unwrap();
        let ci = |b: usize| s[..b].chars().count();
        let opt = |v: Option<&str>| -> Value { v.map_or(Value::Null, Value::from) };
        let cite: Vec<Value> = klaw_resolve::cite_iter(&s)
            .iter()
            .map(|c| {
                json!([ci(c.start), ci(c.end), opt(c.law), opt(c.rel), c.a, opt(c.ab), opt(c.p), opt(c.i), opt(c.ib), opt(c.m)])
            })
            .collect();
        let ch: Vec<char> = s.chars().collect();
        let sp = |x: Option<klaw_resolve::relpi::Span>| -> Value { x.map_or(Value::Null, |x| Value::from(ch[x.0..x.1].iter().collect::<String>())) };
        let pc = |x: Option<usize>| -> Value { x.map_or(Value::Null, |k| Value::from(ch[k].to_string())) };
        let relpi: Vec<Value> = klaw_resolve::relpi::find_iter(&ch)
            .iter()
            .map(|m| json!([m.start, m.end, sp(m.same), sp(m.p), sp(m.i), sp(m.ib), pc(m.m1), sp(m.i2), sp(m.ib2), pc(m.m2)]))
            .collect();
        let annex = |k: u8| -> Vec<Value> {
            klaw_resolve::annex_iter(klaw_resolve::annex_rx(k), &s)
                .iter()
                .map(|c| {
                    let m = c.get(0).unwrap();
                    json!([ci(m.start()), ci(m.end()), c.get(1).map(|x| x.as_str()), c.get(2).map(|x| x.as_str())])
                })
                .collect()
        };
        let v = json!({"cite": cite, "relpi": relpi, "annex_a": annex(1), "annex_b": annex(2), "mask": klaw_resolve::mask_quotes(&s)});
        writeln!(out, "{}", v).unwrap();
    }
}

#[derive(Serialize, Deserialize)]
struct CachedResolveLaw {
    witness: ResolveWitness,
    r: String,
    d: String,
    j: String,
    a: String,
    counts: [usize; 4],
}

fn cache_key_hex(wrapped: bool, annex: bool, line: &str) -> String {
    let mut h = Sha256::new();
    h.update([wrapped as u8, annex as u8]);
    h.update(line.as_bytes());
    let d = h.finalize();
    let mut s = String::with_capacity(64);
    for b in d {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn gc_resolve_cache_versions(cache_root: &Path, current_name: &str, keep: usize) {
    let Ok(rd) = fs::read_dir(cache_root) else { return };
    let mut entries: Vec<(std::time::SystemTime, String, PathBuf)> = Vec::new();
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().into_owned();
        if !name.starts_with("resolve_v_") {
            continue;
        }
        if !ent.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let mtime = ent
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        entries.push((mtime, name, ent.path()));
    }
    entries.sort_by(|a, b| {
        let a_cur = a.1 == current_name;
        let b_cur = b.1 == current_name;
        b_cur.cmp(&a_cur).then_with(|| b.0.cmp(&a.0)).then_with(|| b.1.cmp(&a.1))
    });
    for (_, _, path) in entries.into_iter().skip(keep) {
        let _ = fs::remove_dir_all(path);
    }
}

fn write_cache_entry(dst: &Path, entry: &CachedResolveLaw) {
    let Some(parent) = dst.parent() else { return };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let Ok(bytes) = serde_json::to_vec(entry) else { return };
    let seq = TMP_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
    let mut tmp_os = dst.as_os_str().to_os_string();
    tmp_os.push(format!(".{}.{}.tmp", std::process::id(), seq));
    let tmp = PathBuf::from(tmp_os);
    if fs::write(&tmp, &bytes).is_ok() && fs::rename(&tmp, dst).is_err() {
        let _ = fs::remove_file(&tmp);
    }
}

fn register_head(
    h: Option<&LawHead>,
    line_idx: usize,
    keep: &mut Vec<bool>,
    active: &mut Vec<bool>,
    seen_ids: &mut HashMap<(String, String), (usize, bool)>,
    ctx: &mut Ctx,
) {
    let (ok, is_active) = match h {
        Some(l) if !l.id.is_empty() => {
            let key = (l.id.clone(), l.kind.trim().to_string());
            if let Some(&(prev_idx, prev_ctx)) = seen_ids.get(&key) {
                if prev_ctx && !l.context {
                    keep[prev_idx] = false;
                    active[prev_idx] = false;
                    seen_ids.insert(key, (line_idx, false));
                    (true, true)
                } else {
                    (false, false)
                }
            } else {
                seen_ids.insert(key, (line_idx, l.context));
                (true, !l.context)
            }
        }
        _ => (false, false),
    };
    keep.push(ok);
    active.push(is_active);
    if ok {
        ctx.add(h.unwrap());
    }
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("probe") {
        probe();
        return;
    }
    let mut args = std::env::args().skip(1);
    let (mut jobs, mut annex, mut out, mut cache_dir, mut inputs) = (
        0usize,
        false,
        None::<String>,
        std::env::var("KLAW_RESOLVE_CACHE_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty()),
        Vec::<String>::new(),
    );
    while let Some(a) = args.next() {
        match a.as_str() {
            "--jobs" => jobs = args.next().and_then(|v| v.parse().ok()).unwrap_or_else(|| usage()),
            "--annex" => annex = true,
            "--out" => out = Some(args.next().unwrap_or_else(|| usage())),
            "--cache-dir" => cache_dir = args.next().filter(|s| !s.trim().is_empty()),
            "--" => inputs.extend(args.by_ref()),
            _ if a.starts_with("--") => usage(),
            _ => inputs.push(a),
        }
    }
    let out = out.unwrap_or_else(|| usage());
    if inputs.is_empty() {
        usage();
    }
    run_resolve(&inputs, Path::new(&out), jobs, annex, cache_dir.as_deref().map(Path::new));
}

/// 2-패스 인용 해석 실행기. `cache_dir` 지정 시 법령별 비국소 증인(`ResolveWitness`)을 검증해
/// 유효한 법령은 즉시 복원하고 무효화된 법령만 재해석한다 (`#388` Part 3: 0-FN, 바이트 0-Diff).
/// 반환값: `(캐시 적중 법령 수, 새로 해석한 법령 수)`.
pub fn run_resolve(
    inputs: &[String],
    out: &Path,
    jobs: usize,
    annex: bool,
    cache_dir: Option<&Path>,
) -> (usize, usize) {
    fs::create_dir_all(out).unwrap_or_else(|e| die(format!("{}: {}", out.display(), e)));
    let pool = rayon::ThreadPoolBuilder::new().num_threads(jobs).build().unwrap();

    let bucket_dir = cache_dir.and_then(|root| {
        let vname = format!("resolve_v_{RESOLVE_SRC_HASH}");
        let bdir = root.join(&vname);
        fs::create_dir_all(&bdir).ok()?;
        gc_resolve_cache_versions(root, &vname, 2);
        Some(bdir)
    });

    // 꼴 가리기: 첫 줄이 {"law": …, "err": …} 이면 klaw-xml parse 출력
    let mut wrapped = None;
    for_windows(&inputs[..1], |w| {
        if wrapped.is_none() {
            let v: serde_json::Value = serde_json::from_str(&w[0]).unwrap_or_else(|e| die(format!("첫 줄: {}", e)));
            wrapped = Some(v.get("err").is_some() && v.get("law").is_some() && v.get("articles").is_none());
        }
    });
    let wrapped = wrapped.unwrap_or(false);

    let t_start = std::time::Instant::now();
    // 1차: 문맥. keep[k] = k번째 줄을 쓰는가, active[k] = 풀 대상인가(문맥 전용이 아님)
    let mut ctx = Ctx::default();
    let mut keep: Vec<bool> = Vec::new();
    let mut active: Vec<bool> = Vec::new();
    // (id, kind) -> (선행 줄 인덱스, 문맥 전용 여부). 문맥 사본이 먼저 와도 뒤의 비문맥 본본으로 승격한다 (#634).
    let mut seen_ids: std::collections::HashMap<(String, String), (usize, bool)> = std::collections::HashMap::new();
    let mut base = 0usize;
    for_windows(inputs, |w| {
        let heads: Vec<Result<Option<LawHead>, String>> = pool.install(|| w.par_iter().map(|l| decode::<LawHead>(l, wrapped)).collect());
        for (k, h) in heads.into_iter().enumerate() {
            let h = h.unwrap_or_else(|e| die(format!("{}번째 줄: {}", base + k + 1, e)));
            register_head(h.as_ref(), base + k, &mut keep, &mut active, &mut seen_ids, &mut ctx);
        }
        base += w.len();
    });
    drop(seen_ids);
    ctx.finish();

    let t_ctx = t_start.elapsed().as_secs_f64();
    // 2차: 법령마다 풀기 (입력 줄 순서 그대로 병합해 junyong_idx 등 모든 줄 번호 0-Diff 유지)
    let open = |n: &str| {
        let p = out.join(n);
        BufWriter::with_capacity(1 << 20, File::create(&p).unwrap_or_else(|e| die(format!("{}: {}", p.display(), e))))
    };
    let (mut fr, mut fd, mut fj) = (open("refs.jsonl"), open("deleg.jsonl"), open("junyong.jsonl"));
    let mut fa = if annex { Some(open("annex.jsonl")) } else { None };
    let (mut nr, mut nd, mut nj, mut na) = (0usize, 0usize, 0usize, 0usize);
    let (mut n_hits, mut n_misses) = (0usize, 0usize);
    let mut base = 0usize;
    let ctx = &ctx;
    let bdir_ref = bucket_dir.as_deref();
    for_windows(inputs, |w| {
        let res: Vec<Option<(String, String, String, String, [usize; 4], bool)>> = pool.install(|| {
            w.par_iter()
                .enumerate()
                .map(|(k, line)| {
                    if !active[base + k] {
                        return None;
                    }
                    if let Some(bdir) = bdir_ref {
                        let ckey = cache_key_hex(wrapped, annex, line);
                        let cpath = bdir.join(&ckey[0..2]).join(format!("{ckey}.json"));
                        if let Ok(cbytes) = fs::read(&cpath) {
                            if let Ok(entry) = serde_json::from_slice::<CachedResolveLaw>(&cbytes) {
                                if entry.witness.is_valid(ctx) {
                                    return Some((entry.r, entry.d, entry.j, entry.a, entry.counts, true));
                                }
                            }
                        }
                        let l: Law = decode::<Law>(line, wrapped)
                            .unwrap_or_else(|e| die(format!("{}번째 줄: {}", base + k + 1, e)))
                            .unwrap();
                        let (o, witness) = resolve_one_tracked(&l, ctx);
                        let (mut r, mut d, mut j, mut a) = (String::new(), String::new(), String::new(), String::new());
                        for x in &o.refs {
                            write_ref(&mut r, &l.id, &l.name, x);
                        }
                        for x in &o.deleg {
                            write_deleg(&mut d, &l.id, &l.name, x);
                        }
                        for &x in &o.junyong {
                            write_ref(&mut j, &l.id, &l.name, &o.refs[x]);
                        }
                        let mut nan = 0;
                        if annex {
                            let an = annex_one(&l).unwrap_or_else(|e| die(format!("{}번째 줄 annex: {}", base + k + 1, e)));
                            nan = an.len();
                            for x in &an {
                                write_annex(&mut a, &l.id, &l.name, x);
                            }
                        }
                        let counts = [o.refs.len(), o.deleg.len(), o.junyong.len(), nan];
                        write_cache_entry(
                            &cpath,
                            &CachedResolveLaw {
                                witness,
                                r: r.clone(),
                                d: d.clone(),
                                j: j.clone(),
                                a: a.clone(),
                                counts,
                            },
                        );
                        return Some((r, d, j, a, counts, false));
                    }

                    let l: Law = decode::<Law>(line, wrapped)
                        .unwrap_or_else(|e| die(format!("{}번째 줄: {}", base + k + 1, e)))
                        .unwrap();
                    let o = resolve_one(&l, ctx);
                    let (mut r, mut d, mut j, mut a) = (String::new(), String::new(), String::new(), String::new());
                    for x in &o.refs {
                        write_ref(&mut r, &l.id, &l.name, x);
                    }
                    for x in &o.deleg {
                        write_deleg(&mut d, &l.id, &l.name, x);
                    }
                    for &x in &o.junyong {
                        write_ref(&mut j, &l.id, &l.name, &o.refs[x]);
                    }
                    let mut nan = 0;
                    if annex {
                        let an = annex_one(&l).unwrap_or_else(|e| die(format!("{}번째 줄 annex: {}", base + k + 1, e)));
                        nan = an.len();
                        for x in &an {
                            write_annex(&mut a, &l.id, &l.name, x);
                        }
                    }
                    Some((r, d, j, a, [o.refs.len(), o.deleg.len(), o.junyong.len(), nan], false))
                })
                .collect()
        });
        for (r, d, j, a, n, hit) in res.into_iter().flatten() {
            if hit {
                n_hits += 1;
            } else {
                n_misses += 1;
            }
            fr.write_all(r.as_bytes()).unwrap();
            fd.write_all(d.as_bytes()).unwrap();
            fj.write_all(j.as_bytes()).unwrap();
            if let Some(fa) = fa.as_mut() {
                fa.write_all(a.as_bytes()).unwrap();
            }
            nr += n[0];
            nd += n[1];
            nj += n[2];
            na += n[3];
        }
        base += w.len();
    });
    for f in [&mut fr, &mut fd, &mut fj] {
        f.flush().unwrap();
    }
    if let Some(fa) = fa.as_mut() {
        fa.flush().unwrap();
    }

    let nlaw = keep.iter().filter(|&&x| x).count();
    let nact = active.iter().filter(|&&x| x).count();
    eprintln!(
        "[klaw-resolve] 법령 {} (풀 대상 {}{}), 인용 {}, 위임 문구 {}, 준용 {}{} (문맥 {:.2} s, 풀기 {:.2} s)",
        nlaw,
        nact,
        if bucket_dir.is_some() {
            format!(", 캐시 적중 {}/{}", n_hits, nact)
        } else {
            String::new()
        },
        nr,
        nd,
        nj,
        if annex { format!(", 별표 인용 {}", na) } else { String::new() },
        t_ctx,
        t_start.elapsed().as_secs_f64() - t_ctx
    );
    (n_hits, n_misses)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incremental_resolve_cache_preserves_zero_diff_and_re_resolves_only_impacted_laws() {
        let root = std::env::temp_dir().join(format!("klaw_resolve_incr_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let cache_dir = root.join("cache");
        let laws_v1 = root.join("laws_v1.jsonl");
        let laws_v2 = root.join("laws_v2.jsonl");

        let l_a = r#"{"id":"000100","name":"기본법","org":"","annex_known":true,"articles":[{"code":1000,"text":"제1조 목적이다.","deleted":false,"paras":[]},{"code":3000,"text":"제3조 별표 1과 같다.","deleted":false,"paras":[]}]}"#;
        let l_b = r#"{"id":"000200","name":"기본법 시행령","org":"","annex_known":false,"articles":[{"code":1000,"text":"제1조 「기본법」 제1조부터 제3조까지 및 「신설예정법」 제2조를 준용한다.","deleted":false,"paras":[]}]}"#;
        let l_c = r#"{"id":"000300","name":"독립절차법","org":"","annex_known":false,"articles":[{"code":1000,"text":"제1조 대통령령으로 정한다.","deleted":false,"paras":[]}]}"#;

        fs::write(&laws_v1, format!("{l_a}\n{l_b}\n{l_c}\n")).unwrap();

        let out_clean1 = root.join("out_clean1");
        let out_cache1 = root.join("out_cache1");
        let out_cache1_hit = root.join("out_cache1_hit");
        let inputs1 = vec![laws_v1.to_string_lossy().into_owned()];

        run_resolve(&inputs1, &out_clean1, 2, true, None);
        let (h1, m1) = run_resolve(&inputs1, &out_cache1, 2, true, Some(&cache_dir));
        assert_eq!((h1, m1), (0, 3));

        // 무변경 재실행: 3개 법령 전원 캐시 적중
        let (h2, m2) = run_resolve(&inputs1, &out_cache1_hit, 2, true, Some(&cache_dir));
        assert_eq!((h2, m2), (3, 0));
        for f in ["refs.jsonl", "deleg.jsonl", "junyong.jsonl", "annex.jsonl"] {
            assert_eq!(
                fs::read(out_clean1.join(f)).unwrap(),
                fs::read(out_cache1_hit.join(f)).unwrap(),
                "mismatch on unchanged cached run: {f}"
            );
        }

        // 변이: 신설예정법 추가(external -> ok) + 기본법 제2조(2000) 신설(범위 확장 영향)
        // -> 기본법(원문 변경)과 기본법 시행령(증인 무효화)은 재해석, 독립절차법(증인 유효)은 캐시 적중!
        let l_a_v2 = r#"{"id":"000100","name":"기본법","org":"","annex_known":true,"articles":[{"code":1000,"text":"제1조 목적이다.","deleted":false,"paras":[]},{"code":2000,"text":"제2조 정의다.","deleted":false,"paras":[]},{"code":3000,"text":"제3조 별표 1과 같다.","deleted":false,"paras":[]}]}"#;
        let l_d_new = r#"{"id":"000400","name":"신설예정법","org":"","annex_known":false,"articles":[{"code":2000,"text":"제2조 의무다.","deleted":false,"paras":[]}]}"#;
        fs::write(&laws_v2, format!("{l_a_v2}\n{l_b}\n{l_c}\n{l_d_new}\n")).unwrap();

        let out_clean2 = root.join("out_clean2");
        let out_cache2 = root.join("out_cache2");
        let inputs2 = vec![laws_v2.to_string_lossy().into_owned()];

        run_resolve(&inputs2, &out_clean2, 2, true, None);
        let (hm, mm) = run_resolve(&inputs2, &out_cache2, 2, true, Some(&cache_dir));
        assert_eq!(hm, 1, "독립절차법 1개는 캐시 적중해야 함");
        assert_eq!(mm, 3, "기본법·기본법 시행령·신설예정법 3개는 재해석되어야 함");

        for f in ["refs.jsonl", "deleg.jsonl", "junyong.jsonl", "annex.jsonl"] {
            assert_eq!(
                fs::read(out_clean2.join(f)).unwrap(),
                fs::read(out_cache2.join(f)).unwrap(),
                "0-Diff violated after non-local mutation on {f}"
            );
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn context_first_does_not_drop_subsequent_non_context_law() {
        let ctx_line = r#"{"id":"001000","kind":"법률","name":"시험법","org":"","context":true,"articles":[{"code":1000,"deleted":false},{"code":99000,"deleted":false}]}"#;
        let full_line = r#"{"id":"001000","kind":"법률","name":"시험법","org":"","context":false,"articles":[{"code":1000,"deleted":false,"text":"제1조(목적) 제2조를 준용한다.","paras":[]},{"code":2000,"deleted":false,"text":"제2조(본문) 본문","paras":[]}]}"#;
        let h_ctx: LawHead = serde_json::from_str(ctx_line).unwrap();
        let h_full: LawHead = serde_json::from_str(full_line).unwrap();

        let mut keep = Vec::new();
        let mut active = Vec::new();
        let mut seen = HashMap::new();
        let mut ctx = Ctx::default();
        register_head(Some(&h_ctx), 0, &mut keep, &mut active, &mut seen, &mut ctx);
        register_head(Some(&h_full), 1, &mut keep, &mut active, &mut seen, &mut ctx);
        ctx.finish();

        assert_eq!(keep, vec![false, true]);
        assert_eq!(active, vec![false, true]);
        assert_eq!(ctx.live_labels.get("001000"), Some(&vec![1000, 2000]));

        let full_law: Law = serde_json::from_str(full_line).unwrap();
        let out = resolve_one(&full_law, &ctx);
        assert_eq!(out.refs.len(), 1);
        assert_eq!(out.junyong.len(), 1);
    }
}


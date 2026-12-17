//! klaw-check CLI. 입력·출력은 모두 JSONL(한 줄에 dict 하나, 파이썬 json.dumps(ensure_ascii=False) 형식).
//!
//! klaw-check check --laws F [--laws-wrapped] --refs F --deleg F (--junyong-idx F | --junyong F) [--annex F]
//!     [--date YYYYMMDD] [--detc DIR,DIR --snapshot YYYYMMDD] [--cache-dir DIR] --faults-out F [--refs-out F]
//!     [--ok-out F] [--stats-out F] [--jobs N]

use klaw_check::py::{dumps, Code};
use klaw_check::serde_json::{self, Map, Value};
use klaw_check::{
    compact_law, detc_bytes_tracked, detc_file, glob_xml, jun_nodes, parse_basis_date, CachedLaw,
    Checker, DetcWitness, Law, LawIn, Node, Wrapped,
};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

type Obj = Map<String, Value>;
const CHECK_SRC_HASH: &str = env!("KLAW_CHECK_SRC_HASH");
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn die(msg: String) -> ! {
    eprintln!("klaw-check: {msg}");
    std::process::exit(2)
}

pub struct Args {
    pub laws: String,
    pub laws_wrapped: Option<bool>,
    pub refs: String,
    pub deleg: String,
    pub junyong_idx: Option<String>,
    pub junyong: Option<String>,
    pub annex: Option<String>,
    pub date: String,
    pub detc: Vec<String>,
    pub snapshot: String,
    pub faults_out: String,
    pub refs_out: Option<String>,
    pub ok_out: Option<String>,
    pub stats_out: Option<String>,
    pub cache_dir: Option<String>,
    pub jobs: usize,
}

fn parse_args() -> Args {
    let mut it = std::env::args().skip(1);
    if it.next().as_deref() != Some("check") {
        die("사용법: klaw-check check --laws F --refs F --deleg F (--junyong-idx F | --junyong F) [--annex F] [--date D] [--detc DIRS --snapshot D] [--cache-dir DIR] --faults-out F [--refs-out F] [--ok-out F] [--stats-out F] [--jobs N]".into());
    }
    let mut a = Args {
        laws: String::new(),
        laws_wrapped: None,
        refs: String::new(),
        deleg: String::new(),
        junyong_idx: None,
        junyong: None,
        annex: None,
        date: String::new(),
        detc: vec![],
        snapshot: String::new(),
        faults_out: String::new(),
        refs_out: None,
        ok_out: None,
        stats_out: None,
        cache_dir: std::env::var("KLAW_CHECK_CACHE_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty()),
        jobs: 0,
    };
    while let Some(k) = it.next() {
        let mut v = || it.next().unwrap_or_else(|| die(format!("{k} 에 값이 없다")));
        match k.as_str() {
            "--laws" => a.laws = v(),
            "--laws-wrapped" => a.laws_wrapped = Some(true),
            "--laws-plain" => a.laws_wrapped = Some(false),
            "--refs" => a.refs = v(),
            "--deleg" => a.deleg = v(),
            "--junyong-idx" => a.junyong_idx = Some(v()),
            "--junyong" => a.junyong = Some(v()),
            "--annex" => a.annex = Some(v()),
            "--date" => a.date = v(),
            "--detc" => a.detc = v().split(',').filter(|x| !x.is_empty()).map(String::from).collect(),
            "--snapshot" => a.snapshot = v(),
            "--faults-out" => a.faults_out = v(),
            "--refs-out" => a.refs_out = Some(v()),
            "--ok-out" => a.ok_out = Some(v()),
            "--stats-out" => a.stats_out = Some(v()),
            "--cache-dir" => a.cache_dir = Some(v()).filter(|s| !s.trim().is_empty()),
            "--jobs" => a.jobs = v().parse().unwrap_or_else(|_| die("--jobs 는 정수".into())),
            _ => die(format!("모르는 인자: {k}")),
        }
    }
    if a.laws.is_empty() || a.refs.is_empty() || a.deleg.is_empty() || a.faults_out.is_empty() {
        die("--laws, --refs, --deleg, --faults-out 는 꼭 있어야 한다".into());
    }
    if a.junyong_idx.is_none() == a.junyong.is_none() {
        die("--junyong-idx 와 --junyong 가운데 하나만".into());
    }
    if !a.detc.is_empty() && a.snapshot.is_empty() {
        die("--detc 에는 --snapshot YYYYMMDD 가 필요하다".into());
    }
    a
}

fn open(p: &str) -> BufReader<File> {
    BufReader::with_capacity(1 << 20, File::open(p).unwrap_or_else(|e| die(format!("{p}: {e}"))))
}
fn create(p: &str) -> BufWriter<File> {
    BufWriter::with_capacity(1 << 20, File::create(p).unwrap_or_else(|e| die(format!("{p}: {e}"))))
}

/// 빈 줄을 뺀 줄을 n개씩 묶어 읽는다
fn windows(p: &str, n: usize, mut f: impl FnMut(Vec<String>)) {
    let mut buf = Vec::with_capacity(n);
    for line in open(p).lines() {
        let line = line.unwrap_or_else(|e| die(format!("{p}: {e}")));
        if line.trim().is_empty() {
            continue;
        }
        buf.push(line);
        if buf.len() == n {
            f(std::mem::take(&mut buf));
        }
    }
    if !buf.is_empty() {
        f(buf);
    }
}

fn parse_obj(line: &str, what: &str) -> Obj {
    match serde_json::from_str::<Value>(line) {
        Ok(Value::Object(o)) => o,
        Ok(_) => die(format!("{what}: dict 가 아닌 줄")),
        Err(e) => die(format!("{what}: {e}")),
    }
}

fn line_of(o: &Obj) -> String {
    let mut s = String::new();
    dumps(&mut s, &Value::Object(o.clone()));
    s.push('\n');
    s
}

fn write_obj(w: &mut impl Write, o: &Obj) {
    w.write_all(line_of(o).as_bytes()).unwrap_or_else(|e| die(format!("쓰기: {e}")));
}

#[derive(Default)]
struct Interner(HashMap<String, u32>);
impl Interner {
    fn id(&mut self, s: String) -> u32 {
        let n = self.0.len() as u32;
        *self.0.entry(s).or_insert(n)
    }
    fn get(&self, s: &str) -> Option<u32> {
        self.0.get(s).copied()
    }
}

#[derive(Serialize, Deserialize)]
struct CachedDetcEntry {
    witness: DetcWitness,
    read: bool,
    faults: Vec<Obj>,
}

fn hex_sha256(parts: &[&[u8]]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
        h.update([0xff]);
    }
    let d = h.finalize();
    let mut s = String::with_capacity(64);
    for b in d {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn gc_check_cache_versions(cache_root: &Path, current_name: &str, keep: usize) {
    let Ok(rd) = fs::read_dir(cache_root) else { return };
    let mut entries: Vec<(std::time::SystemTime, String, PathBuf)> = Vec::new();
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().into_owned();
        if !name.starts_with("check_v_") {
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

fn write_cache_bytes(dst: &Path, bytes: &[u8]) {
    if dst.exists() {
        return;
    }
    let Some(parent) = dst.parent() else { return };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let seq = TMP_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
    let mut tmp_os = dst.as_os_str().to_os_string();
    tmp_os.push(format!(".{}.{}.tmp", std::process::id(), seq));
    let tmp = PathBuf::from(tmp_os);
    if fs::write(&tmp, bytes).is_ok() && fs::rename(&tmp, dst).is_err() {
        let _ = fs::remove_file(&tmp);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CheckCacheStats {
    pub compact_hits: usize,
    pub compact_misses: usize,
    pub detc_hits: usize,
    pub detc_misses: usize,
}

fn main() {
    let a = parse_args();
    if a.jobs > 0 {
        rayon::ThreadPoolBuilder::new().num_threads(a.jobs).build_global().ok();
    }
    run_check(&a);
}

/// 3단계 구조·헌재결정례 검사 실행기.
/// `a.cache_dir` 지정 시 법령별 `compact_law`(문언 신호·시행일·유효기간·부칙 파싱 포함)와
/// 헌재결정례(`DetcWitness` 비국소 증인 포함)를 내용주소 캐시에서 복원하고,
/// 11개 결함 출력 섹션 순서와 `deleg_fault` 시행령 역 1-hop(`received`), `junyong_idx` 순환 검사를
/// 클린 실행과 **바이트 단위 0-Diff**로 유지한다 (`#388` Part 3 비국소 계약 3).
pub fn run_check(a: &Args) -> CheckCacheStats {
    let date = parse_basis_date(&a.date).unwrap_or_else(|e| die(e));
    let want_amend = !a.detc.is_empty();
    let mut cstats = CheckCacheStats::default();

    let bucket_dir = a.cache_dir.as_deref().and_then(|root_s| {
        let root = Path::new(root_s);
        let vname = format!("check_v_{CHECK_SRC_HASH}");
        let bdir = root.join(&vname);
        fs::create_dir_all(bdir.join("compact")).ok()?;
        fs::create_dir_all(bdir.join("detc")).ok()?;
        gc_check_cache_versions(root, &vname, 2);
        Some(bdir)
    });

    // 1. 법령: 검사에 쓰는 뼈대만 남긴다 (본문은 버린다)
    let wrapped = a.laws_wrapped.unwrap_or_else(|| {
        let mut first = String::new();
        for l in open(&a.laws).lines() {
            let l = l.unwrap_or_default();
            if !l.trim().is_empty() {
                first = l;
                break;
            }
        }
        matches!(serde_json::from_str::<Value>(&first), Ok(Value::Object(o)) if o.contains_key("err") && o.contains_key("law"))
    });
    let mut laws = Vec::new();
    let compact_cache = bucket_dir.as_ref().map(|b| b.join("compact"));
    windows(&a.laws, 256, |buf| {
        let got: Vec<Result<(Option<Law>, bool, Option<(PathBuf, Vec<u8>)>), String>> = buf
            .par_iter()
            .map(|line| {
                if let Some(cdir) = compact_cache.as_deref() {
                    let flags = [wrapped as u8, want_amend as u8];
                    let key = hex_sha256(&[date.as_bytes(), &flags, line.as_bytes()]);
                    let cpath = cdir.join(&key[0..2]).join(format!("{key}.json"));
                    if let Ok(cbytes) = fs::read(&cpath) {
                        if let Ok(opt_cached) = serde_json::from_slice::<Option<CachedLaw>>(&cbytes) {
                            return Ok((opt_cached.map(Law::from_cached), true, None));
                        }
                    }
                    let law_in: Option<LawIn> = if wrapped {
                        serde_json::from_str::<Wrapped>(line).map_err(|e| e.to_string())?.law
                    } else {
                        Some(serde_json::from_str::<LawIn>(line).map_err(|e| e.to_string())?)
                    };
                    let built = law_in.map(|l| compact_law(l, &date, want_amend)).transpose()?;
                    let to_store = serde_json::to_vec(&built.as_ref().map(Law::to_cached))
                        .ok()
                        .map(|bytes| (cpath, bytes));
                    return Ok((built, false, to_store));
                }
                let law: Option<LawIn> = if wrapped {
                    let w: Wrapped = serde_json::from_str(line).map_err(|e| e.to_string())?;
                    if let Some(err_msg) = w.err_message() {
                        return Err(format!("wrapped law error: {err_msg}"));
                    }
                    w.law
                } else {
                    Some(serde_json::from_str::<LawIn>(line).map_err(|e| e.to_string())?)
                };
                Ok((law.map(|l| compact_law(l, &date, want_amend)).transpose()?, false, None))
            })
            .collect();
        for g in got {
            match g {
                Ok((opt_l, hit, store_job)) => {
                    if let Some((dst, bytes)) = store_job {
                        write_cache_bytes(&dst, &bytes);
                    }
                    if hit {
                        cstats.compact_hits += 1;
                    } else {
                        cstats.compact_misses += 1;
                    }
                    if let Some(l) = opt_l {
                        laws.push(l);
                    }
                }
                Err(e) => die(format!("laws: {e}")),
            }
        }
    });
    let ck = Checker::new(laws, date);
    let nlaws = ck.laws.len();
    let mut fo = create(&a.faults_out);
    let mut nfaults = 0usize;

    // 2. 없는 별표·별지
    if let Some(p) = &a.annex {
        windows(p, 4096, |buf| {
            let got: Vec<_> = buf.par_iter().map(|l| ck.annex_fault(&parse_obj(l, "annex"))).collect();
            for g in got {
                if let Some(f) = g.unwrap_or_else(|e| die(format!("annex: {e}"))) {
                    write_obj(&mut fo, &f);
                    nfaults += 1;
                }
            }
        });
    }
    // 3. 중복 조문번호
    for f in ck.duplicate_faults().unwrap_or_else(|e| die(e)) {
        write_obj(&mut fo, &f);
        nfaults += 1;
    }
    // 3b. 문언 신호 (signal_faults, #142)
    for l in &ck.laws {
        for f in &l.signals {
            write_obj(&mut fo, f);
            nfaults += 1;
        }
    }
    // 3c. 시행일·유효기간 (period_faults, #221)
    for l in &ck.laws {
        for f in &l.periods {
            write_obj(&mut fo, f);
            nfaults += 1;
        }
    }
    // 3d. 조항별 효력 기한 (expiry_faults, #214)
    for l in &ck.laws {
        for f in &l.expiries {
            write_obj(&mut fo, f);
            nfaults += 1;
        }
    }
    // 4. 인용
    let jidx: Option<Vec<usize>> = a.junyong_idx.as_ref().map(|p| {
        let mut v = vec![];
        windows(p, 1 << 16, |buf| {
            for l in buf {
                v.push(l.trim().parse::<usize>().unwrap_or_else(|_| die(format!("junyong-idx: {l}"))));
            }
        });
        v
    });
    let need: HashSet<usize> = jidx.iter().flatten().copied().collect();
    let mut jun_at: HashMap<usize, (Node, Node)> = HashMap::new();
    let mut ids = Interner::default();
    let mut received: HashSet<(u32, u32, Code)> = HashSet::new();
    let mut ro = a.refs_out.as_ref().map(|p| create(p));
    let mut oo = a.ok_out.as_ref().map(|p| create(p));
    let (mut nrefs, mut nok, mut next) = (0usize, 0usize, 0usize);
    windows(&a.refs, 8192, |buf| {
        let base = nrefs;
        let got: Vec<_> = buf
            .par_iter()
            .enumerate()
            .map(|(i, line)| {
                let mut r = parse_obj(line, "refs");
                let ext = matches!(r.get("dst"), Some(Value::Null));
                let out = ck.check_ref(&mut r, need.contains(&(base + i)))?;
                let fl = out.fault.as_ref().map(line_of);
                Ok::<_, String>((line_of(&r), fl, out, ext))
            })
            .collect();
        for (i, g) in got.into_iter().enumerate() {
            let (rl, fl, out, ext) = g.unwrap_or_else(|e| die(format!("refs[{}]: {e}", base + i)));
            if let Some(w) = ro.as_mut() {
                w.write_all(rl.as_bytes()).unwrap();
            }
            if out.ok {
                nok += 1;
                if let Some(w) = oo.as_mut() {
                    w.write_all(rl.as_bytes()).unwrap();
                }
            }
            next += ext as usize;
            if let Some(fl) = fl {
                fo.write_all(fl.as_bytes()).unwrap();
                nfaults += 1;
            }
            if let Some((src, dst, art)) = out.recv {
                let k = (ids.id(src), ids.id(dst), art);
                received.insert(k);
            }
            if let Some(j) = out.jun {
                jun_at.insert(base + i, j);
            }
        }
        nrefs += buf.len();
    });
    drop(ro);
    drop(oo);
    // 5. 위임 미이행 후보 (시행령 -> 상위법 역 1-hop received 반영)
    windows(&a.deleg, 4096, |buf| {
        let is_recv = |s: &str, d: &str, art: &Code| match (ids.get(s), ids.get(d)) {
            (Some(x), Some(y)) => received.contains(&(x, y, art.clone())),
            _ => false,
        };
        for l in buf {
            if let Some(f) = ck.deleg_fault(&parse_obj(&l, "deleg"), is_recv).unwrap_or_else(|e| die(format!("deleg: {e}"))) {
                write_obj(&mut fo, &f);
                nfaults += 1;
            }
        }
    });
    // 6. 부칙
    for f in ck.addendum_faults() {
        write_obj(&mut fo, &f);
        nfaults += 1;
    }
    // 7. 준용 순환
    let mut edges: Vec<(Node, Node)> = vec![];
    if let Some(ix) = &jidx {
        for i in ix {
            edges.push(jun_at.get(i).cloned().unwrap_or_else(|| die(format!("junyong-idx {i} 가 refs 밖"))));
        }
    } else if let Some(p) = &a.junyong {
        windows(p, 4096, |buf| {
            for l in buf {
                edges.push(jun_nodes(&parse_obj(&l, "junyong")).unwrap_or_else(|e| die(format!("junyong: {e}"))));
            }
        });
    }
    drop(jun_at);
    let njun = edges.len();
    for f in ck.junyong_faults(&edges) {
        write_obj(&mut fo, &f);
        nfaults += 1;
    }
    let ncheck = nfaults;
    // 8. 헌재결정례 (stage_check 처럼 결함 목록 뒤에 붙인다)
    let mut seen = 0usize;
    let mut ndetc = 0usize;
    let detc_cache = bucket_dir.as_ref().map(|b| b.join("detc"));
    for d in &a.detc {
        let files = glob_xml(d);
        for chunk in files.chunks(256) {
            let got: Vec<Result<(bool, Vec<Obj>, bool, Option<(PathBuf, Vec<u8>)>), String>> = chunk
                .par_iter()
                .map(|f| {
                    if let Some(cdir) = detc_cache.as_deref() {
                        let Ok(raw) = fs::read(f) else {
                            return Ok((false, vec![], false, None));
                        };
                        let base_nm = Path::new(f)
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or(f.as_str());
                        let key = hex_sha256(&[a.snapshot.as_bytes(), base_nm.as_bytes(), &raw]);
                        let cpath = cdir.join(&key[0..2]).join(format!("{key}.json"));
                        if let Ok(cbytes) = fs::read(&cpath) {
                            if let Ok(entry) = serde_json::from_slice::<CachedDetcEntry>(&cbytes) {
                                if entry.witness.is_valid(&ck) {
                                    return Ok((entry.read, entry.faults, true, None));
                                }
                            }
                        }
                        let (read, fs_out, wit_opt) = detc_bytes_tracked(&ck, f, &raw, &a.snapshot)?;
                        let store_job = wit_opt.and_then(|witness| {
                            serde_json::to_vec(&CachedDetcEntry {
                                witness,
                                read,
                                faults: fs_out.clone(),
                            })
                            .ok()
                            .map(|bytes| (cpath, bytes))
                        });
                        return Ok((read, fs_out, false, store_job));
                    }
                    let (read, fs_out) = detc_file(&ck, f, &a.snapshot)?;
                    Ok((read, fs_out, false, None))
                })
                .collect();
            for (g, f) in got.into_iter().zip(chunk) {
                let (read, fs_out, hit, store_job) = g.unwrap_or_else(|e| die(format!("{f}: {e}")));
                if let Some((dst, bytes)) = store_job {
                    write_cache_bytes(&dst, &bytes);
                }
                if hit {
                    cstats.detc_hits += 1;
                } else {
                    cstats.detc_misses += 1;
                }
                seen += read as usize;
                for x in fs_out {
                    write_obj(&mut fo, &x);
                    ndetc += 1;
                }
            }
        }
    }
    fo.flush().unwrap();
    if let Some(p) = &a.stats_out {
        let st = format!(
            "{{\"laws\": {nlaws}, \"refs\": {nrefs}, \"refs_external\": {next}, \"refs_ok\": {nok}, \"junyong\": {njun}, \"check_faults\": {ncheck}, \"detc_seen\": {seen}, \"detc_faults\": {ndetc}}}\n"
        );
        fs::write(p, st).unwrap_or_else(|e| die(format!("{p}: {e}")));
    }
    cstats
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incremental_check_cache_preserves_11_section_order_deleg_1hop_and_detc_witness_zero_diff() {
        let root = std::env::temp_dir().join(format!("klaw_check_incr_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let cache_dir = root.join("cache");
        let detc_dir = root.join("detc");
        fs::create_dir_all(&detc_dir).unwrap();

        let detc_xml1 = r#"<결정례><사건번호>2024헌가1</사건번호><종국일자>20250115</종국일자><주문>기본법 제1조는 헌법에 위반된다.</주문></결정례>"#;
        let detc_xml2 = r#"<결정례><사건번호>2024헌가2</사건번호><종국일자>20250201</종국일자><주문>독립법 제1조는 헌법에 위반된다.</주문></결정례>"#;
        fs::write(detc_dir.join("d1.xml"), detc_xml1).unwrap();
        fs::write(detc_dir.join("d2.xml"), detc_xml2).unwrap();

        let laws_p = root.join("laws.jsonl");
        let refs_p = root.join("refs.jsonl");
        let deleg_p = root.join("deleg.jsonl");
        let jidx_p = root.join("jidx.txt");

        let law_base = r#"{"id":"000100","name":"기본법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 본문이다.","paras":[]},{"code":2000,"deleted":false,"text":"제2조 대통령령으로 정한다.","paras":[]}],"annexes":[],"addendum":"이 법은 공포한 날부터 시행한다. 제99조의 개정규정은 2025년 1월 1일부터 시행한다.","addendum_date":"20240101"}"#;
        let law_decree_unrecv = r#"{"id":"000200","name":"기본법 시행령","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 목적이다.","paras":[]}],"annexes":[],"addendum":"","addendum_date":""}"#;
        let law_indep = r#"{"id":"000300","name":"독립법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 독립 조문이다.","paras":[]}],"annexes":[],"addendum":"","addendum_date":""}"#;

        fs::write(&laws_p, format!("{law_base}\n{law_decree_unrecv}\n{law_indep}\n")).unwrap();
        // refs: 0번은 없는 조 인용(fault), 시행령이 기본법 제2조를 아직 인용하지 않음 -> delegationUnreceived 발생
        fs::write(
            &refs_p,
            "{\"src\":\"000200\",\"src_name\":\"기본법 시행령\",\"src_art\":1000,\"src_para\":0,\"src_item\":0,\"dst_name\":\"기본법\",\"dst_art\":9000,\"dst_para\":0,\"dst_item\":0,\"dst_mok\":0,\"quote\":\"기본법 제9조\",\"dst\":\"000100\"}\n",
        )
        .unwrap();
        fs::write(
            &deleg_p,
            "{\"law\":\"000100\",\"law_name\":\"기본법\",\"art\":2000,\"para\":0,\"to\":\"대통령령\",\"quote\":\"대통령령으로 정한다\"}\n",
        )
        .unwrap();
        fs::write(&jidx_p, "").unwrap();

        let mk_args = |tag: &str, cdir: Option<&Path>| -> (PathBuf, Args) {
            let d = root.join(tag);
            fs::create_dir_all(&d).unwrap();
            let a = Args {
                laws: laws_p.to_string_lossy().into_owned(),
                laws_wrapped: Some(false),
                refs: refs_p.to_string_lossy().into_owned(),
                deleg: deleg_p.to_string_lossy().into_owned(),
                junyong_idx: Some(jidx_p.to_string_lossy().into_owned()),
                junyong: None,
                annex: None,
                date: "20261214".into(),
                detc: vec![detc_dir.to_string_lossy().into_owned()],
                snapshot: "20261214".into(),
                faults_out: d.join("faults.jsonl").to_string_lossy().into_owned(),
                refs_out: Some(d.join("refs.jsonl").to_string_lossy().into_owned()),
                ok_out: Some(d.join("ok.jsonl").to_string_lossy().into_owned()),
                stats_out: Some(d.join("stats.json").to_string_lossy().into_owned()),
                cache_dir: cdir.map(|p| p.to_string_lossy().into_owned()),
                jobs: 2,
            };
            (d, a)
        };

        let (d_c1, a_c1) = mk_args("clean1", None);
        run_check(&a_c1);
        let (_, a_w1) = mk_args("warm1", Some(&cache_dir));
        let st_w1 = run_check(&a_w1);
        assert_eq!((st_w1.compact_hits, st_w1.compact_misses), (0, 3));
        assert_eq!((st_w1.detc_hits, st_w1.detc_misses), (0, 2));

        let (d_h1, a_h1) = mk_args("hit1", Some(&cache_dir));
        let st_h1 = run_check(&a_h1);
        assert_eq!((st_h1.compact_hits, st_h1.compact_misses), (3, 0));
        assert_eq!((st_h1.detc_hits, st_h1.detc_misses), (2, 0));
        for f in ["faults.jsonl", "refs.jsonl", "ok.jsonl", "stats.json"] {
            assert_eq!(fs::read(d_c1.join(f)).unwrap(), fs::read(d_h1.join(f)).unwrap(), "mismatch on {f}");
        }

        // 변이: 기본법 제1조에 개정 표지 추가(<개정 2026. 1. 1.>) + 시행령이 기본법 제2조를 인용하도록 refs 갱신
        // -> 기본법만 compact 재계산(시행령·독립법 2건 compact 히트), d1.xml 은 증인 무효화로 재계산·d2.xml 은 증인 유효로 히트,
        // -> delegationUnreceived 해소 및 unconstitutionalAmendedAfter 전환까지 클린 실행과 바이트 0-Diff!
        let law_base_v2 = r#"{"id":"000100","name":"기본법","effective":"20260101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 개정 본문이다. <개정 2026. 1. 1.>","paras":[]},{"code":2000,"deleted":false,"text":"제2조 대통령령으로 정한다.","paras":[]}],"annexes":[],"addendum":"이 법은 공포한 날부터 시행한다. 제99조의 개정규정은 2025년 1월 1일부터 시행한다.","addendum_date":"20240101"}"#;
        fs::write(&laws_p, format!("{law_base_v2}\n{law_decree_unrecv}\n{law_indep}\n")).unwrap();
        fs::write(
            &refs_p,
            "{\"src\":\"000200\",\"src_name\":\"기본법 시행령\",\"src_art\":1000,\"src_para\":0,\"src_item\":0,\"dst_name\":\"기본법\",\"dst_art\":2000,\"dst_para\":0,\"dst_item\":0,\"dst_mok\":0,\"quote\":\"법 제2조\",\"dst\":\"000100\"}\n",
        )
        .unwrap();

        let (d_c2, a_c2) = mk_args("clean2", None);
        run_check(&a_c2);
        let (d_i2, a_i2) = mk_args("inc2", Some(&cache_dir));
        let st_i2 = run_check(&a_i2);
        assert_eq!((st_i2.compact_hits, st_i2.compact_misses), (2, 1));
        assert_eq!((st_i2.detc_hits, st_i2.detc_misses), (1, 1));
        for f in ["faults.jsonl", "refs.jsonl", "ok.jsonl", "stats.json"] {
            assert_eq!(fs::read(d_c2.join(f)).unwrap(), fs::read(d_i2.join(f)).unwrap(), "0-Diff violated on {f}");
        }

        let _ = fs::remove_dir_all(&root);
    }
}

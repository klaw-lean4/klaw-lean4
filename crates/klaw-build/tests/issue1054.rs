use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

static SEQ: AtomicU64 = AtomicU64::new(0);

fn mk_temp_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!(
        "klaw_issue1054_{tag}_{}_{n}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

const MOCK_SUBBIN_RS: &str = r###"
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[4*i], chunk[4*i+1], chunk[4*i+2], chunk[4*i+3]]);
        }
        for i in 16..64 {
            let s0 = w[i-15].rotate_right(7) ^ w[i-15].rotate_right(18) ^ (w[i-15] >> 3);
            let s1 = w[i-2].rotate_right(17) ^ w[i-2].rotate_right(19) ^ (w[i-2] >> 10);
            w[i] = w[i-16].wrapping_add(s0).wrapping_add(w[i-7]).wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g; g = f; f = e; e = d.wrapping_add(temp1);
            d = c; c = b; b = a; a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a); h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c); h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e); h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g); h[7] = h[7].wrapping_add(hh);
    }
    format!("{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}",
        h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7])
}

fn arg_val(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn read_sidecar(exe: &Path) -> (String, String, String, String, String) {
    let sp = PathBuf::from(format!("{}.sig", exe.display()));
    let txt = fs::read_to_string(&sp).unwrap_or_default();
    let mut lines = txt.lines();
    let bin = lines.next().unwrap_or("unknown").to_string();
    let code = lines.next().unwrap_or("0000").to_string();
    let subs = lines.next().unwrap_or("{}").to_string();
    let tag = lines.next().unwrap_or("v1").to_string();
    let log = lines.next().unwrap_or("").to_string();
    (bin, code, subs, tag, log)
}

fn log_exec(log_dir: &str, entry: &str) {
    if log_dir.is_empty() { return; }
    let d = Path::new(log_dir);
    fs::create_dir_all(d).unwrap();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|x| x.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    for seq in 0..4096u32 {
        let p = d.join(format!("{nanos:020}_{pid}_{seq}.entry"));
        if let Ok(mut f) = OpenOptions::new().write(true).create_new(true).open(&p) {
            f.write_all(entry.as_bytes()).unwrap();
            return;
        }
    }
    panic!("failed to allocate mock log entry");
}

fn main() {
    let exe = env::current_exe().unwrap();
    let stem = exe.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown").to_string();
    let args: Vec<String> = env::args().skip(1).collect();
    let (bin_cfg, code_hash, subs_json, tag, log_dir) = read_sidecar(&exe);
    let bin_name = if bin_cfg == "unknown" { stem.as_str() } else { bin_cfg.as_str() };

    if args.first().map(String::as_str) == Some("--cache-sig") {
        println!(
            "{{\"bin\":\"{bin_name}\",\"schema\":1,\"code_sem_hash\":\"{code_hash}\",\"sub_hashes\":{subs_json},\"data_hashes\":{{}}}}"
        );
        return;
    }

    let sub = args.first().map(String::as_str).unwrap_or("");
    match bin_name {
        "klaw-xml" => {
            let is_ctx = args.iter().any(|a| a == "--ctx");
            let doc_kind = arg_val(&args, "--doc").unwrap_or_default();
            let lst = PathBuf::from(arg_val(&args, "--list").unwrap());
            let txt = fs::read_to_string(&lst).unwrap();
            let files: Vec<&str> = txt.lines().filter(|l| !l.is_empty()).collect();
            let basenames: Vec<String> = files
                .iter()
                .map(|p| Path::new(p).file_name().and_then(|s| s.to_str()).unwrap_or(p).to_string())
                .collect();
            log_exec(
                &log_dir,
                &format!(
                    "xml|ctx={is_ctx}|doc={doc_kind}|n={}|files={}",
                    files.len(),
                    basenames.join(",")
                ),
            );
            for fpath in files {
                let raw_bytes = fs::read(fpath).unwrap();
                let sha_s = sha256_hex(&raw_bytes);
                let bname = Path::new(fpath).file_name().and_then(|s| s.to_str()).unwrap_or("x.xml");
                let id_stem = Path::new(bname).file_stem().and_then(|s| s.to_str()).unwrap_or("0001");
                let f_json = format!("{fpath:?}");
                let b_json = format!("{bname:?}");
                let id_json = format!("{id_stem:?}");
                let kind_str = if !doc_kind.is_empty() {
                    doc_kind.as_str()
                } else if fpath.contains("ordin") {
                    "자치법규"
                } else {
                    "법률"
                };
                let ctx_field = if is_ctx { ",\"context\":true" } else { "" };
                let doc_field = if !doc_kind.is_empty() {
                    format!(",\"doc\":{doc_kind:?}")
                } else {
                    String::new()
                };
                let raw_txt = String::from_utf8_lossy(&raw_bytes);
                let marker = if raw_txt.contains("MUTATED_V2") { "제1조 개정판." } else { "제1조 현행." };
                let sig_note = format!("{marker} ({tag})");
                let sig_json = format!("{sig_note:?}");
                println!(
                    "{{\"file\":{f_json},\"err\":null,\"law\":{{\"file\":{b_json},\"sha256\":\"{sha_s}\",\"id\":{id_json},\"name\":{id_json},\"kind\":{kind_str:?}{ctx_field}{doc_field},\"effective\":\"20260101\",\"prom_date\":\"20251201\",\"org\":\"법제처\",\"articles\":[{{\"no\":1000,\"code\":1000,\"title\":\"목적\",\"effective\":\"20260101\",\"text\":{sig_json},\"paras\":[]}}],\"amendment\":\"\",\"roundtrip_checked\":1,\"roundtrip_ok\":1,\"structure\":\"law\",\"eff_clause\":null,\"addendum\":\"\",\"addendum_date\":\"\",\"base_date\":\"20251201\",\"annex_known\":true,\"annexes\":[],\"expiry\":{{\"targets\":[],\"skipped\":[]}}}}}}"
                );
            }
        }
        "klaw-resolve" => {
            let out_d = PathBuf::from(arg_val(&args, "--out").unwrap());
            fs::create_dir_all(&out_d).unwrap();
            for f in ["refs.jsonl", "deleg.jsonl", "junyong.jsonl", "annex.jsonl"] {
                fs::write(out_d.join(f), b"").unwrap();
            }
        }
        "klaw-check" => {
            let faults = PathBuf::from(arg_val(&args, "--faults-out").unwrap());
            let refs_out = PathBuf::from(arg_val(&args, "--refs-out").unwrap());
            let stats_out = PathBuf::from(arg_val(&args, "--stats-out").unwrap());
            fs::write(&faults, b"").unwrap();
            fs::write(&refs_out, b"").unwrap();
            fs::write(
                &stats_out,
                br#"{"refs":0,"refs_ok":0,"refs_external":0,"refs_fault":0,"refs_unverifiable":0,"refs_ambig":0,"junyong":0,"check_faults":0,"deleg":0}"#,
            ).unwrap();
        }
        "klaw-tables" => {
            if sub == "kdeleg-ordin" {
                let out_f = PathBuf::from(arg_val(&args, "--out").unwrap());
                if let Some(p) = out_f.parent() { fs::create_dir_all(p).unwrap(); }
                fs::write(&out_f, b"").unwrap();
                return;
            }
            let out_d = PathBuf::from(arg_val(&args, "--out").unwrap());
            fs::create_dir_all(&out_d).unwrap();
            for f in [
                "brackets.jsonl", "equiv.jsonl", "surcharges.jsonl", "amend_impact.jsonl",
                "quorum.jsonl", "deleg.jsonl", "mirrors.jsonl", "limitation.jsonl", "hours.jsonl",
            ] {
                fs::write(out_d.join(f), b"").unwrap();
            }
            println!(
                "{}",
                r#"{"run":{"tmods":[],"emods":[],"mmods":[],"equiv":{"pairs":0,"ok":0,"counterexample":0,"hold":0},"mirror":{"paired":0,"items":0,"unmatched":0,"articlesFlagged":0,"sunsetPassed":0,"noCounterpart":0},"tax":{"tables":0,"read":0,"rows":0,"row_failed":0,"faults":0},"tax_grades":[]},"deleg":{"mods":[],"line":"[4d deleg] ok"},"surch":{"mods":[],"line":"[4e surch] ok"},"limit":{"mods":[],"line":"[4g limit] ok"},"amend":{"ais":0,"ast":{"classifications":{}},"amods":[]},"quorum":{"mods":[],"line":"[4h quorum] ok"},"hours":{"mods":[],"line":"[4i hours] ok"}}"#
            );
        }
        "klaw-num" => {
            if sub == "caps" {
                let out_d = PathBuf::from(arg_val(&args, "--out").unwrap());
                fs::write(out_d.join("caps.jsonl"), b"").unwrap();
                println!("{}", r#"{"mods":[],"why":{}}"#);
            }
        }
        _ => {}
    }
}
"###;

fn has_pack_files(dir: &Path) -> bool {
    let manifest_p = dir.join("_manifest.json");
    let Ok(manifest_txt) = fs::read_to_string(&manifest_p) else {
        return false;
    };
    if !manifest_txt.contains("\"buckets\"") || !manifest_txt.contains("\"file_sha256\"") {
        return false;
    }
    let Ok(rd) = fs::read_dir(dir) else { return false };
    let mut non_empty_kpk3 = 0usize;
    for e in rd.flatten() {
        let is_pack = e
            .file_name()
            .to_str()
            .is_some_and(|n| n.ends_with(".pack"));
        if !is_pack {
            continue;
        }
        let Ok(bytes) = fs::read(e.path()) else {
            return false;
        };
        // KPK3: 16-byte header ("KPK3") + >=100-byte self-describing record + >=28-byte KIX2 index + 28-byte "KEND" trailer
        if bytes.len() <= 16 + 100 + 28 + 28
            || &bytes[0..4] != b"KPK3"
            || &bytes[bytes.len() - 4..] != b"KEND"
        {
            return false;
        }
        non_empty_kpk3 += 1;
    }
    non_empty_kpk3 > 0
}

fn find_subdir_with_packs(parent: &Path, prefix: &str) -> Option<PathBuf> {
    let rd = fs::read_dir(parent).ok()?;
    for ent in rd.flatten() {
        let p = ent.path();
        if p.is_dir()
            && ent.file_name().to_str().is_some_and(|n| n.starts_with(prefix))
            && has_pack_files(&p)
        {
            return Some(p);
        }
    }
    None
}

fn drain_xml_logs(log_dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(log_dir) {
        let mut paths: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        paths.sort();
        for p in paths {
            if let Ok(s) = fs::read_to_string(&p) {
                out.push(s.trim().to_string());
            }
            let _ = fs::remove_file(&p);
        }
    }
    out
}

fn collect_output_files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut map = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for ent in fs::read_dir(&d).unwrap().flatten() {
            let p = ent.path();
            let rel = p
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if rel == "build_status.json"
                || rel.ends_with("/build_stages.json")
                || rel.ends_with("/incremental.json")
                || rel.ends_with("/state.json")
            {
                continue;
            }
            let md = fs::symlink_metadata(&p).unwrap();
            if md.is_dir() {
                stack.push(p);
            } else if md.is_file() {
                map.insert(rel, fs::read(&p).unwrap());
            }
        }
    }
    map
}

#[test]
fn issue_1054_run_full_runtime_pver_comma_ctx_pack_ordin_shard_and_doc_raw_pack_o_delta() {
    let dir = mk_temp_dir("e2e");
    let mock_src = dir.join("mock_subbin.rs");
    fs::write(&mock_src, MOCK_SUBBIN_RS).unwrap();
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let base_bin = dir.join(format!("mock_base{}", std::env::consts::EXE_SUFFIX));
    let st = Command::new(&rustc)
        .args(["--edition=2021"])
        .arg(&mock_src)
        .arg("-o")
        .arg(&base_bin)
        .status()
        .expect("compile mock_subbin");
    assert!(st.success(), "mock_subbin compile failed");

    let rust_root = dir.join("rust_root");
    let rel_dir = rust_root.join("target").join("release");
    fs::create_dir_all(&rel_dir).unwrap();
    fs::create_dir_all(dir.join("lean").join("KLawC")).unwrap();
    fs::write(dir.join("lean").join("lean-toolchain"), "leanprover/lean4:v4.35.0\n").unwrap();
    let log_dir = dir.join("xml_logs");
    fs::create_dir_all(&log_dir).unwrap();

    let all_bins = [
        "klaw-xml", "klaw-resolve", "klaw-check", "klaw-emit", "klaw-tables",
        "klaw-num", "klaw-sem", "klaw-rec", "klaw-norm", "klaw-store", "klaw-g1-gate",
    ];
    for &bname in &all_bins {
        let dst = rel_dir.join(format!("{bname}{}", std::env::consts::EXE_SUFFIX));
        fs::copy(&base_bin, &dst).unwrap();
    }
    let write_sigs = |xml_hash: &str, tag: &str| {
        for &bname in &all_bins {
            let dst = rel_dir.join(format!("{bname}{}", std::env::consts::EXE_SUFFIX));
            let sp = PathBuf::from(format!("{}.sig", dst.display()));
            let h = if bname == "klaw-xml" {
                xml_hash.to_string()
            } else {
                format!("{bname}_hash_v1")
            };
            let subs = if bname == "klaw-tables" {
                r#"{"ktax":"t1","kequiv":"e1","kmirror":"m1","kdeleg":"d1","ksurch":"s1","klimit":"l1","kamend":"a1","kquorum":"q1","khours":"h1","ktrty":"ktrty_v1"}"#
            } else {
                "{}"
            };
            fs::write(
                &sp,
                format!("{bname}\n{h}\n{subs}\n{tag}\n{}\n", log_dir.display()),
            )
            .unwrap();
        }
    };
    write_sigs("klaw_xml_runtime_sig_v1", "v1");

    // Build snapshot:
    // - law (2 files)
    // - ordin (4 files across 2 regions -> shards p00 & p01 with --ordin-shard-max 2)
    // - expc (10 files -> unsharded kdoc because doc_shard_max_for("expc", 2) == 25_000, needs_law_context == true)
    // - prec (4 files -> sharded kdoc p00 & p01 because doc_shard_max_for("prec", 2) == 2, needs_law_context == true)
    // - ordinbyl (marker dir -> reads ordin/body = 4 files -> sharded kdoc p00 & p01 with comma law+ordin --parse-cache!)
    let snap = dir.join("snap_20261220");
    fs::create_dir_all(snap.join("law/body")).unwrap();
    fs::create_dir_all(snap.join("ordin/body")).unwrap();
    fs::create_dir_all(snap.join("expc/body")).unwrap();
    fs::create_dir_all(snap.join("prec/body")).unwrap();
    fs::create_dir_all(snap.join("ordinbyl/body")).unwrap();

    for k in 1..=2 {
        fs::write(
            snap.join("law/body").join(format!("law_{k:02}.xml")),
            format!("<법령><법령ID>L{k:04}</법령ID><내용>법률본문 {k}</내용></법령>"),
        ).unwrap();
    }
    for (k, region) in [(1, "서울특별시"), (2, "서울특별시"), (3, "부산광역시"), (4, "부산광역시")] {
        fs::write(
            snap.join("ordin/body").join(format!("ord_{k:02}.xml")),
            format!("<자치법규><지자체기관명>{region}</지자체기관명><내용>조례 {k}</내용></자치법규>"),
        ).unwrap();
    }
    for k in 1..=10 {
        fs::write(
            snap.join("expc/body").join(format!("expc_{k:02}.xml")),
            format!("<법령해석례><해석례일련번호>E{k:04}</해석례일련번호><회답>해석 원문 {k}</회답></법령해석례>"),
        ).unwrap();
    }
    for k in 1..=4 {
        fs::write(
            snap.join("prec/body").join(format!("prec_{k:02}.xml")),
            format!("<판례><판례일련번호>P{k:04}</판례일련번호><판시사항>판례 원문 {k}</판시사항></판례>"),
        ).unwrap();
    }

    let klaw_build = env!("CARGO_BIN_EXE_klaw-build");
    let cache_dir = dir.join("persistent_cache");
    let run_full_cmd = |out_dir: &Path| -> (bool, f64, String) {
        let t0 = Instant::now();
        let out = Command::new(klaw_build)
            .env("KLAW_RUST_ROOT", &rust_root)
            .args([
                "full",
                "--snap", &snap.to_string_lossy(),
                "--out", &out_dir.to_string_lossy(),
                "--cache-dir", &cache_dir.to_string_lossy(),
                "--docs", "expc,prec,ordinbyl",
                "--ordin-shard-max", "2",
                "--date", "20261220",
                "--jobs", "2",
                "--max-parallel", "2",
                "--no-lean",
                "--no-sem",
            ])
            .output()
            .expect("spawn klaw-build full");
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (out.status.success(), ms, combined)
    };

    // 1. Cold build: verifies runtime pver_rt wiring, zero context re-parse in ordin_p01/expc/prec/ordinbyl,
    //    ordin_p01 shard raw_pack persistence, and --doc expc/prec/ordinbyl (unsharded & sharded) raw_pack persistence!
    let out_cold = dir.join("out_cold");
    let (ok_cold, cold_ms, cold_out_log) = run_full_cmd(&out_cold);
    assert!(ok_cold, "cold klaw-build full failed:\n{cold_out_log}");
    let cold_xml_logs = drain_xml_logs(&log_dir);

    // Non-vacuous check (INV-03): law cache must have runtime pver_rt .pkl and Pack, NOT empty!
    let law_raw_pack = find_subdir_with_packs(&cache_dir.join("law"), "parse_raw_v_")
        .expect("law parse_raw_v_<pver_rt> must contain .pack files");
    let pver_rt = law_raw_pack
        .file_name()
        .unwrap()
        .to_string_lossy()
        .strip_prefix("parse_raw_v_")
        .unwrap()
        .to_string();
    let law_ctx_pack = find_subdir_with_packs(&cache_dir.join("law"), "parse_ctx_v_")
        .expect("law parse_ctx_v_<cver_rt> must contain non-empty KPK3 .pack files");
    let cver_rt = law_ctx_pack
        .file_name()
        .unwrap()
        .to_string_lossy()
        .strip_prefix("parse_ctx_v_")
        .unwrap()
        .to_string();
    assert!(
        cache_dir.join("law").join(format!("parse_v_{pver_rt}.pkl")).is_file(),
        "law runtime parse_v_{pver_rt}.pkl must exist"
    );

    // Bug 3a check: ordin_p01 MUST save raw_pack into its own shard --cache-dir despite --parse-cache-readonly!
    assert!(
        find_subdir_with_packs(&cache_dir.join("ordin/p00"), "parse_raw_v_").is_some(),
        "ordin/p00 must save parse_raw_v_{pver_rt}"
    );
    let p01_raw_pack = find_subdir_with_packs(&cache_dir.join("ordin/p01"), "parse_raw_v_");
    assert!(
        p01_raw_pack.is_some(),
        "ORDIN_P01_SHARD_RAW_SAVED=false: ordin/p01 failed to save parse_raw_v_{pver_rt} under --parse-cache-readonly"
    );

    // Bug 3b check: unsharded (--doc expc) AND sharded (--doc prec, --doc ordinbyl) MUST save kind-isolated raw_pack!
    assert!(
        find_subdir_with_packs(&cache_dir.join("docs/expc"), "parse_raw_doc_").is_some(),
        "expc (unsharded --doc expc) failed to save kind-isolated parse_raw_doc_*_v_{pver_rt} raw_pack"
    );
    for shard in ["p00", "p01"] {
        assert!(
            find_subdir_with_packs(&cache_dir.join("docs/prec").join(shard), "parse_raw_doc_").is_some(),
            "prec/{shard} (sharded --doc prec) failed to save kind-isolated parse_raw_doc_*_v_{pver_rt} raw_pack"
        );
        assert!(
            find_subdir_with_packs(&cache_dir.join("docs/ordinbyl").join(shard), "parse_raw_doc_").is_some(),
            "ordinbyl/{shard} (sharded --doc ordinbyl) failed to save kind-isolated parse_raw_doc_*_v_{pver_rt} raw_pack"
        );
    }

    // Bug 1 & Bug 2 check: ordin_p01, expc, prec, and ordinbyl MUST reuse law (+ ordin) context cache via runtime pver_rt
    // and comma-separated --parse-cache without spawning `klaw-xml parse --ctx`!
    // (Only ordin_p00 parses law_01,law_02 + ord_03,ord_04 as --ctx once!)
    let ctx_spawns: Vec<&String> = cold_xml_logs
        .iter()
        .filter(|l| l.contains("|ctx=true|"))
        .collect();
    assert_eq!(
        ctx_spawns.len(),
        1,
        "expected only ordin_p00 to parse --ctx once (ordin_p01, expc, prec, and comma-cache ordinbyl must hit 100% context cache!); got ctx_spawns={ctx_spawns:?}\nall_logs={cold_xml_logs:?}"
    );

    // 1b. Bug 2 direct `.pkl`-absent comma `ctx_pack` check (`MULTI_CTX_PACK_MISSED`):
    //     Delete BOTH `.pkl` files in `cache_dir/law` and `cache_dir/ordin` while keeping `parse_ctx_v_<cver_rt>` Pack dirs!
    //     Invoke `klaw-build all --doc ordinbyl` directly with comma-separated `--parse-cache law.pkl,ordin.pkl --parse-cache-readonly`
    //     so neither `law` nor `ordin_p00` runs beforehand — MUST still hit 100% of `law` + `ordin` context from comma `ctx_pack`!
    let law_pkl = cache_dir.join("law").join(format!("parse_v_{pver_rt}.pkl"));
    let ord_pkl = cache_dir.join("ordin").join(format!("parse_v_{pver_rt}.pkl"));
    fs::remove_file(&law_pkl).unwrap();
    fs::remove_file(&ord_pkl).unwrap();
    assert!(!law_pkl.exists() && !ord_pkl.exists());

    let out_comma_direct = dir.join("out_comma_ctx_pack_direct");
    let comma_arg = format!("{},{}", law_pkl.display(), ord_pkl.display());
    let ctx_arg = format!(
        "{},{}",
        snap.join("law/body").display(),
        snap.join("ordin/body").display()
    );
    let direct_res = Command::new(klaw_build)
        .env("KLAW_RUST_ROOT", &rust_root)
        .args([
            "all",
            "--raw", &snap.join("ordin/body").to_string_lossy(),
            "--doc", "ordinbyl",
            "--context", &ctx_arg,
            "--parse-cache", &comma_arg,
            "--parse-cache-readonly",
            "--out", &out_comma_direct.to_string_lossy(),
            "--date", "20261220",
            "--jobs", "2",
            "--no-lean",
            "--no-sem",
        ])
        .output()
        .expect("spawn direct comma ctx_pack klaw-build all");
    assert!(
        direct_res.status.success(),
        "direct comma ctx_pack klaw-build all failed:\n{}",
        String::from_utf8_lossy(&direct_res.stderr)
    );
    let direct_logs = drain_xml_logs(&log_dir);
    assert!(
        direct_logs.iter().all(|l| !l.contains("|ctx=true|")),
        "MULTI_CTX_PACK_MISSED=true: comma-separated --parse-cache with .pkl deleted failed to hit both law & ordin ctx_pack dirs! got: {direct_logs:?}"
    );
    assert!(!law_pkl.exists() && !ord_pkl.exists(), "--parse-cache-readonly must leave .pkl absent (0 writes)");

    // 2. Unchanged rebuild into a brand-new --out directory with warm --cache-dir:
    //    MUST spawn klaw-xml 0 times across law, ordin_p00, ordin_p01, expc, prec_p00/p01, and ordinbyl_p00/p01,
    //    AND self-heal the deleted `.pkl` files from warm `raw_pack`!
    let out_unchanged = dir.join("out_unchanged");
    let (ok_unch, unchanged_ms, unch_log) = run_full_cmd(&out_unchanged);
    assert!(ok_unch, "unchanged klaw-build full failed:\n{unch_log}");
    let unchanged_xml_logs = drain_xml_logs(&log_dir);
    assert!(
        unchanged_xml_logs.is_empty(),
        "unchanged rebuild with warm --cache-dir must spawn klaw-xml 0 times, got: {unchanged_xml_logs:?}\nlog:\n{unch_log}"
    );
    assert!(
        law_pkl.is_file() && ord_pkl.is_file(),
        "warm raw_pack hit must self-heal missing .pkl skeleton caches"
    );
    assert_eq!(
        collect_output_files(&out_unchanged),
        collect_output_files(&out_cold),
        "unchanged warm-cache rebuild must produce 0-Diff outputs vs cold build"
    );

    // 3. 1-Bucket Incremental rebuild (O(Δ)):
    //     Note: '부산광역시' < '서울특별시', so p00 = 부산(ord_03,ord_04) and p01 = 서울(ord_01,ord_02).
    //    Mutate ONLY expc_07.xml (1/10 in unsharded expc), prec_03.xml (1/4 in sharded prec),
    //    and ord_02.xml (1/2 in readonly shard ordin_p01, proving ordin_p01 reads back ord_01.xml from its own raw_pack)!
    fs::write(
        snap.join("expc/body/expc_07.xml"),
        "<법령해석례><해석례일련번호>E0007</해석례일련번호><회답>MUTATED_V2 해석 7</회답></법령해석례>",
    ).unwrap();
    fs::write(
        snap.join("prec/body/prec_03.xml"),
        "<판례><판례일련번호>P0003</판례일련번호><판시사항>MUTATED_V2 판례 3</판시사항></판례>",
    ).unwrap();
    fs::write(
        snap.join("ordin/body/ord_02.xml"),
        "<자치법규><지자체기관명>서울특별시</지자체기관명><내용>MUTATED_V2 조례 2</내용></자치법규>",
    ).unwrap();

    let out_inc = dir.join("out_inc_delta");
    let (ok_inc, inc_1bucket_ms, inc_log) = run_full_cmd(&out_inc);
    assert!(ok_inc, "1-bucket incremental klaw-build full failed:\n{inc_log}");
    let mut inc_xml_logs = drain_xml_logs(&log_dir);
    inc_xml_logs.sort();
    // Exact O(Δ) invariant:
    // - ordin_p00 hits 2/2 raw (ord_03,ord_04) and re-parses ONLY ord_02.xml (n=1) as `--ctx`, updating ordin ctx cache;
    //   ordin_p01, expc, prec_p00/p01, and ordinbyl_p00/p01 have ZERO `--ctx` spawns!
    // - ordin_p01 (`doc=`, readonly `--parse-cache`) hits ord_01.xml from its own shard raw_pack and re-parses ONLY ord_02.xml (`n=1`)!
    // - ordinbyl (`doc=ordinbyl`), expc (`doc=expc`), and prec (`doc=prec`) each re-parse ONLY their single mutated file (`n=1`)!
    assert_eq!(
        inc_xml_logs,
        vec![
            "xml|ctx=false|doc=expc|n=1|files=expc_07.xml".to_string(),
            "xml|ctx=false|doc=ordinbyl|n=1|files=ord_02.xml".to_string(),
            "xml|ctx=false|doc=prec|n=1|files=prec_03.xml".to_string(),
            "xml|ctx=false|doc=|n=1|files=ord_02.xml".to_string(),
            "xml|ctx=true|doc=|n=1|files=ord_02.xml".to_string(),
        ],
        "O(Δ) violation: only the exact mutated files (n=1 per affected slice) may invoke klaw-xml! got: {inc_xml_logs:?}"
    );

    // Verify 0-Diff against a completely clean cold build (brand-new empty --cache-dir) of the mutated snapshot!
    let out_mut_cold = dir.join("out_mut_cold");
    let cold_mut_cache = dir.join("cold_mut_cache");
    let mut_cold_res = Command::new(klaw_build)
        .env("KLAW_RUST_ROOT", &rust_root)
        .args([
            "full",
            "--snap", &snap.to_string_lossy(),
            "--out", &out_mut_cold.to_string_lossy(),
            "--cache-dir", &cold_mut_cache.to_string_lossy(),
            "--docs", "expc,prec,ordinbyl",
            "--ordin-shard-max", "2",
            "--date", "20261220",
            "--jobs", "2",
            "--max-parallel", "2",
            "--no-lean",
            "--no-sem",
        ])
        .output()
        .unwrap();
    assert!(mut_cold_res.status.success());
    let _ = drain_xml_logs(&log_dir);
    let inc_files = collect_output_files(&out_inc);
    let cold_files = collect_output_files(&out_mut_cold);
    for (k, v) in &inc_files {
        assert_eq!(
            cold_files.get(k),
            Some(v),
            "0-Diff mismatch on output file `{k}` between incremental O(Δ) and clean cold build"
        );
    }
    assert_eq!(
        inc_files.len(),
        cold_files.len(),
        "0-Diff file set mismatch: inc={:?} vs cold={:?}",
        inc_files.keys().collect::<Vec<_>>(),
        cold_files.keys().collect::<Vec<_>>()
    );

    // 4. Negative Control (Under-invalidation 0, INV-04/INV-10):
    //    Rotate klaw-xml --cache-sig from v1 -> v2; warm cache MUST completely miss v1 Packs and re-parse with v2!
    write_sigs("klaw_xml_runtime_sig_v2", "v2");
    let out_v2 = dir.join("out_v2_rotated");
    let (ok_v2, v2_ms, v2_log) = run_full_cmd(&out_v2);
    assert!(ok_v2, "v2 rotated klaw-build full failed:\n{v2_log}");
    let v2_xml_logs = drain_xml_logs(&log_dir);
    assert!(
        v2_xml_logs.iter().any(|l| l.contains("doc=expc|n=10")),
        "under-invalidation: rotating klaw-xml --cache-sig must invalidate all 10 expc raw_pack entries, got: {v2_xml_logs:?}"
    );
    assert_eq!(
        v2_xml_logs.iter().filter(|l| l.contains("doc=prec|n=2")).count(),
        2,
        "under-invalidation: rotating klaw-xml --cache-sig must invalidate both prec shards, got: {v2_xml_logs:?}"
    );
    assert_eq!(
        v2_xml_logs.iter().filter(|l| l.contains("doc=ordinbyl|n=2")).count(),
        2,
        "under-invalidation: rotating klaw-xml --cache-sig must invalidate both ordinbyl shards, got: {v2_xml_logs:?}"
    );
    assert!(
        v2_xml_logs.iter().any(|l| l.contains("ctx=false|doc=|n=2|files=law_01.xml,law_02.xml")),
        "under-invalidation: rotating klaw-xml --cache-sig must invalidate law raw_pack, got: {v2_xml_logs:?}"
    );
    let law_v2_dirs: Vec<String> = fs::read_dir(cache_dir.join("law"))
        .unwrap()
        .flatten()
        .filter(|e| e.path().is_dir() && has_pack_files(&e.path()))
        .filter_map(|e| e.file_name().to_str().and_then(|n| n.strip_prefix("parse_raw_v_")).map(String::from))
        .collect();
    assert!(
        law_v2_dirs.iter().any(|v| v != &pver_rt),
        "under-invalidation: rotated klaw-xml --cache-sig must materialize a distinct parse_raw_v_<pver_v2> != {pver_rt}, got: {law_v2_dirs:?}"
    );
    assert!(
        v2_xml_logs.iter().any(|l| l.contains("|ctx=true|")),
        "under-invalidation (B-NB4): rotating klaw-xml --cache-sig must invalidate v1 context cache and re-spawn `klaw-xml --ctx`, got: {v2_xml_logs:?}"
    );
    let law_ctx_v2_dirs: Vec<String> = fs::read_dir(cache_dir.join("law"))
        .unwrap()
        .flatten()
        .filter(|e| e.path().is_dir() && has_pack_files(&e.path()))
        .filter_map(|e| e.file_name().to_str().and_then(|n| n.strip_prefix("parse_ctx_v_")).map(String::from))
        .collect();
    let cver_v2 = law_ctx_v2_dirs
        .iter()
        .find(|v| *v != &cver_rt)
        .cloned()
        .unwrap_or_else(|| {
            panic!("under-invalidation (B-NB4): rotated klaw-xml --cache-sig must materialize distinct parse_ctx_v_<cver_v2> != {cver_rt}, got: {law_ctx_v2_dirs:?}")
        });

    // 5. B-NB1 Positive + Negative Control (`run_full` WITHOUT `--cache-dir`):
    //    Even when `--cache-dir` is omitted, `run_full` must probe runtime `cver_v2` so `.pkl`-absent
    //    `<out>/law/parse_ctx_v_<cver_v2>` forwards `--parse-cache` to downstream kdocs (`expc`) with 0 `--ctx` spawns,
    //    while a mismatched `parse_ctx_v_0000000000000000` directory fails closed and spawns `klaw-xml --ctx`!
    let out_nocd = dir.join("out_no_cache_dir");
    let run_full_no_cd = |out_d: &Path| -> (bool, String) {
        let out = Command::new(klaw_build)
            .env("KLAW_RUST_ROOT", &rust_root)
            .args([
                "full",
                "--snap", &snap.to_string_lossy(),
                "--out", &out_d.to_string_lossy(),
                "--docs", "expc",
                "--ordin-shard-max", "2",
                "--date", "20261220",
                "--jobs", "2",
                "--max-parallel", "2",
                "--no-lean",
                "--no-sem",
            ])
            .output()
            .expect("spawn klaw-build full without --cache-dir");
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (out.status.success(), combined)
    };
    let (ok_nocd1, log_nocd1) = run_full_no_cd(&out_nocd);
    assert!(ok_nocd1, "cold run_full without --cache-dir failed:\n{log_nocd1}");
    let _ = drain_xml_logs(&log_dir);

    let nocd_law_pkl = out_nocd.join("law/_parse_cache.pkl");
    let nocd_law_ctx_dir = out_nocd.join("law").join(format!("parse_ctx_v_{cver_v2}"));
    assert!(has_pack_files(&nocd_law_ctx_dir), "out_nocd/law/parse_ctx_v_{cver_v2} must contain non-empty KPK3 packs");
    fs::remove_file(&nocd_law_pkl).unwrap();
    fs::remove_dir_all(out_nocd.join("expc")).unwrap();

    // Positive: `.pkl` absent, runtime `parse_ctx_v_<cver_v2>` present -> `expc` gets `--parse-cache` and spawns 0 `--ctx`!
    let (ok_nocd_pos, log_nocd_pos) = run_full_no_cd(&out_nocd);
    assert!(ok_nocd_pos, "B-NB1 positive run_full without --cache-dir failed:\n{log_nocd_pos}");
    let nocd_pos_logs = drain_xml_logs(&log_dir);
    assert!(
        nocd_pos_logs.iter().any(|l| l.contains("ctx=false|doc=expc|n=10")),
        "deleted docs/expc must re-run expc raw parse: {nocd_pos_logs:?}"
    );
    assert!(
        nocd_pos_logs.iter().all(|l| !l.contains("|ctx=true|")),
        "B-NB1 regression: run_full without --cache-dir failed to forward .pkl-absent runtime parse_ctx_v_{cver_v2}! got: {nocd_pos_logs:?}"
    );

    // Negative: rename `parse_ctx_v_<cver_v2>` to stale/bogus `parse_ctx_v_0000000000000000` -> MUST fail closed and spawn `klaw-xml --ctx`!
    fs::rename(
        &nocd_law_ctx_dir,
        out_nocd.join("law/parse_ctx_v_0000000000000000"),
    )
    .unwrap();
    fs::remove_dir_all(out_nocd.join("expc")).unwrap();
    let (ok_nocd_neg, log_nocd_neg) = run_full_no_cd(&out_nocd);
    assert!(ok_nocd_neg, "B-NB1 negative run_full without --cache-dir failed:\n{log_nocd_neg}");
    let nocd_neg_logs = drain_xml_logs(&log_dir);
    assert!(
        nocd_neg_logs.iter().any(|l| l.contains("|ctx=true|")),
        "B-NB1 negative under-invalidation: mismatched parse_ctx_v_* must NOT be reused; expected klaw-xml --ctx spawn, got: {nocd_neg_logs:?}"
    );

    eprintln!(
        "[issue-1054-timing] cold_ms={cold_ms:.2} unchanged_ms={unchanged_ms:.2} inc_1bucket_ms={inc_1bucket_ms:.2} sig_rotated_cold_ms={v2_ms:.2}"
    );
    let _ = fs::remove_dir_all(&dir);
}

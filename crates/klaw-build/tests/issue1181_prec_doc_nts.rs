//! Issue #1181 / PR #1182 end-to-end regression coverage:
//! 1. An explicit `--nts-prec` directory must join the `prec` document corpus of
//!    `klaw-build full` (INV-05), even when the snapshot has no `prec/body` XML,
//!    and even when `prec/list` fallback is used.
//! 2. `klaw-build full --prec` must forward the resolved precedent directories to
//!    `law`, unsharded `ordin`, and sharded `ordin_pXX` tasks (validNB-cand-1 / M7),
//!    while omitting `--prec` when `--prec` is not requested (INV-10 pair).
//! 3. `klaw-build slice` (`slice::run_slice`) must forward `base_prec` (`--prec`) to
//!    its child `klaw-build all` process and record `"prec"` in `slice/build_status.json`
//!    (validNB-cand-2 / M8), while keeping `"prec": ""` and omitting `--prec` when the
//!    base build ran without `--prec` (INV-10 pair).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn klaw_build_bin() -> PathBuf {
    if let Some(p) = option_env!("CARGO_BIN_EXE_klaw-build") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return pb;
        }
    }
    if let Ok(cur) = std::env::current_exe() {
        let exe_name = format!("klaw-build{}", std::env::consts::EXE_SUFFIX);
        if let Some(profile_dir) = cur.parent().and_then(|p| p.parent()) {
            let cand = profile_dir.join(&exe_name);
            if cand.is_file() {
                return cand;
            }
        }
    }
    panic!(
        "klaw-build binary not found (run `cargo test -p klaw-build` so the bin target is built)"
    );
}

fn mk_temp_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("klaw_1181_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

const LAW_XML: &str = r#"<법령><기본정보><법령ID>001181</법령ID><법령명_한글>위임입법시험법 시행령</법령명_한글><법종구분>대통령령</법종구분><시행일자>20260101</시행일자><공포일자>20251201</공포일자></기본정보><조문><조문단위><조문번호>1</조문번호><조문여부>조문</조문여부><조문제목>목적</조문제목><조문내용>제1조(목적) 이 영은 위임 범위를 정한다.</조문내용></조문단위></조문></법령>"#;
const ORDIN_SEOUL_XML: &str = r#"<자치법규><자치법규기본정보><자치법규ID>201181</자치법규ID><자치법규명>서울특별시 위임시험조례</자치법규명><자치법규종류>조례</자치법규종류><시행일자>20260101</시행일자><공포일자>20251201</공포일자><지자체기관명>서울특별시</지자체기관명></자치법규기본정보><조문><조문단위><조문번호>1</조문번호><조문여부>조문</조문여부><조문내용>제1조(목적) 「위임입법시험법 시행령」 제1조에 따른 사항을 정한다.</조문내용></조문단위></조문></자치법규>"#;
const ORDIN_BUSAN_XML: &str = r#"<자치법규><자치법규기본정보><자치법규ID>201182</자치법규ID><자치법규명>부산광역시 위임시험조례</자치법규명><자치법규종류>조례</자치법규종류><시행일자>20260101</시행일자><공포일자>20251201</공포일자><지자체기관명>부산광역시</지자체기관명></자치법규기본정보><조문><조문단위><조문번호>1</조문번호><조문여부>조문</조문여부><조문내용>제1조(목적) 「위임입법시험법 시행령」 제1조에 따른 부산광역시 시행 사항을 정한다.</조문내용></조문단위></조문></자치법규>"#;
const PREC_XML: &str = r#"<PrecService><판례정보일련번호>1</판례정보일련번호><사건번호>2025두1181</사건번호><선고일자>20250701</선고일자><법원명>대법원</법원명><판결요지>위임입법시험법 시행령 제1조는 위임범위를 일탈하여 무효이다.</판결요지></PrecService>"#;
const PREC_ORDIN_SEOUL_XML: &str = r#"<PrecService><판례정보일련번호>11</판례정보일련번호><사건번호>2025추201181</사건번호><선고일자>20250702</선고일자><법원명>대법원</법원명><판결요지>서울특별시 위임시험조례 제1조는 위임범위를 일탈하여 무효이다.</판결요지></PrecService>"#;
const PREC_ORDIN_BUSAN_XML: &str = r#"<PrecService><판례정보일련번호>12</판례정보일련번호><사건번호>2025추201182</사건번호><선고일자>20250703</선고일자><법원명>대법원</법원명><판결요지>부산광역시 위임시험조례 제1조는 위임범위를 일탈하여 무효이다.</판결요지></PrecService>"#;
const LIST_XML: &str = r#"<PrecSearch><판례정보일련번호>2</판례정보일련번호></PrecSearch>"#;

const MOCK_SRC: &str = r####"
use std::collections::BTreeSet;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

fn arg_val(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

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
        msg.push(0x00);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    format!(
        "{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}",
        h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]
    )
}

fn json_str_field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    for sep in [":\"", ": \""] {
        let pat = format!("\"{key}\"{sep}");
        if let Some(pos) = line.find(&pat) {
            let rest = &line[pos + pat.len()..];
            if let Some(end) = rest.find('"') {
                return Some(&rest[..end]);
            }
        }
    }
    None
}

fn is_context_line(line: &str) -> bool {
    line.contains("\"context\":true") || line.contains("\"context\": true")
}

fn main() {
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let exe = env::current_exe().unwrap();
    let stem = exe.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown");
    let args: Vec<String> = env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--cache-sig") {
        println!("{{\"bin\":\"{stem}\",\"schema\":1,\"code_sem_hash\":\"{stem}_m2s3b_v1\",\"sub_hashes\":{{}},\"data_hashes\":{{}}}}");
        return;
    }
    match stem {
        "klaw-xml" => {
            let xlog = fs::read_to_string(format!("{}.xmllog", exe.display())).unwrap_or_default();
            let xlog = xlog.trim();
            if !xlog.is_empty() {
                let mut xfh = OpenOptions::new().create(true).append(true).open(xlog).unwrap();
                writeln!(xfh, "xml_parse").unwrap();
            }
            let is_ctx = args.iter().any(|a| a == "--ctx");
            let lst = arg_val(&args, "--list").unwrap();
            let txt = fs::read_to_string(&lst).unwrap();
            for fpath in txt.lines().filter(|l| !l.is_empty()) {
                let raw = fs::read(fpath).unwrap();
                let h = sha256_hex(&raw);
                let bname = Path::new(fpath).file_name().and_then(|s| s.to_str()).unwrap_or("0.xml");
                // Strip `slice` staging prefix `{k:06}_` so sliced targets preserve canonical IDs.
                let clean_name = bname
                    .split_once('_')
                    .filter(|(p, _)| p.len() == 6 && p.bytes().all(|c| c.is_ascii_digit()))
                    .map(|(_, rest)| rest)
                    .unwrap_or(bname);
                let (id, name, kind) = if clean_name.starts_with("201181") {
                    ("201181", "서울특별시 위임시험조례", "조례")
                } else if clean_name.starts_with("201182") {
                    ("201182", "부산광역시 위임시험조례", "조례")
                } else if clean_name.starts_with("N2") {
                    ("009904", "부산조례위임무효판례", "판례")
                } else if clean_name.starts_with("N") {
                    ("009901", "대법원위임무효판례", "판례")
                } else if clean_name.starts_with("L") {
                    ("009902", "판례목록조회", "판례")
                } else if clean_name.starts_with("P") {
                    ("009903", "스냅샷판례", "판례")
                } else {
                    ("001181", "위임입법시험법 시행령", "대통령령")
                };
                println!(
                    "{{\"file\":{fpath:?},\"err\":null,\"law\":{{\"file\":{bname:?},\"sha256\":{h:?},\"id\":{id:?},\"name\":{name:?},\"kind\":{kind:?},\"context\":{is_ctx},\"effective\":\"20260101\",\"prom_date\":\"20251201\",\"org\":\"법제처\",\"articles\":[{{\"no\":1000,\"code\":1000,\"title\":\"목적\",\"effective\":\"20260101\",\"text\":\"제1조 테스트.\",\"paras\":[]}}],\"amendment\":\"\",\"roundtrip_checked\":1,\"roundtrip_ok\":1,\"structure\":\"law\",\"eff_clause\":null,\"addendum\":\"\",\"addendum_date\":\"\",\"base_date\":\"20251201\",\"annex_known\":true,\"annexes\":[],\"expiry\":{{\"targets\":[],\"skipped\":[]}}}}}}"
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
            let log_p = fs::read_to_string(format!("{}.logpath", exe.display())).unwrap_or_default();
            let log_p = log_p.trim();
            for flag in ["--detc", "--prec", "--snapshot", "--date"] {
                let c = args.iter().filter(|a| a.as_str() == flag).count();
                if c > 1 {
                    eprintln!("duplicate flag {flag} count={c}");
                    std::process::exit(2);
                }
            }
            let detc = arg_val(&args, "--detc");
            let prec = arg_val(&args, "--prec");
            let snap = arg_val(&args, "--snapshot");
            if detc.is_some() && snap.as_deref().unwrap_or("").trim().is_empty() {
                eprintln!("--detc requires non-empty --snapshot");
                std::process::exit(2);
            }
            if detc.is_none() && prec.is_none() && snap.is_some() {
                eprintln!("--snapshot without --detc/--prec");
                std::process::exit(2);
            }
            let mut non_ctx_ids = BTreeSet::new();
            if let Some(laws_p) = arg_val(&args, "--laws") {
                if let Ok(laws_txt) = fs::read_to_string(&laws_p) {
                    for line in laws_txt.lines().filter(|l| !l.trim().is_empty()) {
                        if !is_context_line(line) {
                            if let Some(id) = json_str_field(line, "id") {
                                non_ctx_ids.insert(id.to_string());
                            }
                        }
                    }
                }
            }
            let mut detc_seen = 0usize;
            if let Some(ref dd) = detc {
                for part in dd.split(',') {
                    if part.is_empty() {
                        eprintln!("empty --detc entry");
                        std::process::exit(2);
                    }
                    for ent in fs::read_dir(part).unwrap().flatten() {
                        if ent.path().extension().and_then(|s| s.to_str()) == Some("xml") {
                            detc_seen += 1;
                        }
                    }
                }
            }
            let mut prec_seen = 0usize;
            let mut prec_faults = 0usize;
            let mut fault_lines = String::new();
            if let Some(ref pd) = prec {
                for part in pd.split(',') {
                    if part.is_empty() {
                        eprintln!("empty --prec entry");
                        std::process::exit(2);
                    }
                    let mut entries: Vec<_> = fs::read_dir(part).unwrap().flatten().collect();
                    entries.sort_by_key(|e| e.file_name());
                    for ent in entries {
                        let p = ent.path();
                        if p.extension().and_then(|s| s.to_str()) == Some("xml") {
                            prec_seen += 1;
                            let txt = fs::read_to_string(&p).unwrap();
                            if txt.contains("무효") {
                                let (target_id, target_name, case_no) =
                                    if txt.contains("서울특별시 위임시험조례") {
                                        ("201181", "서울특별시 위임시험조례", "2025추201181")
                                    } else if txt.contains("부산광역시 위임시험조례") {
                                        ("201182", "부산광역시 위임시험조례", "2025추201182")
                                    } else {
                                        ("001181", "위임입법시험법 시행령", "2025두1181")
                                    };
                                if non_ctx_ids.is_empty() || non_ctx_ids.contains(target_id) {
                                    prec_faults += 1;
                                    let tag = if txt.contains("AMENDED_AFTER") {
                                        "ultraViresAmendedAfter"
                                    } else {
                                        "ultraViresInForce"
                                    };
                                    fault_lines.push_str(&format!(
                                        "{{\"grade\":\"M\",\"kind\":\"{tag}\",\"law_id\":\"{target_id}\",\"law_name\":\"{target_name}\",\"art\":1000,\"ruling\":\"위임일탈무효\",\"case_no\":\"{case_no}\"}}\n"
                                    ));
                                }
                            }
                        }
                    }
                }
            }
            if !log_p.is_empty() {
                let mut fh = OpenOptions::new().create(true).append(true).open(log_p).unwrap();
                writeln!(
                    fh,
                    "detc={}|prec={}|snap_cnt={}|snap={}|prec_seen={prec_seen}|prec_faults={prec_faults}",
                    detc.as_deref().unwrap_or(""),
                    prec.as_deref().unwrap_or(""),
                    args.iter().filter(|a| a.as_str() == "--snapshot").count(),
                    snap.as_deref().unwrap_or("")
                )
                .unwrap();
            }
            fs::write(arg_val(&args, "--faults-out").unwrap(), fault_lines.as_bytes()).unwrap();
            fs::write(arg_val(&args, "--refs-out").unwrap(), b"").unwrap();
            let non_ctx_cnt = non_ctx_ids.len().max(1);
            let mut stats = format!(
                "{{\"laws\":{non_ctx_cnt},\"refs\":0,\"refs_ok\":0,\"refs_external\":0,\"refs_fault\":0,\"refs_unverifiable\":0,\"refs_ambig\":0,\"junyong\":0,\"check_faults\":{prec_faults}"
            );
            if detc.is_some() {
                stats.push_str(&format!(
                    ",\"detc_seen\":{detc_seen},\"detc_faults\":0,\"detc_unreadable\":0,\"detc_skipped\":0,\"detc_dup_dirs\":0"
                ));
            }
            if prec.is_some() {
                stats.push_str(&format!(
                    ",\"prec_seen\":{prec_seen},\"prec_faults\":{prec_faults},\"prec_unreadable\":0,\"prec_skipped\":0,\"prec_dup_dirs\":0"
                ));
            }
            stats.push_str(",\"deleg\":{\"rows\":0}}\n");
            fs::write(arg_val(&args, "--stats-out").unwrap(), stats.as_bytes()).unwrap();
        }
        "klaw-tables" => {
            let out_d = PathBuf::from(arg_val(&args, "--out").unwrap());
            fs::create_dir_all(&out_d).unwrap();
            for f in [
                "brackets.jsonl", "equiv.jsonl", "surcharges.jsonl", "amend_impact.jsonl",
                "quorum.jsonl", "deleg.jsonl", "mirrors.jsonl", "limitation.jsonl", "hours.jsonl",
            ] {
                fs::write(out_d.join(f), b"").unwrap();
            }
            println!("{}", r#"{"run":{"tmods":[],"emods":[],"mmods":[],"equiv":{"pairs":0,"ok":0,"counterexample":0,"hold":0},"mirror":{"paired":0,"items":0,"unmatched":0,"articlesFlagged":0,"sunsetPassed":0,"noCounterpart":0},"tax":{"tables":0,"read":0,"rows":0,"row_failed":0,"faults":0},"tax_grades":[]},"deleg":{"mods":[],"line":"[4d deleg] ok"},"surch":{"mods":[],"line":"[4e surch] ok"},"limit":{"mods":[],"line":"[4g limit] ok"},"amend":{"ais":0,"ast":{"classifications":{}},"amods":[]},"quorum":{"mods":[],"line":"[4h quorum] ok"},"hours":{"mods":[],"line":"[4i hours] ok"}}"#);
        }
        "klaw-num" => {
            if args.first().map(String::as_str) == Some("caps") {
                let out_d = PathBuf::from(arg_val(&args, "--out").unwrap());
                fs::create_dir_all(&out_d).unwrap();
                fs::write(out_d.join("caps.jsonl"), b"").unwrap();
                println!("{}", r#"{"mods":[],"why":{}}"#);
            }
        }
        _ => {}
    }
}
"####;

struct Harness {
    dir: PathBuf,
    rust_root: PathBuf,
    tmp: PathBuf,
    law_xml: PathBuf,
    nts: PathBuf,
}

impl Harness {
    fn new(tag: &str) -> Self {
        let dir = mk_temp_dir(tag);
        let mock_src = dir.join("mock_prec_doc.rs");
        fs::write(&mock_src, MOCK_SRC).unwrap();
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
        let base_bin = dir.join("mock_prec_doc_base");
        let st = Command::new(&rustc)
            .args(["--edition=2021"])
            .arg(&mock_src)
            .arg("-o")
            .arg(&base_bin)
            .status()
            .expect("compile mock_prec_doc");
        assert!(st.success(), "mock_prec_doc compile failed");
        let rust_root = dir.join("rust_root");
        let rel = rust_root.join("target").join("release");
        fs::create_dir_all(&rel).unwrap();
        for tool in [
            "klaw-xml",
            "klaw-resolve",
            "klaw-check",
            "klaw-emit",
            "klaw-tables",
            "klaw-num",
            "klaw-sem",
            "klaw-rec",
            "klaw-norm",
        ] {
            let dst = rel.join(format!("{tool}{}", std::env::consts::EXE_SUFFIX));
            fs::copy(&base_bin, &dst).unwrap();
        }
        let tmp = dir.join("tmp");
        fs::create_dir_all(&tmp).unwrap();
        let law_xml = dir.join("law_raw").join("001181.xml");
        fs::create_dir_all(law_xml.parent().unwrap()).unwrap();
        fs::write(&law_xml, LAW_XML).unwrap();
        let nts = dir.join("nts_prec");
        fs::create_dir_all(&nts).unwrap();
        fs::write(nts.join("N0001.xml"), PREC_XML).unwrap();
        Self {
            dir,
            rust_root,
            tmp,
            law_xml,
            nts,
        }
    }

    /// Creates a snapshot with `law/body` and optional `prec/body`/`prec/list` files.
    fn snap(&self, name: &str, prec_body: &[(&str, &str)], prec_list: &[(&str, &str)]) -> PathBuf {
        self.snap_with_ordin(name, &[], prec_body, prec_list)
    }

    /// Creates a snapshot with `law/body`, optional `ordin/body`, and optional `prec/body`/`prec/list`.
    fn snap_with_ordin(
        &self,
        name: &str,
        ordin_body: &[(&str, &str)],
        prec_body: &[(&str, &str)],
        prec_list: &[(&str, &str)],
    ) -> PathBuf {
        let snap = self.dir.join(name);
        let law_dir = snap.join("law").join("body");
        fs::create_dir_all(&law_dir).unwrap();
        fs::copy(&self.law_xml, law_dir.join("001181.xml")).unwrap();
        if !ordin_body.is_empty() {
            let ord_dir = snap.join("ordin").join("body");
            fs::create_dir_all(&ord_dir).unwrap();
            for (f, c) in ordin_body {
                fs::write(ord_dir.join(f), c).unwrap();
            }
        }
        if !prec_body.is_empty() {
            let d = snap.join("prec").join("body");
            fs::create_dir_all(&d).unwrap();
            for (f, c) in prec_body {
                fs::write(d.join(f), c).unwrap();
            }
        }
        if !prec_list.is_empty() {
            let d = snap.join("prec").join("list");
            fs::create_dir_all(&d).unwrap();
            for (f, c) in prec_list {
                fs::write(d.join(f), c).unwrap();
            }
        }
        snap
    }

    fn run_full(&self, snap: &Path, out: &Path, extra: &[&str]) -> i32 {
        let bin = klaw_build_bin();
        let mut cmd = Command::new(bin);
        cmd.env("KLAW_RUST_ROOT", &self.rust_root)
            .env("TMPDIR", &self.tmp)
            .env_remove("KLAW_CACHE_DIR")
            .env_remove("KLAW_GPU_MODE")
            .env_remove("KLAW_GPU_REMOTE_URL")
            .env_remove("KLAW_KIWI_LIB")
            .env_remove("KLAW_KIWI_MODEL")
            .arg("full")
            .arg("--snap")
            .arg(snap)
            .arg("--out")
            .arg(out)
            .arg("--date")
            .arg("20261219")
            .arg("--docs")
            .arg("prec")
            .arg("--no-sem")
            .arg("--no-lean");
        for a in extra {
            cmd.arg(a);
        }
        let o = cmd.output().expect("spawn klaw-build full");
        o.status.code().unwrap_or(1)
    }

    fn run_slice(&self, base: &Path, target: &str, out: &Path, extra: &[&str]) -> i32 {
        let bin = klaw_build_bin();
        let mut cmd = Command::new(bin);
        cmd.env("KLAW_RUST_ROOT", &self.rust_root)
            .env("TMPDIR", &self.tmp)
            .env_remove("KLAW_CACHE_DIR")
            .env_remove("KLAW_GPU_MODE")
            .env_remove("KLAW_GPU_REMOTE_URL")
            .env_remove("KLAW_KIWI_LIB")
            .env_remove("KLAW_KIWI_MODEL")
            .arg("slice")
            .arg("--base")
            .arg(base)
            .arg("--target")
            .arg(target)
            .arg("--out")
            .arg(out)
            .arg("--no-sem")
            .arg("--no-lean");
        for a in extra {
            cmd.arg(a);
        }
        let o = cmd.output().expect("spawn klaw-build slice");
        o.status.code().unwrap_or(1)
    }
}

fn read_json_file(p: &Path) -> serde_json::Value {
    serde_json::from_str(&fs::read_to_string(p).unwrap_or_else(|e| panic!("{}: {e}", p.display())))
        .unwrap()
}

fn steps_of(out: &Path) -> (String, Vec<String>) {
    let st = read_json_file(&out.join("build_status.json"));
    let names = st["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| format!("{}:{}", s["name"].as_str().unwrap(), s["rc"]))
        .collect();
    (st["result"].as_str().unwrap().to_string(), names)
}

fn prec_law_articles(out: &Path) -> serde_json::Value {
    let sum = read_json_file(&out.join("prec").join("summary.json"));
    sum["law_articles"].clone()
}

fn state_prec_tag(build_dir: &Path) -> Option<String> {
    let st = read_json_file(&build_dir.join("state.json"));
    st["args_sig"]
        .as_array()
        .unwrap()
        .iter()
        .skip(10)
        .filter_map(|v| v.as_str())
        .find_map(|s| s.strip_prefix("prec:").map(str::to_string))
}

#[test]
fn inv10_1181_validnb2_prec_doc_corpus_merges_snapshot_and_nts_sources() {
    let h = Harness::new("validnb2_e2e");

    // (1) Positive control: `prec/body` + valid `--nts-prec` -> both sources enter the prec corpus.
    let snap1 = h.snap("snap_body", &[("P0001.xml", PREC_XML)], &[]);
    let out1 = h.dir.join("out_body");
    assert_eq!(
        h.run_full(&snap1, &out1, &["--nts-prec", h.nts.to_str().unwrap()]),
        0
    );
    let (res1, steps1) = steps_of(&out1);
    assert_eq!(res1, "ok");
    assert!(steps1.contains(&"prec:0".to_string()), "steps={steps1:?}");
    let arts1 = prec_law_articles(&out1);
    assert_eq!(
        arts1["009903"], 1,
        "snapshot prec/body doc missing: {arts1}"
    );
    assert_eq!(arts1["009901"], 1, "--nts-prec doc missing: {arts1}");

    // Negative control: without `--nts-prec` the same snapshot only has the snapshot doc.
    let out1b = h.dir.join("out_body_no_nts");
    assert_eq!(h.run_full(&snap1, &out1b, &[]), 0);
    let arts1b = prec_law_articles(&out1b);
    assert_eq!(arts1b["009903"], 1);
    assert!(arts1b.get("009901").is_none(), "arts={arts1b}");

    // (2) Positive: no `prec/body` (and an empty `prec/body`) + valid `--nts-prec` -> prec stage is
    //     created and the nts XML is parsed instead of silently dropped.
    let snap2 = h.snap("snap_nobody", &[], &[]);
    let out2 = h.dir.join("out_adopt");
    assert_eq!(
        h.run_full(&snap2, &out2, &["--nts-prec", h.nts.to_str().unwrap()]),
        0
    );
    let (res2, steps2) = steps_of(&out2);
    assert_eq!(res2, "ok");
    assert!(
        steps2.contains(&"prec:0".to_string()),
        "explicit --nts-prec must create the prec stage: steps={steps2:?}"
    );
    let arts2 = prec_law_articles(&out2);
    assert_eq!(
        arts2["009901"], 1,
        "adopted --nts-prec doc missing: {arts2}"
    );

    fs::create_dir_all(snap2.join("prec").join("body")).unwrap();
    let out2b = h.dir.join("out_adopt_empty");
    assert_eq!(
        h.run_full(&snap2, &out2b, &["--nts-prec", h.nts.to_str().unwrap()]),
        0
    );
    let (_, steps2b) = steps_of(&out2b);
    assert!(steps2b.contains(&"prec:0".to_string()), "steps={steps2b:?}");
    assert_eq!(prec_law_articles(&out2b)["009901"], 1);

    // (3) Positive: `prec/list` fallback + valid `--nts-prec` -> nts dir still joins the corpus.
    let snap3 = h.snap("snap_list", &[], &[("L0001.xml", LIST_XML)]);
    let out3 = h.dir.join("out_list");
    assert_eq!(
        h.run_full(&snap3, &out3, &["--nts-prec", h.nts.to_str().unwrap()]),
        0
    );
    let (res3, steps3) = steps_of(&out3);
    assert_eq!(res3, "ok");
    assert!(steps3.contains(&"prec:0".to_string()), "steps={steps3:?}");
    let arts3 = prec_law_articles(&out3);
    assert_eq!(arts3["009902"], 1, "prec/list doc missing: {arts3}");
    assert_eq!(
        arts3["009901"], 1,
        "prec/list fallback must not drop explicit --nts-prec: {arts3}"
    );

    // (4) Negative control: no snapshot prec source and no `--nts-prec` -> no prec stage at all.
    let snap4 = h.snap("snap_none", &[], &[]);
    let out4 = h.dir.join("out_skip");
    assert_eq!(h.run_full(&snap4, &out4, &[]), 0);
    let (res4, steps4) = steps_of(&out4);
    assert_eq!(res4, "ok");
    assert!(
        !steps4.iter().any(|s| s.starts_with("prec:")),
        "prec must stay optional without --nts-prec: steps={steps4:?}"
    );

    // (5) Negative-to-fail: a missing explicit `--nts-prec` still fails closed before any step.
    let out5 = h.dir.join("out_missing");
    let missing = h.dir.join("nts_missing");
    assert_eq!(
        h.run_full(
            &snap1,
            &out5,
            &["--prec", "--nts-prec", missing.to_str().unwrap()]
        ),
        1
    );
    let (res5, steps5) = steps_of(&out5);
    assert_eq!(res5, "failed");
    assert!(steps5.is_empty(), "steps={steps5:?}");

    let _ = fs::remove_dir_all(&h.dir);
}

#[test]
fn inv10_1181_validnb_cand1_full_prec_forwards_to_law_ordin_and_ordin_shards() {
    let h = Harness::new("validnb_cand1_full_prec_e2e");

    let nts_multi = h.dir.join("nts_prec_ordin");
    fs::create_dir_all(&nts_multi).unwrap();
    fs::write(nts_multi.join("N0001.xml"), PREC_ORDIN_SEOUL_XML).unwrap();
    fs::write(nts_multi.join("N2002.xml"), PREC_ORDIN_BUSAN_XML).unwrap();
    let nts_s = nts_multi.to_str().unwrap();

    let snap = h.snap_with_ordin(
        "snap_full_prec",
        &[
            ("201181.xml", ORDIN_SEOUL_XML),
            ("201182.xml", ORDIN_BUSAN_XML),
        ],
        &[("P0001.xml", PREC_XML)],
        &[],
    );
    let expected_prec = format!("{},{nts_s}", snap.join("prec").join("body").display());

    // (1) Positive A (unsharded): `full --prec --nts-prec` forwards `--prec <snap/prec/body>,<nts>`
    //     to both `law` and unsharded `ordin` tasks.
    let out_unsharded = h.dir.join("out_unsharded_prec");
    assert_eq!(
        h.run_full(&snap, &out_unsharded, &["--prec", "--nts-prec", nts_s]),
        0
    );
    let (res_u, steps_u) = steps_of(&out_unsharded);
    assert_eq!(res_u, "ok");
    assert!(steps_u.contains(&"law:0".to_string()), "steps={steps_u:?}");
    assert!(
        steps_u.contains(&"ordin:0".to_string()),
        "steps={steps_u:?}"
    );
    assert_eq!(
        state_prec_tag(&out_unsharded.join("law")).as_deref(),
        Some(expected_prec.as_str())
    );
    assert_eq!(
        state_prec_tag(&out_unsharded.join("ordin")).as_deref(),
        Some(expected_prec.as_str())
    );
    let law_sum = read_json_file(&out_unsharded.join("law").join("summary.json"));
    assert_eq!(law_sum["prec_seen"], 3, "law summary={law_sum}");
    assert_eq!(law_sum["prec_faults"], 1, "law summary={law_sum}");
    assert_eq!(law_sum["faults"]["M/ultraViresInForce"], 1);
    let ord_sum = read_json_file(&out_unsharded.join("ordin").join("summary.json"));
    assert_eq!(ord_sum["prec_seen"], 3, "ordin summary={ord_sum}");
    assert_eq!(ord_sum["prec_faults"], 2, "ordin summary={ord_sum}");
    assert_eq!(ord_sum["faults"]["M/ultraViresInForce"], 2);

    // (2) Positive B (sharded `--ordin-shard-max 1`): `full --prec --nts-prec` forwards `--prec`
    //     to every `ordin_pXX` shard task, and `ordin_merge` preserves `.max()` on `prec_seen` (3)
    //     while summing `prec_faults` (1 + 1 = 2, INV-02).
    let out_sharded = h.dir.join("out_sharded_prec");
    assert_eq!(
        h.run_full(
            &snap,
            &out_sharded,
            &["--prec", "--nts-prec", nts_s, "--ordin-shard-max", "1"]
        ),
        0
    );
    let (res_s, steps_s) = steps_of(&out_sharded);
    assert_eq!(res_s, "ok");
    for expected_step in ["law:0", "ordin_p00:0", "ordin_p01:0", "ordin_merge:0"] {
        assert!(
            steps_s.contains(&expected_step.to_string()),
            "missing {expected_step} in steps={steps_s:?}"
        );
    }
    for sub in [
        out_sharded.join("law"),
        out_sharded.join("ordin").join("p00"),
        out_sharded.join("ordin").join("p01"),
    ] {
        assert_eq!(
            state_prec_tag(&sub).as_deref(),
            Some(expected_prec.as_str()),
            "missing prec tag in {}",
            sub.display()
        );
    }
    let p00_sum = read_json_file(&out_sharded.join("ordin").join("p00").join("summary.json"));
    let p01_sum = read_json_file(&out_sharded.join("ordin").join("p01").join("summary.json"));
    assert_eq!(p00_sum["prec_seen"], 3, "p00={p00_sum}");
    assert_eq!(p01_sum["prec_seen"], 3, "p01={p01_sum}");
    assert_eq!(p00_sum["prec_faults"], 1, "p00={p00_sum}");
    assert_eq!(p01_sum["prec_faults"], 1, "p01={p01_sum}");
    let merged_ord_sum = read_json_file(&out_sharded.join("ordin").join("summary.json"));
    assert_eq!(
        merged_ord_sum["prec_seen"], 3,
        "sharded ordin_merge must take max prec_seen (not 2*3): {merged_ord_sum}"
    );
    assert_eq!(
        merged_ord_sum["prec_faults"], 2,
        "sharded ordin_merge must sum target prec_faults (1+1): {merged_ord_sum}"
    );

    // (3) Negative control: without `--prec`, even when `prec/body` and `--nts-prec` are present,
    //     `prec` doc parsing still runs, MUST NOT forward `--prec` to `law` / `ordin` / `ordin_pXX`.
    let out_unsharded_noprec = h.dir.join("out_unsharded_noprec");
    assert_eq!(
        h.run_full(&snap, &out_unsharded_noprec, &["--nts-prec", nts_s]),
        0
    );
    let (res_un, steps_un) = steps_of(&out_unsharded_noprec);
    assert_eq!(res_un, "ok");
    assert!(
        steps_un.contains(&"prec:0".to_string()),
        "steps={steps_un:?}"
    );
    for sub in [
        out_unsharded_noprec.join("law"),
        out_unsharded_noprec.join("ordin"),
    ] {
        assert_eq!(state_prec_tag(&sub), None, "unexpected prec tag in {sub:?}");
        let s = read_json_file(&sub.join("summary.json"));
        assert!(s.get("prec_seen").is_none(), "unexpected prec_seen in {s}");
        assert!(
            s.get("prec_faults").is_none(),
            "unexpected prec_faults in {s}"
        );
        assert_eq!(s["faults_total"], 0, "unexpected faults in {s}");
    }

    let out_noprec = h.dir.join("out_sharded_noprec");
    assert_eq!(
        h.run_full(
            &snap,
            &out_noprec,
            &["--nts-prec", nts_s, "--ordin-shard-max", "1"]
        ),
        0
    );
    let (res_n, steps_n) = steps_of(&out_noprec);
    assert_eq!(res_n, "ok");
    assert!(
        steps_n.contains(&"prec_merge:0".to_string()),
        "steps={steps_n:?}"
    );
    let doc_arts_n = prec_law_articles(&out_noprec);
    assert_eq!(doc_arts_n["009903"], 1, "doc_arts={doc_arts_n}");
    assert_eq!(doc_arts_n["009901"], 1, "doc_arts={doc_arts_n}");
    assert_eq!(doc_arts_n["009904"], 1, "doc_arts={doc_arts_n}");
    for sub in [
        out_noprec.join("law"),
        out_noprec.join("ordin").join("p00"),
        out_noprec.join("ordin").join("p01"),
    ] {
        assert_eq!(state_prec_tag(&sub), None, "unexpected prec tag in {sub:?}");
        let s = read_json_file(&sub.join("summary.json"));
        assert!(s.get("prec_seen").is_none(), "unexpected prec_seen in {s}");
        assert!(
            s.get("prec_faults").is_none(),
            "unexpected prec_faults in {s}"
        );
        assert_eq!(s["faults_total"], 0, "unexpected faults in {s}");
    }
    let merged_noprec = read_json_file(&out_noprec.join("ordin").join("summary.json"));
    assert!(merged_noprec.get("prec_seen").is_none());
    assert!(merged_noprec.get("prec_faults").is_none());
    assert_eq!(merged_noprec["faults_total"], 0);

    let _ = fs::remove_dir_all(&h.dir);
}

#[test]
fn inv10_1181_validnb_cand2_slice_forwards_prec_to_child_and_records_status() {
    let h = Harness::new("validnb_cand2_slice_prec_e2e");

    let nts_multi = h.dir.join("nts_slice");
    fs::create_dir_all(&nts_multi).unwrap();
    fs::write(nts_multi.join("N0001.xml"), PREC_ORDIN_SEOUL_XML).unwrap();
    fs::write(nts_multi.join("N2002.xml"), PREC_ORDIN_BUSAN_XML).unwrap();
    let nts_s = nts_multi.to_str().unwrap();

    let snap = h.snap_with_ordin(
        "snap_for_slice",
        &[
            ("201181.xml", ORDIN_SEOUL_XML),
            ("201182.xml", ORDIN_BUSAN_XML),
        ],
        &[("P0001.xml", PREC_XML)],
        &[],
    );
    let expected_prec = format!("{},{nts_s}", snap.join("prec").join("body").display());

    let base_with_prec = h.dir.join("base_full_with_prec");
    assert_eq!(
        h.run_full(
            &snap,
            &base_with_prec,
            &["--prec", "--nts-prec", nts_s, "--ordin-shard-max", "1"]
        ),
        0
    );

    // (1) Positive A (`--base <full_with_prec>/law`): `slice::run_slice` forwards `--prec` to
    //     child `klaw-build all` and records `"prec"` in `slice/build_status.json`.
    let slice_law_out = h.dir.join("slice_law_with_prec");
    assert_eq!(
        h.run_slice(&base_with_prec.join("law"), "001181", &slice_law_out, &[]),
        0
    );
    let slice_law_status = read_json_file(&slice_law_out.join("build_status.json"));
    assert_eq!(slice_law_status["mode"], "slice");
    assert_eq!(slice_law_status["result"], "ok");
    assert_eq!(
        slice_law_status["prec"].as_str(),
        Some(expected_prec.as_str()),
        "slice build_status.json must record base_prec: {slice_law_status}"
    );
    assert_eq!(
        state_prec_tag(&slice_law_out.join("build")).as_deref(),
        Some(expected_prec.as_str()),
        "child klaw-build all must receive --prec from slice::run_slice"
    );
    let slice_law_sum = read_json_file(&slice_law_out.join("build").join("summary.json"));
    assert_eq!(
        slice_law_sum["prec_seen"], 3,
        "slice child summary={slice_law_sum}"
    );
    assert_eq!(
        slice_law_sum["prec_faults"], 1,
        "slice child summary={slice_law_sum}"
    );
    assert_eq!(slice_law_sum["faults"]["M/ultraViresInForce"], 1);

    // (2) Positive B (sharded `--base <full_with_prec>/ordin` targeting `201182`):
    let slice_ord_out = h.dir.join("slice_ordin_with_prec");
    assert_eq!(
        h.run_slice(&base_with_prec.join("ordin"), "201182", &slice_ord_out, &[]),
        0
    );
    let slice_ord_status = read_json_file(&slice_ord_out.join("build_status.json"));
    assert_eq!(slice_ord_status["result"], "ok");
    assert_eq!(
        slice_ord_status["prec"].as_str(),
        Some(expected_prec.as_str())
    );
    let slice_ord_sum = read_json_file(&slice_ord_out.join("build").join("summary.json"));
    assert_eq!(slice_ord_sum["prec_seen"], 3);
    assert_eq!(slice_ord_sum["prec_faults"], 1);

    // (3) Negative control (`--base <full_without_prec>/law`): `slice::run_slice` keeps
    //     `"prec": ""` in `build_status.json` and does NOT pass `--prec` to child `all`.
    let base_no_prec = h.dir.join("base_full_no_prec");
    assert_eq!(
        h.run_full(
            &snap,
            &base_no_prec,
            &["--nts-prec", nts_s, "--ordin-shard-max", "1"]
        ),
        0
    );
    let slice_noprec_out = h.dir.join("slice_law_no_prec");
    assert_eq!(
        h.run_slice(&base_no_prec.join("law"), "001181", &slice_noprec_out, &[]),
        0
    );
    let slice_noprec_status = read_json_file(&slice_noprec_out.join("build_status.json"));
    assert_eq!(slice_noprec_status["result"], "ok");
    assert_eq!(slice_noprec_status["prec"], "");
    assert_eq!(state_prec_tag(&slice_noprec_out.join("build")), None);
    let slice_noprec_sum = read_json_file(&slice_noprec_out.join("build").join("summary.json"));
    assert!(slice_noprec_sum.get("prec_seen").is_none());
    assert!(slice_noprec_sum.get("prec_faults").is_none());
    assert_eq!(slice_noprec_sum["faults_total"], 0);

    // (4) Negative-to-fail: mismatched `prec` across ordinance shards fails closed (`rc=1`).
    let bad_sharded = h.dir.join("mismatched_sharded_ordin");
    fs::create_dir_all(bad_sharded.join("p00")).unwrap();
    fs::create_dir_all(bad_sharded.join("p01")).unwrap();
    fs::copy(
        base_with_prec.join("ordin").join("p00").join("state.json"),
        bad_sharded.join("p00").join("state.json"),
    )
    .unwrap();
    fs::copy(
        base_no_prec.join("ordin").join("p01").join("state.json"),
        bad_sharded.join("p01").join("state.json"),
    )
    .unwrap();
    let slice_mismatch_out = h.dir.join("slice_mismatch_out");
    assert_eq!(
        h.run_slice(&bad_sharded, "201181", &slice_mismatch_out, &[]),
        1
    );

    let _ = fs::remove_dir_all(&h.dir);
}

//! Issue #1181 / validNB-2 regression coverage: an explicit `--nts-prec` directory must join
//! the `prec` document corpus of `klaw-build full` (INV-05), even when the snapshot has no
//! `prec/body` XML, and even when `prec/list` fallback is used. Runs the real `klaw-build`
//! binary against a mock toolchain that reports distinct law ids per source directory.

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
    panic!("klaw-build binary not found (run `cargo test -p klaw-build` so the bin target is built)");
}

fn mk_temp_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("klaw_1181_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

const LAW_XML: &str = r#"<법령><기본정보><법령ID>001181</법령ID><법령명_한글>위임입법시험법 시행령</법령명_한글><법종구분>대통령령</법종구분><시행일자>20260101</시행일자><공포일자>20251201</공포일자></기본정보><조문><조문단위><조문번호>1</조문번호><조문여부>조문</조문여부><조문제목>목적</조문제목><조문내용>제1조(목적) 이 영은 위임 범위를 정한다.</조문내용></조문단위></조문></법령>"#;
const PREC_XML: &str = r#"<PrecService><판례정보일련번호>1</판례정보일련번호><사건번호>2025두1181</사건번호><선고일자>20250701</선고일자><법원명>대법원</법원명><판결요지>위임입법시험법 시행령 제1조는 위임범위를 일탈하여 무효이다.</판결요지></PrecService>"#;
const LIST_XML: &str =
    r#"<PrecSearch><판례정보일련번호>2</판례정보일련번호></PrecSearch>"#;

const MOCK_SRC: &str = r####"
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

fn arg_val(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn main() {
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
            let lst = arg_val(&args, "--list").unwrap();
            let txt = fs::read_to_string(&lst).unwrap();
            for fpath in txt.lines().filter(|l| !l.is_empty()) {
                let raw = fs::read(fpath).unwrap();
                let h = format!("{:016x}{:016x}{:016x}{:016x}", fnv1a64(&raw), raw.len(), fnv1a64(fpath.as_bytes()), 0x1181u64);
                let bname = Path::new(fpath).file_name().and_then(|s| s.to_str()).unwrap_or("0.xml");
                let (id, name, kind) = if bname.starts_with("201181") {
                    ("201181", "서울특별시 위임시험조례", "조례")
                } else if bname.starts_with("N") {
                    ("009901", "대법원위임무효판례", "판례")
                } else if bname.starts_with("L") {
                    ("009902", "판례목록조회", "판례")
                } else if bname.starts_with("P") {
                    ("009903", "스냅샷판례", "판례")
                } else {
                    ("001181", "위임입법시험법 시행령", "대통령령")
                };
                println!(
                    "{{\"file\":{fpath:?},\"err\":null,\"law\":{{\"file\":{bname:?},\"sha256\":{h:?},\"id\":{id:?},\"name\":{name:?},\"kind\":{kind:?},\"effective\":\"20260101\",\"prom_date\":\"20251201\",\"org\":\"법제처\",\"articles\":[{{\"no\":1000,\"code\":1000,\"title\":\"목적\",\"effective\":\"20260101\",\"text\":\"제1조 테스트.\",\"paras\":[]}}],\"amendment\":\"\",\"roundtrip_checked\":1,\"roundtrip_ok\":1,\"structure\":\"law\",\"eff_clause\":null,\"addendum\":\"\",\"addendum_date\":\"\",\"base_date\":\"20251201\",\"annex_known\":true,\"annexes\":[],\"expiry\":{{\"targets\":[],\"skipped\":[]}}}}}}"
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
                                prec_faults += 1;
                                let tag = if txt.contains("AMENDED_AFTER") {
                                    "ultraViresAmendedAfter"
                                } else {
                                    "ultraViresInForce"
                                };
                                fault_lines.push_str(&format!(
                                    "{{\"grade\":\"M\",\"kind\":\"{tag}\",\"law_id\":\"001181\",\"law_name\":\"위임입법시험법 시행령\",\"art\":1000,\"ruling\":\"위임일탈무효\",\"case_no\":\"2025두1181\"}}\n"
                                ));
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
            let stats = format!(
                "{{\"laws\":1,\"refs\":0,\"refs_ok\":0,\"refs_external\":0,\"refs_fault\":0,\"refs_unverifiable\":0,\"refs_ambig\":0,\"junyong\":0,\"check_faults\":{prec_faults},\"detc_seen\":{detc_seen},\"detc_faults\":0,\"detc_unreadable\":0,\"detc_skipped\":0,\"prec_seen\":{prec_seen},\"prec_faults\":{prec_faults},\"prec_unreadable\":0,\"prec_skipped\":0,\"detc_dup_dirs\":0,\"prec_dup_dirs\":0,\"deleg\":{{\"rows\":0}}}}\n"
            );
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
        let snap = self.dir.join(name);
        let law_dir = snap.join("law").join("body");
        fs::create_dir_all(&law_dir).unwrap();
        fs::copy(&self.law_xml, law_dir.join("001181.xml")).unwrap();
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
}

fn steps_of(out: &Path) -> (String, Vec<String>) {
    let st: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out.join("build_status.json")).unwrap()).unwrap();
    let names = st["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| format!("{}:{}", s["name"].as_str().unwrap(), s["rc"]))
        .collect();
    (st["result"].as_str().unwrap().to_string(), names)
}

fn prec_law_articles(out: &Path) -> serde_json::Value {
    let sum: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out.join("prec").join("summary.json")).unwrap())
            .unwrap();
    sum["law_articles"].clone()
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
    assert_eq!(arts1["009903"], 1, "snapshot prec/body doc missing: {arts1}");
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
    assert_eq!(arts2["009901"], 1, "adopted --nts-prec doc missing: {arts2}");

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

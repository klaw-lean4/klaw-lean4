use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn mk_temp_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!(
        "klaw_issue1146_{tag}_{}_{n}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

const MOCK_GPU_PIPELINE_RS: &str = r###"
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

fn arg_val(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn append_log(log_path: &str, line: &str) {
    if log_path.is_empty() {
        return;
    }
    if let Some(p) = Path::new(log_path).parent() {
        let _ = fs::create_dir_all(p);
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(log_path) {
        let _ = writeln!(f, "{line}");
    }
}

fn main() {
    let exe = env::current_exe().unwrap();
    let stem = exe
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .to_string();
    let args: Vec<String> = env::args().skip(1).collect();
    let sidecar = fs::read_to_string(format!("{}.cfg", exe.display())).unwrap_or_default();
    let mut cfg_lines = sidecar.lines();
    let mode = cfg_lines.next().unwrap_or("ok");
    let env_log = cfg_lines.next().unwrap_or("");

    if args.first().map(String::as_str) == Some("--cache-sig") {
        println!(
            "{{\"bin\":\"{stem}\",\"schema\":1,\"code_sem_hash\":\"{stem}_v1\",\"sub_hashes\":{{}},\"data_hashes\":{{}}}}"
        );
        return;
    }

    let sub = args.first().map(String::as_str).unwrap_or("");
    let rem_env = env::var("KLAW_GPU_REMOTE_URL").unwrap_or_else(|_| "<unset>".into());
    let gpu_env = env::var("KLAW_GPU").unwrap_or_else(|_| "<unset>".into());
    let be_env = env::var("KLAW_GPU_BACKEND").unwrap_or_else(|_| "<unset>".into());

    match stem.as_str() {
        "klaw-gpu" => {
            append_log(
                env_log,
                &format!("klaw-gpu|sub={sub}|gpu={gpu_env}|be={be_env}|remote={rem_env}"),
            );
            if sub == "worker" {
                if mode == "fail_worker" {
                    eprintln!("CUDA driver initialization failed: stub error 999");
                    std::process::exit(1);
                }
                let mut hdr = [0u8; 9];
                if std::io::stdin().read_exact(&mut hdr).is_ok() {
                    assert_eq!(&hdr[0..4], b"KGW1");
                    let op = hdr[4];
                    let plen = u32::from_le_bytes([hdr[5], hdr[6], hdr[7], hdr[8]]) as usize;
                    if plen > 0 {
                        let mut body = vec![0u8; plen];
                        let _ = std::io::stdin().read_exact(&mut body);
                    }
                    assert_eq!(op, 4, "expected OP_RELEASE (4)");
                    let mut resp = Vec::with_capacity(10);
                    resp.extend_from_slice(b"KGR1");
                    resp.push(0u8);
                    resp.extend_from_slice(&1u32.to_le_bytes());
                    resp.push(0u8);
                    std::io::stdout().write_all(&resp).unwrap();
                    std::io::stdout().flush().unwrap();
                }
            }
        }
        "klaw-xml" => {
            let lst = PathBuf::from(arg_val(&args, "--list").unwrap());
            let txt = fs::read_to_string(&lst).unwrap();
            for fpath in txt.lines().filter(|l| !l.is_empty()) {
                let bname = Path::new(fpath)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("law1.xml");
                let id_stem = Path::new(bname)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("0001");
                println!(
                    "{{\"file\":{fpath:?},\"err\":null,\"law\":{{\"file\":{bname:?},\"sha256\":\"1111111111111111111111111111111111111111111111111111111111111111\",\"id\":{id_stem:?},\"name\":{id_stem:?},\"kind\":\"법률\",\"effective\":\"20260101\",\"prom_date\":\"20251201\",\"org\":\"법제처\",\"articles\":[{{\"no\":1000,\"code\":1000,\"title\":\"목적\",\"effective\":\"20260101\",\"text\":\"제1조 테스트 조문.\",\"paras\":[]}}],\"amendment\":\"\",\"roundtrip_checked\":1,\"roundtrip_ok\":1,\"structure\":\"law\",\"eff_clause\":null,\"addendum\":\"\",\"addendum_date\":\"\",\"base_date\":\"20251201\",\"annex_known\":true,\"annexes\":[],\"expiry\":{{\"targets\":[],\"skipped\":[]}}}}}}"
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
            fs::write(arg_val(&args, "--faults-out").unwrap(), b"").unwrap();
            fs::write(arg_val(&args, "--refs-out").unwrap(), b"").unwrap();
            fs::write(
                arg_val(&args, "--stats-out").unwrap(),
                br#"{"refs":0,"refs_ok":0,"refs_external":0,"refs_fault":0,"refs_unverifiable":0,"refs_ambig":0,"junyong":0,"check_faults":0,"deleg":0}"#,
            )
            .unwrap();
        }
        "klaw-emit" => {
            let out_d = PathBuf::from(arg_val(&args, "--out").unwrap());
            fs::create_dir_all(&out_d).unwrap();
            if sub == "laws" || sub.is_empty() || args.iter().any(|a| a == "--laws") {
                println!("[]");
            } else {
                println!("{{}}");
            }
        }
        "klaw-tables" => {
            if sub == "kdeleg-ordin" {
                let out_f = PathBuf::from(arg_val(&args, "--out").unwrap());
                if let Some(p) = out_f.parent() {
                    fs::create_dir_all(p).unwrap();
                }
                fs::write(&out_f, b"").unwrap();
                return;
            }
            let out_d = PathBuf::from(arg_val(&args, "--out").unwrap());
            fs::create_dir_all(&out_d).unwrap();
            for f in [
                "brackets.jsonl",
                "equiv.jsonl",
                "surcharges.jsonl",
                "amend_impact.jsonl",
                "quorum.jsonl",
                "deleg.jsonl",
                "mirrors.jsonl",
                "limitation.jsonl",
                "hours.jsonl",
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
        "klaw-sem" => {
            append_log(
                env_log,
                &format!("klaw-sem|sub={sub}|gpu={gpu_env}|be={be_env}|remote={rem_env}"),
            );
            let out_d = PathBuf::from(arg_val(&args, "--out").unwrap());
            fs::create_dir_all(out_d.join("shards")).unwrap();
            fs::write(arg_val(&args, "--chains-out").unwrap(), b"[]").unwrap();
            fs::write(arg_val(&args, "--typing").unwrap(), b"").unwrap();
            fs::write(arg_val(&args, "--penalty").unwrap(), b"").unwrap();
            fs::write(
                arg_val(&args, "--penalty-stats").unwrap(),
                br#"{"penalty_refs":0,"held_failed":0,"out_of_scope":0,"no_target":0}"#,
            )
            .unwrap();
            fs::write(
                arg_val(&args, "--coverage").unwrap(),
                br#"{"units":10,"parsed":10,"coverage":1.0,"ambiguous":0,"np_layer":false,"by_unit":{},"fail_reason":{}}"#,
            )
            .unwrap();
            if mode == "fallback" {
                eprintln!("klaw-sem: {{\"routine_stats\":true}}");
                eprintln!("klaw-gpu remote: connect timeout; local fallback for 60s");
                fs::write(
                    arg_val(&args, "--report").unwrap(),
                    br#"{"laws":1,"cached":0,"errors":0,"junyong_moved":0,"gpu":{"backend":"cpu","prewarm_batches":1,"prewarm_sentences":10,"earley_gpu_executed":0,"dag_cache_hits":0}}"#,
                )
                .unwrap();
            } else {
                fs::write(
                    arg_val(&args, "--report").unwrap(),
                    br#"{"laws":1,"cached":0,"errors":0,"junyong_moved":0,"gpu":{"backend":"cuda","prewarm_batches":3,"prewarm_sentences":42,"earley_gpu_executed":39,"dag_cache_hits":11}}"#,
                )
                .unwrap();
            }
        }
        "klaw-norm" => {
            append_log(
                env_log,
                &format!("klaw-norm|sub={sub}|gpu={gpu_env}|be={be_env}|remote={rem_env}"),
            );
            let nd = PathBuf::from(arg_val(&args, "--out").unwrap());
            fs::create_dir_all(&nd).unwrap();
            for f in [
                "conflicts.jsonl",
                "resolved.jsonl",
                "quantity_conflicts.jsonl",
                "farkas_conflicts.jsonl",
                "definition_conflicts.jsonl",
                "conflict_groups.jsonl",
                "abstained.jsonl",
            ] {
                fs::write(nd.join(f), b"").unwrap();
            }
            fs::write(
                nd.join("check_stats.json"),
                br#"{"conflicts":0,"resolved":0,"abstained":0,"certs":0,"quantity_conflicts":0,"definition_conflicts":0,"farkas_conflicts":0,"conflict_groups":0,"capped_pairs":0,"sig_pairs":0,"max_group":0,"qual_order_ambiguous":0,"conflict_counts":{},"group_size":{}}"#,
            )
            .unwrap();
        }
        _ => {}
    }
}
"###;

struct MockHarness {
    dir: PathBuf,
    rust_root: PathBuf,
    snap: PathBuf,
    raw_law: PathBuf,
    env_log: PathBuf,
}

impl MockHarness {
    fn new(tag: &str) -> Self {
        let dir = mk_temp_dir(tag);
        let mock_src = dir.join("mock_gpu_pipeline.rs");
        fs::write(&mock_src, MOCK_GPU_PIPELINE_RS).unwrap();
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
        let base_bin = dir.join(format!("mock_gpu_base{}", std::env::consts::EXE_SUFFIX));
        let st = Command::new(&rustc)
            .args(["--edition=2021"])
            .arg(&mock_src)
            .arg("-o")
            .arg(&base_bin)
            .status()
            .expect("compile mock_gpu_pipeline");
        assert!(st.success(), "mock_gpu_pipeline compile failed");

        let rust_root = dir.join("rust_root");
        let rel_dir = rust_root.join("target").join("release");
        fs::create_dir_all(&rel_dir).unwrap();
        fs::create_dir_all(dir.join("lean").join("KLawC")).unwrap();
        fs::write(
            dir.join("lean").join("lean-toolchain"),
            "leanprover/lean4:v4.35.0\n",
        )
        .unwrap();

        let all_bins = [
            "klaw-xml",
            "klaw-resolve",
            "klaw-check",
            "klaw-emit",
            "klaw-tables",
            "klaw-num",
            "klaw-sem",
            "klaw-rec",
            "klaw-norm",
            "klaw-store",
            "klaw-g1-gate",
            "klaw-gpu",
        ];
        let env_log = dir.join("child_env.log");
        for &bname in &all_bins {
            let dst = rel_dir.join(format!("{bname}{}", std::env::consts::EXE_SUFFIX));
            fs::copy(&base_bin, &dst).unwrap();
            fs::write(
                format!("{}.cfg", dst.display()),
                format!("ok\n{}\n", env_log.display()),
            )
            .unwrap();
        }

        let snap = dir.join("snap_20261220");
        let raw_law = snap.join("law").join("body");
        fs::create_dir_all(&raw_law).unwrap();
        fs::write(
            raw_law.join("0001.xml"),
            "<법령><기본정보><법령ID>0001</법령ID></기본정보></법령>",
        )
        .unwrap();

        Self {
            dir,
            rust_root,
            snap,
            raw_law,
            env_log,
        }
    }

    fn set_mode(&self, bin_name: &str, mode: &str) {
        let dst = self
            .rust_root
            .join("target")
            .join("release")
            .join(format!("{bin_name}{}", std::env::consts::EXE_SUFFIX));
        fs::write(
            format!("{}.cfg", dst.display()),
            format!("{mode}\n{}\n", self.env_log.display()),
        )
        .unwrap();
    }

    fn clear_log(&self) {
        let _ = fs::remove_file(&self.env_log);
    }

    fn read_log(&self) -> String {
        fs::read_to_string(&self.env_log).unwrap_or_default()
    }
}

fn combined_out(o: &Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

#[test]
fn issue_1146_gpu_remote_requires_url_and_rejects_non_http_scheme_fast() {
    let h = MockHarness::new("failfast");
    let kb = env!("CARGO_BIN_EXE_klaw-build");

    // 1) `all --gpu remote` without URL -> exit 2 before creating --out
    let out_all = h.dir.join("out_remote_missing_all");
    let o1 = Command::new(kb)
        .env("KLAW_RUST_ROOT", &h.rust_root)
        .env_remove("KLAW_GPU_REMOTE_URL")
        .env_remove("KLAW_GPU")
        .args([
            "all",
            "--raw",
            &h.raw_law.to_string_lossy(),
            "--out",
            &out_all.to_string_lossy(),
            "--gpu",
            "remote",
            "--no-lean",
        ])
        .output()
        .unwrap();
    assert_eq!(o1.status.code(), Some(2), "all --gpu remote without URL must exit 2: {}", combined_out(&o1));
    assert!(!out_all.exists(), "out_dir must not be created on --gpu remote config error");
    assert!(combined_out(&o1).contains("KLAW_GPU_REMOTE_URL"));

    // 2) `full --gpu remote` without URL -> exit 2 before creating --out
    let out_full = h.dir.join("out_remote_missing_full");
    let o2 = Command::new(kb)
        .env("KLAW_RUST_ROOT", &h.rust_root)
        .env_remove("KLAW_GPU_REMOTE_URL")
        .env_remove("KLAW_GPU")
        .args([
            "full",
            "--snap",
            &h.snap.to_string_lossy(),
            "--out",
            &out_full.to_string_lossy(),
            "--gpu",
            "remote",
            "--law-only",
            "--no-lean",
        ])
        .output()
        .unwrap();
    assert_eq!(o2.status.code(), Some(2), "full --gpu remote without URL must exit 2: {}", combined_out(&o2));
    assert!(!out_full.exists());

    // 3) `slice --gpu remote` without URL -> exit 2 before touching filesystem
    let out_slice = h.dir.join("out_remote_missing_slice");
    let o3 = Command::new(kb)
        .env("KLAW_RUST_ROOT", &h.rust_root)
        .env_remove("KLAW_GPU_REMOTE_URL")
        .env_remove("KLAW_GPU")
        .args([
            "slice",
            "--base",
            &h.raw_law.to_string_lossy(),
            "--target",
            "0001",
            "--out",
            &out_slice.to_string_lossy(),
            "--gpu",
            "remote",
            "--no-lean",
        ])
        .output()
        .unwrap();
    assert_eq!(o3.status.code(), Some(2), "slice --gpu remote without URL must exit 2: {}", combined_out(&o3));
    assert!(!out_slice.exists());

    // 4) Malformed / non-http `--gpu-remote-url` -> exit 2 instead of silent ignore
    let out_bad = h.dir.join("out_bad_scheme");
    let o4 = Command::new(kb)
        .env("KLAW_RUST_ROOT", &h.rust_root)
        .env_remove("KLAW_GPU_REMOTE_URL")
        .args([
            "all",
            "--raw",
            &h.raw_law.to_string_lossy(),
            "--out",
            &out_bad.to_string_lossy(),
            "--gpu",
            "auto",
            "--gpu-remote-url",
            "https://127.0.0.1:18088",
            "--no-lean",
        ])
        .output()
        .unwrap();
    assert_eq!(o4.status.code(), Some(2), "https:// remote URL must be rejected: {}", combined_out(&o4));
    assert!(combined_out(&o4).contains("http://"));
}

#[test]
fn issue_1146_positive_active_gpu_logs_summary_propagates_remote_url_and_isolates_local_mode() {
    let h = MockHarness::new("pos");
    let kb = env!("CARGO_BIN_EXE_klaw-build");

    // A) Positive `full --gpu auto --gpu-remote-url http://127.0.0.1:18088/`
    h.clear_log();
    let out_full = h.dir.join("out_full_ok");
    let o = Command::new(kb)
        .env("KLAW_RUST_ROOT", &h.rust_root)
        .env_remove("KLAW_GPU_REMOTE_URL")
        .env_remove("KLAW_GPU")
        .args([
            "full",
            "--snap",
            &h.snap.to_string_lossy(),
            "--out",
            &out_full.to_string_lossy(),
            "--law-only",
            "--no-docs",
            "--no-trty",
            "--no-lean",
            "--date",
            "20261220",
            "--jobs",
            "1",
            "--gpu",
            "auto",
            "--gpu-remote-url",
            "http://127.0.0.1:18088/",
        ])
        .output()
        .unwrap();
    let log = combined_out(&o);
    assert!(o.status.success(), "klaw-build full --gpu auto failed:\n{log}");
    assert!(
        log.contains("[gpu] 설정(full): mode=auto, backend_env=auto,")
            && log.contains("remote=http://127.0.0.1:18088"),
        "missing full startup GPU summary line:\n{log}"
    );
    assert!(
        log.contains("[5 sem][gpu] mode=auto, backend=cuda, prewarm_batches=3, prewarm_sentences=42, earley_gpu_executed=39, dag_cache_hits=11, remote=http://127.0.0.1:18088"),
        "missing [5 sem][gpu] execution summary line:\n{log}"
    );
    assert!(
        !log.contains("[5 sem][gpu] 경고:") && !log.contains("[gpu] 경고:"),
        "unexpected GPU warning in healthy GPU run:\n{log}"
    );

    let full_status: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out_full.join("build_status.json")).unwrap())
            .unwrap();
    assert_eq!(full_status["gpu_mode"], "auto");
    assert_eq!(full_status["gpu_remote_url"], "http://127.0.0.1:18088");

    let law_stages: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(out_full.join("law").join("build_stages.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(law_stages["gpu_mode"], "auto");
    assert_eq!(law_stages["gpu_remote_url"], "http://127.0.0.1:18088");
    assert!(law_stages["gpu_worker_error"].is_null());
    assert_eq!(law_stages["gpu_sem"]["backend"], "cuda");
    assert_eq!(law_stages["gpu_sem"]["earley_gpu_executed"], 39);

    let child_env = h.read_log();
    assert!(
        child_env.contains("klaw-gpu|sub=worker|gpu=auto|be=auto|remote=http://127.0.0.1:18088"),
        "worker did not receive normalized remote URL:\n{child_env}"
    );
    assert!(
        child_env.contains("klaw-sem|sub=run|gpu=auto|be=auto|remote=http://127.0.0.1:18088"),
        "klaw-sem did not receive normalized remote URL:\n{child_env}"
    );

    // B) `--gpu local` must strip ambient KLAW_GPU_REMOTE_URL so local builds never leak to remote queue
    h.clear_log();
    let out_local = h.dir.join("out_local_isolated");
    let o_loc = Command::new(kb)
        .env("KLAW_RUST_ROOT", &h.rust_root)
        .env("KLAW_GPU_REMOTE_URL", "http://127.0.0.1:18088")
        .args([
            "all",
            "--raw",
            &h.raw_law.to_string_lossy(),
            "--out",
            &out_local.to_string_lossy(),
            "--date",
            "20261220",
            "--jobs",
            "1",
            "--no-lean",
            "--gpu",
            "local",
        ])
        .output()
        .unwrap();
    let loc_log = combined_out(&o_loc);
    assert!(o_loc.status.success(), "all --gpu local failed:\n{loc_log}");
    assert!(loc_log.contains("remote=off (--gpu local)"), "missing local remote-off marker:\n{loc_log}");
    let loc_env = h.read_log();
    assert!(
        loc_env.contains("klaw-sem|sub=run|gpu=local|be=auto|remote=<unset>"),
        "ambient KLAW_GPU_REMOTE_URL leaked into --gpu local child:\n{loc_env}"
    );
    let loc_stages: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out_local.join("build_stages.json")).unwrap())
            .unwrap();
    assert!(loc_stages["gpu_remote_url"].is_null());
}

#[test]
fn issue_1146_negative_surfaces_worker_failure_stderr_and_cpu_fallback_warnings() {
    let h = MockHarness::new("neg_fallback");
    h.set_mode("klaw-gpu", "fail_worker");
    h.set_mode("klaw-sem", "fallback");
    let kb = env!("CARGO_BIN_EXE_klaw-build");

    let out_fb = h.dir.join("out_fallback");
    let o = Command::new(kb)
        .env("KLAW_RUST_ROOT", &h.rust_root)
        .env_remove("KLAW_GPU_REMOTE_URL")
        .args([
            "all",
            "--raw",
            &h.raw_law.to_string_lossy(),
            "--out",
            &out_fb.to_string_lossy(),
            "--date",
            "20261220",
            "--jobs",
            "1",
            "--no-lean",
            "--gpu",
            "cuda",
        ])
        .output()
        .unwrap();
    let log = combined_out(&o);
    assert!(o.status.success(), "fallback build should still complete:\n{log}");
    assert!(
        log.contains("[gpu] 경고: klaw-gpu worker 기동/왕복 점검 실패")
            && log.contains("CUDA driver initialization failed: stub error 999"),
        "worker stderr failure was not surfaced in build log:\n{log}"
    );
    assert!(
        log.contains("[gpu][stderr] klaw-gpu remote: connect timeout; local fallback for 60s"),
        "remote fallback stderr diagnostic was not forwarded:\n{log}"
    );
    assert!(
        !log.contains("routine_stats"),
        "routine klaw-sem JSON stats line should not be forwarded as GPU warning:\n{log}"
    );
    assert!(
        log.contains("[5 sem][gpu] mode=cuda, backend=cpu, prewarm_batches=1, prewarm_sentences=10, earley_gpu_executed=0, dag_cache_hits=0, remote=off (KLAW_GPU_REMOTE_URL 미설정)"),
        "missing [5 sem][gpu] fallback summary line:\n{log}"
    );
    assert!(
        log.contains("[5 sem][gpu] 경고:")
            && log.contains("활성 GPU 모드(cuda)이나 실제 backend=cpu 로 폴백됨")
            && log.contains("earley_gpu_executed=0"),
        "missing [5 sem][gpu] explicit fallback warning:\n{log}"
    );

    let stages: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out_fb.join("build_stages.json")).unwrap())
            .unwrap();
    let werr = stages["gpu_worker_error"].as_str().unwrap_or("");
    assert!(
        werr.contains("CUDA driver initialization failed: stub error 999"),
        "build_stages.json gpu_worker_error missing worker stderr: {stages}"
    );
}

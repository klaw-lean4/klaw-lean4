use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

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
        // `target/<profile>/deps/issue1146_gpu_log-<hash>` -> `target/<profile>/klaw-build`
        if let Some(profile_dir) = cur.parent().and_then(|p| p.parent()) {
            let cand = profile_dir.join(&exe_name);
            if cand.is_file() {
                return cand;
            }
        }
    }
    panic!("klaw-build binary not found (run `cargo test --locked -p klaw-build --bins --tests` or build `--bin klaw-build` first)");
}

fn mk_temp_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("klaw_issue1146_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    let out = h.finalize();
    out.iter().map(|b| format!("{b:02x}")).collect()
}

struct MockRemoteWorkersServer {
    base_url: String,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl MockRemoteWorkersServer {
    fn start(workers_json_body: &'static str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock remote server");
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_c = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            while !stop_c.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ =
                            stream.set_read_timeout(Some(std::time::Duration::from_millis(500)));
                        let mut req = [0u8; 1024];
                        let _ = stream.read(&mut req);
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            workers_json_body.len(),
                            workers_json_body
                        );
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.flush();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            base_url: format!("http://127.0.0.1:{port}"),
            stop,
            handle: Some(handle),
        }
    }

    fn start_online_cuda() -> Self {
        Self::start(r#"{"nodes":[{"id":"w1","online":true,"gpu":true,"gpu_backend":"cuda"}]}"#)
    }

    fn start_no_online_gpu() -> Self {
        Self::start(r#"{"nodes":[{"id":"w0","online":true,"gpu":false}]}"#)
    }

    fn start_flip_on_marker(marker_path: PathBuf) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind flip mock remote server");
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_c = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            while !stop_c.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ =
                            stream.set_read_timeout(Some(std::time::Duration::from_millis(500)));
                        let mut req = [0u8; 1024];
                        let _ = stream.read(&mut req);
                        let body = if marker_path.is_file() {
                            r#"{"nodes":[{"id":"w1","online":false,"gpu":true,"gpu_backend":"cuda"}]}"#
                        } else {
                            r#"{"nodes":[{"id":"w1","online":true,"gpu":true,"gpu_backend":"cuda"}]}"#
                        };
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.flush();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            base_url: format!("http://127.0.0.1:{port}"),
            stop,
            handle: Some(handle),
        }
    }

    fn start_slow_drip() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind slow-drip mock server");
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_c = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            while !stop_c.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let stop_inner = Arc::clone(&stop_c);
                        std::thread::spawn(move || {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream
                                .set_read_timeout(Some(std::time::Duration::from_millis(500)));
                            let mut req = [0u8; 1024];
                            let _ = stream.read(&mut req);
                            let hdr = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 400\r\nConnection: close\r\n\r\n{\"nodes\":[";
                            if stream.write_all(hdr).is_err() {
                                return;
                            }
                            let _ = stream.flush();
                            for _ in 0..120 {
                                if stop_inner.load(Ordering::Relaxed) {
                                    break;
                                }
                                std::thread::sleep(std::time::Duration::from_millis(100));
                                if stream.write_all(b" ").is_err() {
                                    break;
                                }
                                let _ = stream.flush();
                            }
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            base_url: format!("http://127.0.0.1:{port}"),
            stop,
            handle: Some(handle),
        }
    }

    fn start_ipv6_only_online_cuda() -> Option<(Self, u16)> {
        let listener = TcpListener::bind("[::1]:0").ok()?;
        let port = listener.local_addr().ok()?.port();
        listener.set_nonblocking(true).ok()?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_c = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            let body = r#"{"nodes":[{"id":"w6","online":true,"gpu":true,"gpu_backend":"cuda"}]}"#;
            while !stop_c.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ =
                            stream.set_read_timeout(Some(std::time::Duration::from_millis(500)));
                        let mut req = [0u8; 1024];
                        let _ = stream.read(&mut req);
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.flush();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Some((
            Self {
                base_url: format!("http://localhost:{port}"),
                stop,
                handle: Some(handle),
            },
            port,
        ))
    }

    fn start_ipv4_only_localhost_online_cuda() -> Option<(Self, u16)> {
        let listener = TcpListener::bind("127.0.0.1:0").ok()?;
        let port = listener.local_addr().ok()?.port();
        listener.set_nonblocking(true).ok()?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_c = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            let body = r#"{"nodes":[{"id":"w4","online":true,"gpu":true,"gpu_backend":"cuda"}]}"#;
            while !stop_c.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ =
                            stream.set_read_timeout(Some(std::time::Duration::from_millis(500)));
                        let mut req = [0u8; 1024];
                        let _ = stream.read(&mut req);
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.flush();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Some((
            Self {
                base_url: format!("http://localhost:{port}"),
                stop,
                handle: Some(handle),
            },
            port,
        ))
    }
}

impl Drop for MockRemoteWorkersServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

const SAMPLE_LAW_XML: &str = r#"<법령>
  <기본정보>
    <법령ID>0001</법령ID>
    <법령명_한글>원격로그검증시험법</법령명_한글>
    <법종구분>법률</법종구분>
    <시행일자>20260101</시행일자>
    <공포일자>20251201</공포일자>
  </기본정보>
  <조문>
    <조문단위>
      <조문번호>1</조문번호>
      <조문여부>조문</조문여부>
      <조문제목>목적</조문제목>
      <조문내용>제1조(목적) 이 법은 테스트 조문을 규정함을 목적으로 한다.</조문내용>
    </조문단위>
  </조문>
</법령>
"#;

const MOCK_GPU_PIPELINE_RS: &str = r###"
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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

/// Pinned `ksem-front` (`gpu_client.rs:201-208`) and `klaw-norm` (`cert.rs`) spawn
/// `$KLAW_GPU_BIN worker` with `.stderr(Stdio::null())` and communicate strictly via
/// `KGW1`/`KGR1` binary frames over stdin/stdout.
fn drive_gpu_worker_like_ksem_front(gpu_env: &str, work_op: u8) {
    if gpu_env == "off" || gpu_env == "<unset>" {
        return;
    }
    let Ok(gbin) = env::var("KLAW_GPU_BIN") else {
        return;
    };
    if gbin.trim().is_empty() || !Path::new(gbin.trim()).is_file() {
        return;
    }
    let Ok(mut child) = Command::new(gbin.trim())
        .arg("worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return;
    };
    if let (Some(mut sin), Some(mut sout)) = (child.stdin.take(), child.stdout.take()) {
        let work_frame = [b'K', b'G', b'W', b'1', work_op, 0, 0, 0, 0];
        if sin.write_all(&work_frame).is_ok() && sin.flush().is_ok() {
            let mut resp = [0u8; 10];
            let _ = sout.read_exact(&mut resp);
        }
        let rel_frame = [b'K', b'G', b'W', b'1', 4u8, 0, 0, 0, 0];
        if sin.write_all(&rel_frame).is_ok() && sin.flush().is_ok() {
            let mut resp = [0u8; 10];
            let _ = sout.read_exact(&mut resp);
        }
    }
    let _ = child.wait();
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
    let xml_sha = cfg_lines
        .next()
        .unwrap_or("1111111111111111111111111111111111111111111111111111111111111111");
    let stop_url_file = cfg_lines.next().unwrap_or("");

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
                #[cfg(unix)]
                if let Ok(audit_out) = env::var("KLAW_TEST_AUDIT_SIDECAR_TMP") {
                    use std::os::unix::fs::{MetadataExt, PermissionsExt};
                    if let Ok(ents) = fs::read_dir(env::temp_dir()) {
                        for ent in ents.flatten() {
                            let p = ent.path();
                            let name = p
                                .file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or("");
                            if name.starts_with("klaw_gpu_worker_") {
                                if let Ok(dm) = fs::symlink_metadata(&p) {
                                    if dm.file_type().is_dir() {
                                        let fp = p.join("stderr.log");
                                        if let Ok(fm) = fs::symlink_metadata(&fp) {
                                            append_log(
                                                &audit_out,
                                                &format!(
                                                    "dir_is_dir={}|dir_mode={:o}|file_is_file={}|file_mode={:o}|nlink={}",
                                                    dm.file_type().is_dir(),
                                                    dm.permissions().mode() & 0o777,
                                                    fm.file_type().is_file(),
                                                    fm.permissions().mode() & 0o777,
                                                    fm.nlink()
                                                ),
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if mode == "fail_worker" {
                    eprintln!("CUDA driver initialization failed: stub error 999");
                    std::process::exit(1);
                }
                loop {
                    let mut hdr = [0u8; 9];
                    if std::io::stdin().read_exact(&mut hdr).is_err() {
                        break;
                    }
                    assert_eq!(&hdr[0..4], b"KGW1");
                    let op = hdr[4];
                    let plen = u32::from_le_bytes([hdr[5], hdr[6], hdr[7], hdr[8]]) as usize;
                    if plen > 0 {
                        let mut body = vec![0u8; plen];
                        let _ = std::io::stdin().read_exact(&mut body);
                    }
                    if op == 1 && mode == "worker_remote_fallback" {
                        // Exact `klaw-verify` `crates/klaw-gpu/src/remote.rs:51-53` diagnostic
                        // emitted ONLY on the worker's own stderr (which `ksem-front` sets to Stdio::null).
                        eprintln!("klaw-gpu remote: POST /v1/jobs HTTP 503; local fallback for 60s");
                    } else if op == 2 && mode == "worker_norm_verify_mismatch" {
                        // Exact `klaw-verify` `crates/klaw-gpu/src/remote.rs:57-59` diagnostic.
                        eprintln!(
                            "klaw-gpu remote: verification mismatch (digest diff); remote dispatch disabled"
                        );
                    }
                    let mut resp = Vec::with_capacity(10);
                    resp.extend_from_slice(b"KGR1");
                    resp.push(0u8);
                    resp.extend_from_slice(&1u32.to_le_bytes());
                    resp.push(0u8);
                    std::io::stdout().write_all(&resp).unwrap();
                    std::io::stdout().flush().unwrap();
                    if op == 4 {
                        break;
                    }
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
                    .unwrap_or("0001.xml");
                println!(
                    "{{\"file\":{fpath:?},\"err\":null,\"law\":{{\"file\":{bname:?},\"sha256\":{xml_sha:?},\"id\":\"0001\",\"name\":\"원격로그검증시험법\",\"kind\":\"법률\",\"effective\":\"20260101\",\"prom_date\":\"20251201\",\"org\":\"법제처\",\"articles\":[{{\"no\":1000,\"code\":1000,\"title\":\"목적\",\"effective\":\"20260101\",\"text\":\"제1조 테스트 조문.\",\"paras\":[]}}],\"amendment\":\"\",\"roundtrip_checked\":1,\"roundtrip_ok\":1,\"structure\":\"law\",\"eff_clause\":null,\"addendum\":\"\",\"addendum_date\":\"\",\"base_date\":\"20251201\",\"annex_known\":true,\"annexes\":[],\"expiry\":{{\"targets\":[],\"skipped\":[]}}}}}}"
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
            if sub == "ord-deleg" {
                fs::create_dir_all(&out_d).unwrap();
                fs::write(out_d.join("ordinance_delegations.jsonl"), b"").unwrap();
                return;
            }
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
            if mode == "ordin_only_flip" {
                let is_ordin_child = out_d.file_name().and_then(|s| s.to_str()) == Some("ordin");
                if is_ordin_child && !stop_url_file.is_empty() {
                    if let Ok(marker_p) = fs::read_to_string(stop_url_file) {
                        let mp = marker_p.trim();
                        if !mp.is_empty() {
                            let _ = fs::write(mp, b"down");
                        }
                    }
                }
            } else if !stop_url_file.is_empty() {
                if let Ok(marker_p) = fs::read_to_string(stop_url_file) {
                    let mp = marker_p.trim();
                    if !mp.is_empty() {
                        let _ = fs::write(mp, b"down");
                    }
                }
            }
            drive_gpu_worker_like_ksem_front(&gpu_env, 1);
            if mode == "fallback" {
                eprintln!("klaw-sem: {{\"routine_stats\":true}}");
                eprintln!("klaw-gpu remote: connect timeout; local fallback for 60s");
                fs::write(
                    arg_val(&args, "--report").unwrap(),
                    br#"{"laws":1,"cached":0,"errors":0,"junyong_moved":0,"gpu":{"backend":"cpu","prewarm_batches":1,"prewarm_sentences":10,"earley_gpu_executed":0,"dag_cache_hits":0}}"#,
                )
                .unwrap();
            } else if mode == "off_clean" {
                fs::write(
                    arg_val(&args, "--report").unwrap(),
                    br#"{"laws":1,"cached":0,"errors":0,"junyong_moved":0,"gpu":{"backend":"off","prewarm_batches":0,"prewarm_sentences":0,"earley_gpu_executed":0,"dag_cache_hits":0}}"#,
                )
                .unwrap();
            } else {
                eprintln!("klaw-sem: {{\"routine_stats\":true}}");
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
            if !stop_url_file.is_empty() {
                if let Ok(marker_p) = fs::read_to_string(stop_url_file) {
                    let mp = marker_p.trim();
                    if !mp.is_empty() {
                        let _ = fs::write(mp, b"down");
                    }
                }
            }
            if mode == "fallback" {
                eprintln!("klaw-gpu remote: connect timeout during norm; local fallback for 60s");
            }
            drive_gpu_worker_like_ksem_front(&gpu_env, 2);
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
    xml_sha: String,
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

        let snap = dir.join("snap_20261220");
        let raw_law = snap.join("law").join("body");
        fs::create_dir_all(&raw_law).unwrap();
        fs::write(raw_law.join("0001.xml"), SAMPLE_LAW_XML).unwrap();
        let xml_sha = sha256_hex(SAMPLE_LAW_XML.as_bytes());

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
                format!("ok\n{}\n{}\n", env_log.display(), xml_sha),
            )
            .unwrap();
        }

        Self {
            dir,
            rust_root,
            snap,
            raw_law,
            env_log,
            xml_sha,
        }
    }

    fn set_mode(&self, bin_name: &str, mode: &str) {
        self.set_mode_with_extra(bin_name, mode, "");
    }

    fn set_mode_with_extra(&self, bin_name: &str, mode: &str, extra_line: &str) {
        let dst = self
            .rust_root
            .join("target")
            .join("release")
            .join(format!("{bin_name}{}", std::env::consts::EXE_SUFFIX));
        fs::write(
            format!("{}.cfg", dst.display()),
            format!(
                "{mode}\n{}\n{}\n{extra_line}\n",
                self.env_log.display(),
                self.xml_sha
            ),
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
fn issue_1146_gpu_remote_requires_url_and_rejects_non_http_and_credentials_fast() {
    let h = MockHarness::new("failfast");
    let kb_buf = klaw_build_bin();
    let kb = kb_buf.as_path();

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
    assert_eq!(
        o1.status.code(),
        Some(2),
        "all --gpu remote without URL must exit 2: {}",
        combined_out(&o1)
    );
    assert!(
        !out_all.exists(),
        "out_dir must not be created on --gpu remote config error"
    );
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
    assert_eq!(
        o2.status.code(),
        Some(2),
        "full --gpu remote without URL must exit 2: {}",
        combined_out(&o2)
    );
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
    assert_eq!(
        o3.status.code(),
        Some(2),
        "slice --gpu remote without URL must exit 2: {}",
        combined_out(&o3)
    );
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
    assert_eq!(
        o4.status.code(),
        Some(2),
        "https:// remote URL must be rejected: {}",
        combined_out(&o4)
    );
    assert!(combined_out(&o4).contains("http://"));

    // 5) NB-1: userinfo / query / fragment URLs must fail fast (exit 2) without leaking secrets
    let secret = "TopSecretToken98765";
    for (subcmd, bad_url) in [
        ("all", format!("http://user:{secret}@127.0.0.1:18088")),
        ("full", format!("http://127.0.0.1:18088/?token={secret}")),
        ("slice", format!("http://127.0.0.1:18088/#{secret}")),
    ] {
        let out_cred = h.dir.join(format!("out_cred_{subcmd}"));
        let mut cmd = Command::new(kb);
        cmd.env("KLAW_RUST_ROOT", &h.rust_root)
            .env("KLAW_GPU_REMOTE_URL", &bad_url);
        match subcmd {
            "all" => {
                cmd.args([
                    "all",
                    "--raw",
                    &h.raw_law.to_string_lossy(),
                    "--out",
                    &out_cred.to_string_lossy(),
                    "--gpu",
                    "remote",
                    "--no-lean",
                ]);
            }
            "full" => {
                cmd.args([
                    "full",
                    "--snap",
                    &h.snap.to_string_lossy(),
                    "--out",
                    &out_cred.to_string_lossy(),
                    "--gpu",
                    "remote",
                    "--law-only",
                    "--no-lean",
                ]);
            }
            _ => {
                cmd.args([
                    "slice",
                    "--base",
                    &h.raw_law.to_string_lossy(),
                    "--target",
                    "0001",
                    "--out",
                    &out_cred.to_string_lossy(),
                    "--gpu",
                    "remote",
                    "--no-lean",
                ]);
            }
        }
        let oc = cmd.output().unwrap();
        let text = combined_out(&oc);
        assert_eq!(
            oc.status.code(),
            Some(2),
            "{subcmd} must reject credential/query/fragment URL: {text}"
        );
        assert!(
            !out_cred.exists(),
            "{subcmd} must not create --out on rejected URL"
        );
        assert!(
            !text.contains(secret),
            "{subcmd} leaked secret from URL into CLI output: {text}"
        );
    }
}

#[test]
fn issue_1146_positive_active_gpu_logs_summary_propagates_remote_url_and_isolates_local_mode() {
    let h = MockHarness::new("pos");
    let srv = MockRemoteWorkersServer::start_online_cuda();
    let base_url = srv.base_url.clone();
    let trailing_url = format!("{base_url}/");
    let kb_buf = klaw_build_bin();
    let kb = kb_buf.as_path();

    // A) Positive `full --gpu auto --gpu-remote-url http://127.0.0.1:<port>/`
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
            &trailing_url,
        ])
        .output()
        .unwrap();
    let log = combined_out(&o);
    assert!(
        o.status.success(),
        "klaw-build full --gpu auto failed:\n{log}"
    );
    assert!(
        log.contains("[gpu] 설정(full): mode=auto, backend_env=auto,")
            && log.contains(&format!("remote={base_url}")),
        "missing full startup GPU summary line:\n{log}"
    );
    assert!(
        log.contains(&format!(
            "[5 sem][gpu] mode=auto, backend=cuda, prewarm_batches=3, prewarm_sentences=42, earley_gpu_executed=39, dag_cache_hits=11, remote={base_url}, remote_state=online(cuda)"
        )),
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
    assert_eq!(full_status["gpu_remote_url"], base_url);
    assert_eq!(full_status["gpu_remote_status"], "online(cuda)");
    assert!(full_status["gpu_worker_error"].is_null());

    let law_stages: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(out_full.join("law").join("build_stages.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(law_stages["gpu_mode"], "auto");
    assert_eq!(law_stages["gpu_remote_url"], base_url);
    assert_eq!(law_stages["gpu_remote_status"], "online(cuda)");
    assert!(law_stages["gpu_remote_error"].is_null());
    assert!(law_stages["gpu_worker_error"].is_null());
    assert_eq!(law_stages["gpu_sem"]["backend"], "cuda");
    assert_eq!(law_stages["gpu_sem"]["earley_gpu_executed"], 39);

    let child_env = h.read_log();
    assert!(
        child_env.contains(&format!(
            "klaw-gpu|sub=worker|gpu=auto|be=auto|remote={base_url}"
        )),
        "worker did not receive normalized remote URL:\n{child_env}"
    );
    assert!(
        child_env.contains(&format!(
            "klaw-sem|sub=run|gpu=auto|be=auto|remote={base_url}"
        )),
        "klaw-sem did not receive normalized remote URL:\n{child_env}"
    );

    // B) NB-4: `all --gpu remote` configured ONLY via KLAW_GPU_REMOTE_URL environment variable
    h.clear_log();
    let out_rem_env = h.dir.join("out_remote_env_ok");
    let o_rem = Command::new(kb)
        .env("KLAW_RUST_ROOT", &h.rust_root)
        .env("KLAW_GPU_REMOTE_URL", &trailing_url)
        .env_remove("KLAW_GPU")
        .args([
            "all",
            "--raw",
            &h.raw_law.to_string_lossy(),
            "--out",
            &out_rem_env.to_string_lossy(),
            "--date",
            "20261220",
            "--jobs",
            "1",
            "--no-lean",
            "--gpu",
            "remote",
        ])
        .output()
        .unwrap();
    let rem_log = combined_out(&o_rem);
    assert!(
        o_rem.status.success(),
        "all --gpu remote via KLAW_GPU_REMOTE_URL failed:\n{rem_log}"
    );
    assert!(
        rem_log.contains(&format!(
            "[5 sem][gpu] mode=remote, backend=cuda, prewarm_batches=3, prewarm_sentences=42, earley_gpu_executed=39, dag_cache_hits=11, remote={base_url}, remote_state=online(cuda)"
        )),
        "missing remote env-only summary line:\n{rem_log}"
    );
    assert!(
        !rem_log.contains("[5 sem][gpu] 경고:") && !rem_log.contains("[gpu] 경고:"),
        "unexpected warning on healthy --gpu remote env-only run:\n{rem_log}"
    );
    let rem_stages: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out_rem_env.join("build_stages.json")).unwrap())
            .unwrap();
    assert_eq!(rem_stages["gpu_mode"], "remote");
    assert_eq!(rem_stages["gpu_remote_url"], base_url);
    assert_eq!(rem_stages["gpu_remote_status"], "online(cuda)");

    // C) NB-4: `slice` positive propagation to child `all` and `slice/build_status.json`
    h.clear_log();
    let out_slice_ok = h.dir.join("out_slice_remote_ok");
    let o_sl = Command::new(kb)
        .env("KLAW_RUST_ROOT", &h.rust_root)
        .env("KLAW_GPU_REMOTE_URL", &trailing_url)
        .env_remove("KLAW_GPU")
        .args([
            "slice",
            "--base",
            &out_full.join("law").to_string_lossy(),
            "--target",
            "0001",
            "--out",
            &out_slice_ok.to_string_lossy(),
            "--jobs",
            "1",
            "--no-lean",
            "--gpu",
            "remote",
        ])
        .output()
        .unwrap();
    let sl_log = combined_out(&o_sl);
    assert!(
        o_sl.status.success(),
        "slice --gpu remote positive run failed:\n{sl_log}"
    );
    let sl_status: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out_slice_ok.join("build_status.json")).unwrap())
            .unwrap();
    assert_eq!(sl_status["result"], "ok");
    assert_eq!(sl_status["gpu_mode"], "remote");
    assert_eq!(sl_status["gpu_remote_url"], base_url);
    assert_eq!(sl_status["gpu_remote_status"], "online(cuda)");
    assert!(sl_status["gpu_worker_error"].is_null());
    let sl_child_stages: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(out_slice_ok.join("build").join("build_stages.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(sl_child_stages["gpu_mode"], "remote");
    assert_eq!(sl_child_stages["gpu_remote_url"], base_url);
    assert_eq!(sl_child_stages["gpu_remote_status"], "online(cuda)");
    let sl_env = h.read_log();
    assert!(
        sl_env.contains(&format!(
            "klaw-sem|sub=run|gpu=remote|be=auto|remote={base_url}"
        )),
        "slice did not propagate remote URL to child all/klaw-sem:\n{sl_env}"
    );

    // D) `--gpu local` must strip ambient KLAW_GPU_REMOTE_URL so local builds never leak to remote queue
    h.clear_log();
    let out_local = h.dir.join("out_local_isolated");
    let o_loc = Command::new(kb)
        .env("KLAW_RUST_ROOT", &h.rust_root)
        .env("KLAW_GPU_REMOTE_URL", &base_url)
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
    assert!(
        loc_log.contains("remote=off (--gpu local), remote_state=off"),
        "missing local remote-off marker:\n{loc_log}"
    );
    let loc_env = h.read_log();
    assert!(
        loc_env.contains("klaw-sem|sub=run|gpu=local|be=auto|remote=<unset>"),
        "ambient KLAW_GPU_REMOTE_URL leaked into --gpu local child:\n{loc_env}"
    );
    let loc_stages: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out_local.join("build_stages.json")).unwrap())
            .unwrap();
    assert!(loc_stages["gpu_remote_url"].is_null());
    assert!(loc_stages["gpu_remote_status"].is_null());
}

#[test]
fn issue_1146_negative_surfaces_worker_failure_stderr_and_cpu_fallback_warnings() {
    let h = MockHarness::new("neg_fallback");
    h.set_mode("klaw-gpu", "fail_worker");
    h.set_mode("klaw-sem", "fallback");
    let kb_buf = klaw_build_bin();
    let kb = kb_buf.as_path();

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
    assert!(
        o.status.success(),
        "fallback build should still complete:\n{log}"
    );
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
        log.contains("[5 sem][gpu] mode=cuda, backend=cpu, prewarm_batches=1, prewarm_sentences=10, earley_gpu_executed=0, dag_cache_hits=0, remote=off (KLAW_GPU_REMOTE_URL 미설정), remote_state=off"),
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

#[test]
fn issue_1146_negative_remote_local_cuda_fallback_no_sem_worker_error_and_gpu_off_leak() {
    let h = MockHarness::new("neg_nb235");
    let kb_buf = klaw_build_bin();
    let kb = kb_buf.as_path();

    // A) NB-2: `--gpu remote` and `--gpu auto` when remote queue has no online GPU worker,
    // while child klaw-sem falls back to local `backend=cuda, earley_gpu_executed=39` with NO stderr.
    let srv_empty = MockRemoteWorkersServer::start_no_online_gpu();
    for mode_flag in ["remote", "auto"] {
        let out_rem_fb = h.dir.join(format!("out_rem_cuda_fb_{mode_flag}"));
        let o_rf = Command::new(kb)
            .env("KLAW_RUST_ROOT", &h.rust_root)
            .env_remove("KLAW_GPU_REMOTE_URL")
            .args([
                "all",
                "--raw",
                &h.raw_law.to_string_lossy(),
                "--out",
                &out_rem_fb.to_string_lossy(),
                "--date",
                "20261220",
                "--jobs",
                "1",
                "--no-lean",
                "--gpu",
                mode_flag,
                "--gpu-remote-url",
                &srv_empty.base_url,
            ])
            .output()
            .unwrap();
        let rf_log = combined_out(&o_rf);
        assert!(
            o_rf.status.success(),
            "remote->local cuda fallback build should complete ({mode_flag}):\n{rf_log}"
        );
        assert!(
            rf_log.contains("remote_state=local-fallback"),
            "missing remote_state=local-fallback in {mode_flag} mode:\n{rf_log}"
        );
        assert!(
            rf_log.contains("[5 sem][gpu] 경고:")
                && rf_log.contains("미사용/로컬 폴백 실행됨 (실제 backend=cuda)")
                && rf_log.contains("no online GPU worker"),
            "missing explicit local-cuda fallback warning in {mode_flag} mode:\n{rf_log}"
        );
        let rf_stages: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(out_rem_fb.join("build_stages.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(rf_stages["gpu_remote_status"], "local-fallback");
        assert!(
            rf_stages["gpu_remote_error"]
                .as_str()
                .unwrap_or("")
                .contains("no online GPU worker"),
            "missing gpu_remote_error in build_stages.json: {rf_stages}"
        );
    }

    // B) NB-3: `--no-sem` path on both `all` and `full` must still record `gpu_worker_error`
    h.set_mode("klaw-gpu", "fail_worker");
    let out_nosem_all = h.dir.join("out_nosem_all");
    let o_ns = Command::new(kb)
        .env("KLAW_RUST_ROOT", &h.rust_root)
        .env_remove("KLAW_GPU_REMOTE_URL")
        .args([
            "all",
            "--raw",
            &h.raw_law.to_string_lossy(),
            "--out",
            &out_nosem_all.to_string_lossy(),
            "--date",
            "20261220",
            "--jobs",
            "1",
            "--no-sem",
            "--no-lean",
            "--gpu",
            "cuda",
        ])
        .output()
        .unwrap();
    let ns_log = combined_out(&o_ns);
    assert!(
        o_ns.status.success(),
        "all --no-sem --gpu cuda failed:\n{ns_log}"
    );
    let ns_stages: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out_nosem_all.join("build_stages.json")).unwrap())
            .unwrap();
    assert!(
        ns_stages["gpu_worker_error"]
            .as_str()
            .unwrap_or("")
            .contains("CUDA driver initialization failed: stub error 999"),
        "all --no-sem build_stages.json lost gpu_worker_error: {ns_stages}"
    );

    let out_nosem_full = h.dir.join("out_nosem_full");
    let o_nsf = Command::new(kb)
        .env("KLAW_RUST_ROOT", &h.rust_root)
        .env_remove("KLAW_GPU_REMOTE_URL")
        .args([
            "full",
            "--snap",
            &h.snap.to_string_lossy(),
            "--out",
            &out_nosem_full.to_string_lossy(),
            "--law-only",
            "--no-docs",
            "--no-trty",
            "--no-sem",
            "--no-lean",
            "--date",
            "20261220",
            "--jobs",
            "1",
            "--gpu",
            "cuda",
        ])
        .output()
        .unwrap();
    let nsf_log = combined_out(&o_nsf);
    assert!(
        o_nsf.status.success(),
        "full --no-sem --gpu cuda failed:\n{nsf_log}"
    );
    let nsf_status: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(out_nosem_full.join("build_status.json")).unwrap(),
    )
    .unwrap();
    assert!(
        nsf_status["gpu_worker_error"]
            .as_str()
            .unwrap_or("")
            .contains("CUDA driver initialization failed: stub error 999"),
        "full --no-sem build_status.json lost gpu_worker_error: {nsf_status}"
    );

    // C) NB-5: `--gpu off` is silent when backend=off, and warns if GPU actually executed
    h.set_mode("klaw-gpu", "ok");
    h.set_mode("klaw-sem", "off_clean");
    let out_off_clean = h.dir.join("out_off_clean");
    let o_oc = Command::new(kb)
        .env("KLAW_RUST_ROOT", &h.rust_root)
        .env_remove("KLAW_GPU_REMOTE_URL")
        .args([
            "all",
            "--raw",
            &h.raw_law.to_string_lossy(),
            "--out",
            &out_off_clean.to_string_lossy(),
            "--date",
            "20261220",
            "--jobs",
            "1",
            "--no-lean",
            "--gpu",
            "off",
        ])
        .output()
        .unwrap();
    let oc_log = combined_out(&o_oc);
    assert!(
        o_oc.status.success(),
        "all --gpu off clean failed:\n{oc_log}"
    );
    assert!(
        !oc_log.contains("[5 sem][gpu]"),
        "clean --gpu off must not emit [5 sem][gpu] lines:\n{oc_log}"
    );

    h.set_mode("klaw-sem", "ok"); // reports backend="cuda", earley_gpu_executed=39 under --gpu off
    let out_off_leak = h.dir.join("out_off_leak");
    let o_ol = Command::new(kb)
        .env("KLAW_RUST_ROOT", &h.rust_root)
        .env_remove("KLAW_GPU_REMOTE_URL")
        .args([
            "all",
            "--raw",
            &h.raw_law.to_string_lossy(),
            "--out",
            &out_off_leak.to_string_lossy(),
            "--date",
            "20261220",
            "--jobs",
            "1",
            "--no-lean",
            "--gpu",
            "off",
        ])
        .output()
        .unwrap();
    let ol_log = combined_out(&o_ol);
    assert!(
        o_ol.status.success(),
        "all --gpu off leak run failed:\n{ol_log}"
    );
    assert!(
        ol_log.contains("[5 sem][gpu] mode=off, backend=cuda")
            && ol_log.contains("[5 sem][gpu] 경고:")
            && ol_log.contains("--gpu off 모드이나 실제 GPU backend(cuda)가 보고됨")
            && ol_log.contains("--gpu off 모드이나 earley_gpu_executed=39 (> 0) 실행됨"),
        "missing warning when GPU backend executes under --gpu off:\n{ol_log}"
    );
}

#[test]
fn issue_1146_midrun_remote_queue_drop_reprobes_and_bounds_slow_drip_and_multi_addr() {
    let h = MockHarness::new("midrun_reprobe_bounds");
    let kb_buf = klaw_build_bin();
    let kb = kb_buf.as_path();

    // 1) NB-2 residual: Remote queue is ONLINE at startup preflight, then drops offline DURING
    //    `klaw-sem` execution while `klaw-sem` reports local `backend=cuda, earley_gpu_executed=39`
    //    with NO stderr lines. Post-sem refresh must re-probe `/v1/workers` and classify as
    //    `local-fallback` (never falsely claiming `remote_state=online(cuda)`).
    let flip_marker = h.dir.join("queue_went_down.marker");
    let marker_ptr = h.dir.join("marker_ptr.txt");
    fs::write(&marker_ptr, flip_marker.to_string_lossy().as_bytes()).unwrap();
    h.set_mode_with_extra("klaw-sem", "ok", &marker_ptr.to_string_lossy());
    let srv_flip = MockRemoteWorkersServer::start_flip_on_marker(flip_marker.clone());

    let out_mid_all = h.dir.join("out_midrun_drop_all");
    let t_mid_base = std::time::Instant::now();
    let o_mid = Command::new(kb)
        .env("KLAW_RUST_ROOT", &h.rust_root)
        .env_remove("KLAW_GPU_REMOTE_URL")
        .args([
            "all",
            "--raw",
            &h.raw_law.to_string_lossy(),
            "--out",
            &out_mid_all.to_string_lossy(),
            "--date",
            "20261220",
            "--jobs",
            "1",
            "--no-lean",
            "--gpu",
            "remote",
            "--gpu-remote-url",
            &srv_flip.base_url,
        ])
        .output()
        .unwrap();
    let mid_base_elapsed = t_mid_base.elapsed();
    let mid_log = combined_out(&o_mid);
    assert!(
        o_mid.status.success(),
        "mid-run remote drop all build failed:\n{mid_log}"
    );
    assert!(
        !mid_log.contains("[gpu] 경고: 원격 GPU 큐 점검 실패"),
        "startup preflight should have succeeded while server was online:\n{mid_log}"
    );
    assert!(
        mid_log.contains("remote_state=local-fallback")
            && mid_log.contains("[5 sem][gpu] 경고:")
            && mid_log.contains("미사용/로컬 폴백 실행됨 (실제 backend=cuda)"),
        "post-sem re-probe missed mid-run remote queue drop:\n{mid_log}"
    );
    let mid_stages: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out_mid_all.join("build_stages.json")).unwrap())
            .unwrap();
    assert_eq!(mid_stages["gpu_remote_status"], "local-fallback");
    assert!(
        mid_stages["gpu_remote_error"]
            .as_str()
            .unwrap_or("")
            .contains("no online GPU worker"),
        "mid-run drop build_stages.json missing gpu_remote_error: {mid_stages}"
    );

    // Same mid-run drop under `full --gpu remote`: top-level `build_status.json` must also reflect `local-fallback`.
    let _ = fs::remove_file(&flip_marker);
    let out_mid_full = h.dir.join("out_midrun_drop_full");
    let o_mid_full = Command::new(kb)
        .env("KLAW_RUST_ROOT", &h.rust_root)
        .env_remove("KLAW_GPU_REMOTE_URL")
        .args([
            "full",
            "--snap",
            &h.snap.to_string_lossy(),
            "--out",
            &out_mid_full.to_string_lossy(),
            "--law-only",
            "--no-docs",
            "--no-trty",
            "--no-lean",
            "--date",
            "20261220",
            "--jobs",
            "1",
            "--gpu",
            "remote",
            "--gpu-remote-url",
            &srv_flip.base_url,
        ])
        .output()
        .unwrap();
    let mid_full_log = combined_out(&o_mid_full);
    assert!(
        o_mid_full.status.success(),
        "mid-run remote drop full build failed:\n{mid_full_log}"
    );
    let mid_full_status: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(out_mid_full.join("build_status.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(mid_full_status["gpu_remote_status"], "local-fallback");
    assert!(
        mid_full_status["gpu_remote_error"]
            .as_str()
            .unwrap_or("")
            .contains("no online GPU worker"),
        "mid-run drop full build_status.json missing gpu_remote_error: {mid_full_status}"
    );

    // Reset klaw-sem sidecar back to clean `ok` without flip marker.
    h.set_mode("klaw-sem", "ok");

    // 2) New valid NB (a): Slow-drip `/v1/workers` server trickling 1 byte every 100ms must be cut off
    //    strictly by overall probe deadline (`KLAW_GPU_REMOTE_PROBE_TIMEOUT_MS=400`) instead of hanging.
    let srv_slow = MockRemoteWorkersServer::start_slow_drip();
    let out_slow = h.dir.join("out_slow_drip");
    let t_slow = std::time::Instant::now();
    let o_slow = Command::new(kb)
        .env("KLAW_RUST_ROOT", &h.rust_root)
        .env("KLAW_GPU_REMOTE_PROBE_TIMEOUT_MS", "400")
        .env_remove("KLAW_GPU_REMOTE_URL")
        .args([
            "all",
            "--raw",
            &h.raw_law.to_string_lossy(),
            "--out",
            &out_slow.to_string_lossy(),
            "--date",
            "20261220",
            "--jobs",
            "1",
            "--no-lean",
            "--gpu",
            "remote",
            "--gpu-remote-url",
            &srv_slow.base_url,
        ])
        .output()
        .unwrap();
    let slow_elapsed = t_slow.elapsed();
    let slow_log = combined_out(&o_slow);
    assert!(
        o_slow.status.success(),
        "slow-drip remote probe build should degrade cleanly:\n{slow_log}"
    );
    // `start_slow_drip` trickles for 12.0s (`120 * 100ms`); cutting off at the 400ms probe budget
    // guarantees completion strictly before the 12s server stream finishes and within a tight delta
    // over the baseline `all` run on the same filesystem (both RAM tmpfs and rotational disks).
    let max_allowed = (mid_base_elapsed + std::time::Duration::from_millis(3200))
        .min(std::time::Duration::from_secs(11));
    assert!(
        slow_elapsed < max_allowed,
        "slow-drip server (12s trickle) was not bounded by 400ms probe deadline (elapsed={slow_elapsed:?}, baseline={mid_base_elapsed:?}, max_allowed={max_allowed:?}):\n{slow_log}"
    );
    assert!(
        slow_log.contains("remote_state=local-fallback") && slow_log.contains("timed out after "),
        "slow-drip probe must report timeout fallback:\n{slow_log}"
    );

    // 3) Cue validNB-2: Dual-stack `localhost:<port>` must match pinned `klaw-gpu` runtime's
    //    `to_socket_addrs()?.next()` first-address-only behavior:
    //    - when the listener is bound on the FIRST resolved family (`resolved[0]`), preflight is `online(cuda)`;
    //    - when the listener is bound ONLY on the SECONDARY resolved family while `resolved[0]` is closed,
    //      preflight must report `local-fallback` instead of falsely reporting `online(cuda)` via try-all.
    use std::net::ToSocketAddrs;
    let probe_localhost: Vec<_> = "localhost:18088"
        .to_socket_addrs()
        .map(|it| it.collect())
        .unwrap_or_default();
    let has_v4 = probe_localhost.iter().any(|a| a.is_ipv4());
    let has_v6 = probe_localhost.iter().any(|a| a.is_ipv6());
    if has_v4 && has_v6 {
        let first_is_v6 = probe_localhost[0].is_ipv6();
        let primary_srv = if first_is_v6 {
            MockRemoteWorkersServer::start_ipv6_only_online_cuda()
        } else {
            MockRemoteWorkersServer::start_ipv4_only_localhost_online_cuda()
        };
        if let Some((srv_primary, _port_p)) = primary_srv {
            let out_primary = h.dir.join("out_dualstack_primary_family");
            let o_pri = Command::new(kb)
                .env("KLAW_RUST_ROOT", &h.rust_root)
                .env_remove("KLAW_GPU_REMOTE_URL")
                .args([
                    "all",
                    "--raw",
                    &h.raw_law.to_string_lossy(),
                    "--out",
                    &out_primary.to_string_lossy(),
                    "--date",
                    "20261220",
                    "--jobs",
                    "1",
                    "--no-lean",
                    "--gpu",
                    "remote",
                    "--gpu-remote-url",
                    &srv_primary.base_url,
                ])
                .output()
                .unwrap();
            let pri_log = combined_out(&o_pri);
            assert!(
                o_pri.status.success(),
                "dual-stack primary-family localhost build failed:\n{pri_log}"
            );
            assert!(
                pri_log.contains("remote_state=online(cuda)")
                    && !pri_log.contains("[5 sem][gpu] 경고:"),
                "primary resolved family listener must report online(cuda):\n{pri_log}"
            );
        }

        let secondary_srv = if first_is_v6 {
            MockRemoteWorkersServer::start_ipv4_only_localhost_online_cuda()
        } else {
            MockRemoteWorkersServer::start_ipv6_only_online_cuda()
        };
        if let Some((srv_secondary, port_s)) = secondary_srv {
            let first_closed_addr = if first_is_v6 {
                std::net::SocketAddr::new(
                    std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
                    port_s,
                )
            } else {
                std::net::SocketAddr::new(
                    std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
                    port_s,
                )
            };
            if std::net::TcpStream::connect_timeout(
                &first_closed_addr,
                std::time::Duration::from_millis(80),
            )
            .is_err()
            {
                let out_secondary = h.dir.join("out_dualstack_secondary_only");
                let o_sec = Command::new(kb)
                    .env("KLAW_RUST_ROOT", &h.rust_root)
                    .env_remove("KLAW_GPU_REMOTE_URL")
                    .args([
                        "all",
                        "--raw",
                        &h.raw_law.to_string_lossy(),
                        "--out",
                        &out_secondary.to_string_lossy(),
                        "--date",
                        "20261220",
                        "--jobs",
                        "1",
                        "--no-lean",
                        "--gpu",
                        "remote",
                        "--gpu-remote-url",
                        &srv_secondary.base_url,
                    ])
                    .output()
                    .unwrap();
                let sec_log = combined_out(&o_sec);
                assert!(
                    o_sec.status.success(),
                    "dual-stack secondary-only localhost build should degrade cleanly:\n{sec_log}"
                );
                assert!(
                    sec_log.contains("remote_state=local-fallback")
                        && sec_log.contains("ignored 1 secondary resolved address(es)"),
                    "secondary-only listener must NOT falsely report online(cuda) when first address is closed:\n{sec_log}"
                );
                let sec_st: serde_json::Value = serde_json::from_str(
                    &fs::read_to_string(out_secondary.join("build_stages.json")).unwrap(),
                )
                .unwrap();
                assert_eq!(sec_st["gpu_remote_status"], "local-fallback");
            }
        }
    }

    // 4) Round 3 validNB-1 (a): Remote queue stays ONLINE through `sem` (`remote_state=online(cuda)`),
    //    then drops AFTER `sem` completes (during `klaw-norm` / post-sem stages) with no remote fallback stderr.
    //    `build_stages.json` (and `full/build_status.json`) MUST keep `online(cuda)` matching `[5 sem][gpu]`
    //    rather than falsely flipping to `local-fallback` at build completion.
    let post_sem_marker = h.dir.join("post_sem_queue_down.marker");
    let post_sem_ptr = h.dir.join("post_sem_ptr.txt");
    fs::write(&post_sem_ptr, post_sem_marker.to_string_lossy().as_bytes()).unwrap();
    h.set_mode("klaw-sem", "ok");
    h.set_mode_with_extra("klaw-norm", "ok", &post_sem_ptr.to_string_lossy());
    let srv_post_sem = MockRemoteWorkersServer::start_flip_on_marker(post_sem_marker.clone());

    let out_post_sem_all = h.dir.join("out_post_sem_drop_all");
    let o_psa = Command::new(kb)
        .env("KLAW_RUST_ROOT", &h.rust_root)
        .env_remove("KLAW_GPU_REMOTE_URL")
        .args([
            "all",
            "--raw",
            &h.raw_law.to_string_lossy(),
            "--out",
            &out_post_sem_all.to_string_lossy(),
            "--date",
            "20261220",
            "--jobs",
            "1",
            "--no-lean",
            "--gpu",
            "remote",
            "--gpu-remote-url",
            &srv_post_sem.base_url,
        ])
        .output()
        .unwrap();
    let psa_log = combined_out(&o_psa);
    assert!(
        o_psa.status.success(),
        "post-sem remote drop all build failed:\n{psa_log}"
    );
    assert!(
        post_sem_marker.is_file(),
        "precondition: klaw-norm should have tripped post_sem_marker"
    );
    assert!(
        psa_log.contains("remote_state=online(cuda)")
            && !psa_log.contains("[5 sem][gpu] 경고:"),
        "sem ran online so [5 sem][gpu] must report online(cuda):\n{psa_log}"
    );
    let psa_stages: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(out_post_sem_all.join("build_stages.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        psa_stages["gpu_remote_status"], "online(cuda)",
        "post-sem queue drop must NOT flip build_stages.json away from sem's online(cuda): {psa_stages}"
    );
    assert!(
        psa_stages["gpu_remote_error"].is_null(),
        "post-sem queue drop without runtime fallback stderr must keep gpu_remote_error null: {psa_stages}"
    );

    // Same post-sem drop under `full`: top-level `build_status.json` must also stay `online(cuda)`.
    let _ = fs::remove_file(&post_sem_marker);
    let out_post_sem_full = h.dir.join("out_post_sem_drop_full");
    let o_psf = Command::new(kb)
        .env("KLAW_RUST_ROOT", &h.rust_root)
        .env_remove("KLAW_GPU_REMOTE_URL")
        .args([
            "full",
            "--snap",
            &h.snap.to_string_lossy(),
            "--out",
            &out_post_sem_full.to_string_lossy(),
            "--law-only",
            "--no-docs",
            "--no-trty",
            "--no-lean",
            "--date",
            "20261220",
            "--jobs",
            "1",
            "--gpu",
            "remote",
            "--gpu-remote-url",
            &srv_post_sem.base_url,
        ])
        .output()
        .unwrap();
    let psf_log = combined_out(&o_psf);
    assert!(
        o_psf.status.success(),
        "post-sem remote drop full build failed:\n{psf_log}"
    );
    let psf_status: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(out_post_sem_full.join("build_status.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        psf_status["gpu_remote_status"], "online(cuda)",
        "post-sem queue drop must NOT flip full/build_status.json away from online(cuda): {psf_status}"
    );

    // Negative control for post-sem stage: if `klaw-norm` actually emits a remote fallback stderr line,
    // `build_stages.json` MUST fold that real runtime fallback into `local-fallback`.
    let _ = fs::remove_file(&post_sem_marker);
    h.set_mode("klaw-norm", "fallback");
    let out_norm_fb = h.dir.join("out_post_sem_norm_stderr_fb");
    let o_nfb = Command::new(kb)
        .env("KLAW_RUST_ROOT", &h.rust_root)
        .env_remove("KLAW_GPU_REMOTE_URL")
        .args([
            "all",
            "--raw",
            &h.raw_law.to_string_lossy(),
            "--out",
            &out_norm_fb.to_string_lossy(),
            "--date",
            "20261220",
            "--jobs",
            "1",
            "--no-lean",
            "--gpu",
            "remote",
            "--gpu-remote-url",
            &srv_post_sem.base_url,
        ])
        .output()
        .unwrap();
    assert!(o_nfb.status.success(), "norm fallback build failed:\n{}", combined_out(&o_nfb));
    let nfb_stages: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out_norm_fb.join("build_stages.json")).unwrap())
            .unwrap();
    assert_eq!(nfb_stages["gpu_remote_status"], "local-fallback");
    assert!(
        nfb_stages["gpu_remote_error"]
            .as_str()
            .unwrap_or("")
            .contains("connect timeout during norm"),
        "expected norm runtime fallback error in build_stages.json: {nfb_stages}"
    );
    h.set_mode("klaw-norm", "ok");

    // 5) Round 3 validNB-1 (b): `full` with `law` completing `online(cuda)` while `ordin` falls back to
    //    `local-fallback` and the remote queue recovers right after `ordin` before `full` finishes.
    //    Top-level `full/build_status.json` MUST aggregate `ordin/build_stages.json` (not only `law`)
    //    and report `local-fallback` + `ordin`'s `gpu_remote_error`.
    let raw_ordin = h.snap.join("ordin").join("body");
    fs::create_dir_all(&raw_ordin).unwrap();
    fs::write(raw_ordin.join("0002.xml"), SAMPLE_LAW_XML).unwrap();
    let ordin_marker = h.dir.join("ordin_only_down.marker");
    let ordin_ptr = h.dir.join("ordin_ptr.txt");
    fs::write(&ordin_ptr, ordin_marker.to_string_lossy().as_bytes()).unwrap();
    let recover_norm_rs = MOCK_GPU_PIPELINE_RS.replace(
        "        \"klaw-norm\" => {\n            append_log(\n                env_log,\n                &format!(\"klaw-norm|sub={sub}|gpu={gpu_env}|be={be_env}|remote={rem_env}\"),\n            );\n            if !stop_url_file.is_empty() {\n                if let Ok(marker_p) = fs::read_to_string(stop_url_file) {\n                    let mp = marker_p.trim();\n                    if !mp.is_empty() {\n                        let _ = fs::write(mp, b\"down\");\n                    }\n                }\n            }",
        "        \"klaw-norm\" => {\n            append_log(\n                env_log,\n                &format!(\"klaw-norm|sub={sub}|gpu={gpu_env}|be={be_env}|remote={rem_env}\"),\n            );\n            if !stop_url_file.is_empty() {\n                if let Ok(marker_p) = fs::read_to_string(stop_url_file) {\n                    let mp = marker_p.trim();\n                    if !mp.is_empty() {\n                        let _ = fs::remove_file(mp);\n                    }\n                }\n            }",
    );
    assert_ne!(recover_norm_rs, MOCK_GPU_PIPELINE_RS, "recover_norm_rs replacement must match");
    let rec_src = h.dir.join("mock_gpu_recover.rs");
    fs::write(&rec_src, recover_norm_rs).unwrap();
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let rec_bin = h.dir.join(format!("mock_gpu_rec{}", std::env::consts::EXE_SUFFIX));
    assert!(
        Command::new(&rustc)
            .args(["--edition=2021"])
            .arg(&rec_src)
            .arg("-o")
            .arg(&rec_bin)
            .status()
            .unwrap()
            .success()
    );
    let rel_bin_dir = h.rust_root.join("target").join("release");
    for bname in ["klaw-sem", "klaw-norm"] {
        let dst = rel_bin_dir.join(format!("{bname}{}", std::env::consts::EXE_SUFFIX));
        fs::copy(&rec_bin, &dst).unwrap();
    }
    h.set_mode_with_extra("klaw-sem", "ordin_only_flip", &ordin_ptr.to_string_lossy());
    h.set_mode_with_extra("klaw-norm", "ok", &ordin_ptr.to_string_lossy());
    let srv_ordin = MockRemoteWorkersServer::start_flip_on_marker(ordin_marker.clone());

    let path_with_mock = format!(
        "{}:{}",
        rel_bin_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let out_full_ordin = h.dir.join("out_full_ordin_fallback_recovered");
    let o_fo = Command::new(kb)
        .env("KLAW_RUST_ROOT", &h.rust_root)
        .env("PATH", &path_with_mock)
        .env_remove("KLAW_GPU_REMOTE_URL")
        .args([
            "full",
            "--snap",
            &h.snap.to_string_lossy(),
            "--out",
            &out_full_ordin.to_string_lossy(),
            "--no-docs",
            "--no-trty",
            "--no-lean",
            "--max-parallel",
            "1",
            "--date",
            "20261220",
            "--jobs",
            "1",
            "--gpu",
            "remote",
            "--gpu-remote-url",
            &srv_ordin.base_url,
        ])
        .output()
        .unwrap();
    let fo_log = combined_out(&o_fo);
    assert!(
        o_fo.status.success(),
        "full with ordin fallback + recovery failed:\n{fo_log}"
    );
    let law_st: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(out_full_ordin.join("law").join("build_stages.json")).unwrap(),
    )
    .unwrap();
    let ord_st: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(out_full_ordin.join("ordin").join("build_stages.json")).unwrap(),
    )
    .unwrap();
    let full_st: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(out_full_ordin.join("build_status.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(law_st["gpu_remote_status"], "online(cuda)", "law child should have stayed online: {law_st}");
    assert_eq!(ord_st["gpu_remote_status"], "local-fallback", "ordin child should have fallen back: {ord_st}");
    assert!(
        !ordin_marker.exists(),
        "precondition: queue should have recovered before full finished"
    );
    assert_eq!(
        full_st["gpu_remote_status"], "local-fallback",
        "full/build_status.json must propagate ordin local-fallback even when law was online and queue recovered: {full_st}"
    );
    assert!(
        full_st["gpu_remote_error"]
            .as_str()
            .unwrap_or("")
            .contains("no online GPU worker"),
        "full/build_status.json must preserve ordin gpu_remote_error: {full_st}"
    );
}

#[test]
fn inv10_1146_cue_blk1_worker_stdio_null_fallback_and_validnb_url_guards() {
    let h = MockHarness::new("cue_blk1_validnb");
    let kb_buf = klaw_build_bin();
    let kb = kb_buf.as_path();

    // ─────────────────────────────────────────────────────────────────────────
    // Part 1 (Cue validNB-1 + Verifier #1 validNB-1):
    // Malformed bracketed hosts (`http://[not-an-ip]:18088`), zone IDs, bad schemes,
    // and invalid ports must exit 2 at CLI parse time across `all`, `full`, and `slice`
    // BEFORE env discovery (`child_env.log` empty, `--out` not created) and without
    // echoing any raw input token / secret canary into stdout or stderr.
    // ─────────────────────────────────────────────────────────────────────────
    let canary = "CanaryToken1146Z";
    for bad_url in [
        "http://[not-an-ip]:18088".to_string(),
        "http://[::1%eth0]:18088".to_string(),
        "http://[127.0.0.1]:18088".to_string(),
        format!("https://{canary}.example"),
        format!("http://127.0.0.1:{canary}"),
        format!("http://[{canary}]:18088"),
    ] {
        for (idx, subcmd) in ["all", "full", "slice"].iter().enumerate() {
            h.clear_log();
            let out_bad = h.dir.join(format!("out_bad_url_{subcmd}_{idx}_{}", SEQ.fetch_add(1, Ordering::Relaxed)));
            let mut cmd = Command::new(kb);
            cmd.env("KLAW_RUST_ROOT", &h.rust_root)
                .env_remove("KLAW_GPU_REMOTE_URL")
                .env_remove("KLAW_GPU");
            match *subcmd {
                "all" => {
                    cmd.args([
                        "all",
                        "--raw",
                        &h.raw_law.to_string_lossy(),
                        "--out",
                        &out_bad.to_string_lossy(),
                        "--gpu",
                        "remote",
                        "--gpu-remote-url",
                        &bad_url,
                        "--no-lean",
                    ]);
                }
                "full" => {
                    cmd.args([
                        "full",
                        "--snap",
                        &h.snap.to_string_lossy(),
                        "--out",
                        &out_bad.to_string_lossy(),
                        "--gpu",
                        "remote",
                        "--gpu-remote-url",
                        &bad_url,
                        "--law-only",
                        "--no-lean",
                    ]);
                }
                _ => {
                    cmd.args([
                        "slice",
                        "--base",
                        &h.raw_law.to_string_lossy(),
                        "--target",
                        "0001",
                        "--out",
                        &out_bad.to_string_lossy(),
                        "--gpu",
                        "remote",
                        "--gpu-remote-url",
                        &bad_url,
                        "--no-lean",
                    ]);
                }
            }
            let out = cmd.output().unwrap();
            let txt = combined_out(&out);
            assert_eq!(
                out.status.code(),
                Some(2),
                "{subcmd} must reject '{bad_url}' with exit code 2, got {:?}:\n{txt}",
                out.status.code()
            );
            assert!(
                !out_bad.exists(),
                "{subcmd} must not create --out directory on malformed --gpu-remote-url '{bad_url}'"
            );
            assert!(
                h.read_log().is_empty(),
                "{subcmd} must fail before invoking any child binary on malformed URL '{bad_url}'"
            );
            assert!(
                !txt.contains(canary) && !txt.contains("not-an-ip"),
                "{subcmd} echoed raw URL token in diagnostic output:\n{txt}"
            );
        }
    }

    // ─────────────────────────────────────────────────────────────────────────
    // Part 2 (Cue BLK-1):
    // Real worker boundary where:
    //  1) `/v1/workers` HTTP server stays `online(cuda)` before, during, AND after `sem`;
    //  2) `klaw-sem` (mode="ok") writes NO fallback text to its own stderr, writes only
    //     `{"backend":"cuda","earley_gpu_executed":39,...}` (no `remote_*` fields in JSON),
    //     and spawns `$KLAW_GPU_BIN worker` with `.stderr(Stdio::null())`;
    //  3) `klaw-gpu worker` (mode="worker_remote_fallback") passes startup `OP_RELEASE` preflight
    //     cleanly, then fails a mid-job `/v1/jobs` HTTP 503 during `op=1` and emits
    //     `"klaw-gpu remote: POST /v1/jobs HTTP 503; local fallback for 60s"` ONLY to its own stderr.
    // `all`, `full`, and `slice` MUST all capture that worker stderr via the shim and record
    // `gpu_remote_status = "local-fallback"` + the worker's exact diagnostic in `gpu_remote_error`.
    // ─────────────────────────────────────────────────────────────────────────
    let srv_always_online = MockRemoteWorkersServer::start_online_cuda();
    h.set_mode("klaw-sem", "ok");
    h.set_mode("klaw-norm", "ok");
    h.set_mode("klaw-gpu", "worker_remote_fallback");

    // 2a) `all --gpu remote`
    let out_blk_all = h.dir.join("out_cue_blk1_all");
    let o_all = Command::new(kb)
        .env("KLAW_RUST_ROOT", &h.rust_root)
        .env_remove("KLAW_GPU_REMOTE_URL")
        .args([
            "all",
            "--raw",
            &h.raw_law.to_string_lossy(),
            "--out",
            &out_blk_all.to_string_lossy(),
            "--date",
            "20261220",
            "--jobs",
            "1",
            "--no-lean",
            "--gpu",
            "remote",
            "--gpu-remote-url",
            &srv_always_online.base_url,
        ])
        .output()
        .unwrap();
    let all_log = combined_out(&o_all);
    assert!(
        o_all.status.success(),
        "Cue BLK-1 `all` run should complete via local fallback:\n{all_log}"
    );
    assert!(
        all_log.contains("[gpu][stderr] klaw-gpu remote: POST /v1/jobs HTTP 503; local fallback for 60s"),
        "worker stderr behind Stdio::null() was lost in `all`:\n{all_log}"
    );
    assert!(
        all_log.contains("remote_state=local-fallback")
            && all_log.contains("[5 sem][gpu] 경고:")
            && all_log.contains("POST /v1/jobs HTTP 503"),
        "[5 sem][gpu] failed to reflect worker runtime fallback when /v1/workers stayed online:\n{all_log}"
    );
    let all_st: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(out_blk_all.join("build_stages.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        all_st["gpu_remote_status"], "local-fallback",
        "build_stages.json stayed online despite worker runtime fallback: {all_st}"
    );
    assert!(
        all_st["gpu_remote_error"]
            .as_str()
            .unwrap_or("")
            .contains("POST /v1/jobs HTTP 503; local fallback for 60s"),
        "build_stages.json missing captured worker remote error: {all_st}"
    );

    // 2b) `full --gpu remote`
    let out_blk_full = h.dir.join("out_cue_blk1_full");
    let o_full = Command::new(kb)
        .env("KLAW_RUST_ROOT", &h.rust_root)
        .env_remove("KLAW_GPU_REMOTE_URL")
        .args([
            "full",
            "--snap",
            &h.snap.to_string_lossy(),
            "--out",
            &out_blk_full.to_string_lossy(),
            "--law-only",
            "--no-docs",
            "--no-trty",
            "--no-lean",
            "--date",
            "20261220",
            "--jobs",
            "1",
            "--gpu",
            "remote",
            "--gpu-remote-url",
            &srv_always_online.base_url,
        ])
        .output()
        .unwrap();
    let full_log = combined_out(&o_full);
    assert!(
        o_full.status.success(),
        "Cue BLK-1 `full` run failed:\n{full_log}"
    );
    let full_st: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(out_blk_full.join("build_status.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        full_st["gpu_remote_status"], "local-fallback",
        "full/build_status.json failed to propagate worker runtime fallback: {full_st}"
    );
    assert!(
        full_st["gpu_remote_error"]
            .as_str()
            .unwrap_or("")
            .contains("POST /v1/jobs HTTP 503"),
        "full/build_status.json missing captured worker remote error: {full_st}"
    );

    // 2c) `slice --gpu remote`
    let out_blk_slice = h.dir.join("out_cue_blk1_slice");
    let o_slice = Command::new(kb)
        .env("KLAW_RUST_ROOT", &h.rust_root)
        .env_remove("KLAW_GPU_REMOTE_URL")
        .args([
            "slice",
            "--base",
            &out_blk_full.join("law").to_string_lossy(),
            "--target",
            "0001",
            "--out",
            &out_blk_slice.to_string_lossy(),
            "--jobs",
            "1",
            "--no-lean",
            "--gpu",
            "remote",
            "--gpu-remote-url",
            &srv_always_online.base_url,
        ])
        .output()
        .unwrap();
    let slice_log = combined_out(&o_slice);
    assert!(
        o_slice.status.success(),
        "Cue BLK-1 `slice` run failed:\n{slice_log}"
    );
    let slice_st: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(out_blk_slice.join("build_status.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        slice_st["gpu_remote_status"], "local-fallback",
        "slice/build_status.json failed to propagate worker runtime fallback: {slice_st}"
    );
    assert!(
        slice_st["gpu_remote_error"]
            .as_str()
            .unwrap_or("")
            .contains("POST /v1/jobs HTTP 503"),
        "slice/build_status.json missing captured worker remote error: {slice_st}"
    );

    // 2d) Post-sem `[6 norm]` worker-only verification mismatch behind `Stdio::null()`
    h.set_mode("klaw-gpu", "worker_norm_verify_mismatch");
    let out_norm_worker = h.dir.join("out_cue_blk1_norm_worker");
    let o_nw = Command::new(kb)
        .env("KLAW_RUST_ROOT", &h.rust_root)
        .env_remove("KLAW_GPU_REMOTE_URL")
        .args([
            "all",
            "--raw",
            &h.raw_law.to_string_lossy(),
            "--out",
            &out_norm_worker.to_string_lossy(),
            "--date",
            "20261220",
            "--jobs",
            "1",
            "--no-lean",
            "--gpu",
            "remote",
            "--gpu-remote-url",
            &srv_always_online.base_url,
        ])
        .output()
        .unwrap();
    let nw_log = combined_out(&o_nw);
    assert!(o_nw.status.success(), "norm worker mismatch build failed:\n{nw_log}");
    let nw_st: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(out_norm_worker.join("build_stages.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(nw_st["gpu_remote_status"], "local-fallback");
    assert!(
        nw_st["gpu_remote_error"]
            .as_str()
            .unwrap_or("")
            .contains("verification mismatch (digest diff); remote dispatch disabled"),
        "norm worker mismatch behind Stdio::null() must flip build_stages.json to local-fallback: {nw_st}"
    );

    // 2e) Positive control: same real `Stdio::null()` worker boundary with `klaw-gpu` in `ok` mode
    //     keeps `online(cuda)` and `gpu_remote_error = null` with zero warnings.
    h.set_mode("klaw-gpu", "ok");
    let out_pos_ctrl = h.dir.join("out_cue_blk1_pos_ctrl");
    let o_pos = Command::new(kb)
        .env("KLAW_RUST_ROOT", &h.rust_root)
        .env_remove("KLAW_GPU_REMOTE_URL")
        .args([
            "all",
            "--raw",
            &h.raw_law.to_string_lossy(),
            "--out",
            &out_pos_ctrl.to_string_lossy(),
            "--date",
            "20261220",
            "--jobs",
            "1",
            "--no-lean",
            "--gpu",
            "remote",
            "--gpu-remote-url",
            &srv_always_online.base_url,
        ])
        .output()
        .unwrap();
    let pos_log = combined_out(&o_pos);
    assert!(o_pos.status.success(), "positive control failed:\n{pos_log}");
    assert!(
        pos_log.contains("remote_state=online(cuda)")
            && !pos_log.contains("[5 sem][gpu] 경고:")
            && !pos_log.contains("[gpu] 경고:"),
        "unexpected warning in positive control:\n{pos_log}"
    );
    let pos_st: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(out_pos_ctrl.join("build_stages.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(pos_st["gpu_remote_status"], "online(cuda)");
    assert!(pos_st["gpu_remote_error"].is_null());
}

#[cfg(unix)]
#[test]
fn inv10_1146_muse_validnb1_worker_sidecar_symlink_preemption_and_permissions() {
    use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
    use std::path::Path;
    use std::process::Stdio;

    let h = MockHarness::new("inv10_muse_validnb1_sidecar");
    let kb_buf = klaw_build_bin();
    let kb = kb_buf.as_path();
    let real_gpu = h
        .rust_root
        .join("target")
        .join("release")
        .join(format!("klaw-gpu{}", std::env::consts::EXE_SUFFIX));
    h.set_mode("klaw-gpu", "worker_remote_fallback");

    let sentinel = "VICTIM_SENTINEL_MUST_SURVIVE_SHIM_AND_BUILD\n";
    let victim = h.dir.join("victim_sentinel.txt");
    fs::write(&victim, sentinel).unwrap();
    let dangling_victim = h.dir.join("dangling_never_created.txt");

    // ─────────────────────────────────────────────────────────────────────────
    // Part 1: Direct subprocess shim boundary (`klaw-build worker` with Stdio::null() stderr)
    //         when `KLAW_GPU_WORKER_STDERR_LOG` is pre-planted with:
    //         (a) symlink to existing victim file -> must NOT truncate or append to victim,
    //         (b) dangling symlink -> must NOT create target file,
    //         (c) hardlink (nlink == 2) to victim file -> must NOT append to victim,
    //         (d) permissive 0644 file with expected ID -> must reject and leave untouched,
    //         (e) positive control: clean 0600 single-link file -> captures fallback stderr.
    // ─────────────────────────────────────────────────────────────────────────
    let run_worker_shim = |sidecar_log: &Path, expected_id: Option<&str>| {
        let mut cmd = Command::new(kb);
        cmd.arg("worker")
            .env("KLAW_GPU_REAL_BIN", &real_gpu)
            .env("KLAW_GPU_WORKER_STDERR_LOG", sidecar_log)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(eid) = expected_id {
            cmd.env("KLAW_GPU_WORKER_STDERR_ID", eid);
        } else {
            cmd.env_remove("KLAW_GPU_WORKER_STDERR_ID");
        }
        let mut child = cmd.spawn().expect("spawn klaw-build worker shim");
        {
            let mut sin = child.stdin.take().unwrap();
            let mut sout = child.stdout.take().unwrap();
            sin.write_all(&[b'K', b'G', b'W', b'1', 1u8, 0, 0, 0, 0]).unwrap();
            sin.flush().unwrap();
            let mut resp1 = [0u8; 10];
            sout.read_exact(&mut resp1).unwrap();
            assert_eq!(&resp1[0..4], b"KGR1");

            sin.write_all(&[b'K', b'G', b'W', b'1', 4u8, 0, 0, 0, 0]).unwrap();
            sin.flush().unwrap();
            let mut resp2 = [0u8; 10];
            sout.read_exact(&mut resp2).unwrap();
            assert_eq!(&resp2[0..4], b"KGR1");
        }
        let st = child.wait().unwrap();
        assert!(st.success(), "worker shim subprocess failed: {st}");
    };

    let sym_live = h.dir.join("preplanted_live_sym.log");
    symlink(&victim, &sym_live).unwrap();
    run_worker_shim(&sym_live, None);
    assert_eq!(
        fs::read_to_string(&victim).unwrap(),
        sentinel,
        "shim followed symlink and appended/clobbered victim file"
    );

    let sym_dangling = h.dir.join("preplanted_dangling_sym.log");
    symlink(&dangling_victim, &sym_dangling).unwrap();
    run_worker_shim(&sym_dangling, None);
    assert!(
        !dangling_victim.exists(),
        "shim created file through dangling symlink"
    );

    let hardlink_log = h.dir.join("preplanted_hardlink.log");
    fs::hard_link(&victim, &hardlink_log).unwrap();
    run_worker_shim(&hardlink_log, None);
    let _ = fs::remove_file(&hardlink_log);
    assert_eq!(
        fs::read_to_string(&victim).unwrap(),
        sentinel,
        "shim wrote through hardlinked (nlink=2) file"
    );

    let perm_0644 = h.dir.join("permissive_0644.log");
    fs::write(&perm_0644, "PERM_SENTINEL\n").unwrap();
    fs::set_permissions(&perm_0644, fs::Permissions::from_mode(0o644)).unwrap();
    let pmeta = fs::symlink_metadata(&perm_0644).unwrap();
    let pid_str = format!("{}:{}", pmeta.dev(), pmeta.ino());
    run_worker_shim(&perm_0644, Some(&pid_str));
    assert_eq!(
        fs::read_to_string(&perm_0644).unwrap(),
        "PERM_SENTINEL\n",
        "shim accepted world-readable 0644 sidecar when expected ID was bound"
    );

    // Positive control on direct shim subprocess with valid 0600 single-link file:
    let clean_0600 = h.dir.join("valid_0600_sidecar.log");
    fs::write(&clean_0600, "").unwrap();
    fs::set_permissions(&clean_0600, fs::Permissions::from_mode(0o600)).unwrap();
    let cmeta = fs::symlink_metadata(&clean_0600).unwrap();
    let cid_str = format!("{}:{}", cmeta.dev(), cmeta.ino());
    run_worker_shim(&clean_0600, Some(&cid_str));
    let captured = fs::read_to_string(&clean_0600).unwrap();
    assert!(
        captured.contains("klaw-gpu remote: POST /v1/jobs HTTP 503; local fallback for 60s"),
        "valid 0600 sidecar failed to capture worker stderr: {captured:?}"
    );

    // ─────────────────────────────────────────────────────────────────────────
    // Part 2: End-to-end `klaw-build all --gpu remote` with isolated `TMPDIR` containing
    //         pre-planted symlinks + live worker permission audit (0700 dir, 0600 file,
    //         nlink == 1, RAII cleanup after stage exit, victim untouched).
    // ─────────────────────────────────────────────────────────────────────────
    let isolated_tmp = h.dir.join("isolated_shared_tmp");
    fs::create_dir_all(&isolated_tmp).unwrap();
    for seq in 0..8 {
        let legacy = isolated_tmp.join(format!(
            "klaw_gpu_worker_stderr_{}_{}.log",
            std::process::id(),
            seq
        ));
        let _ = symlink(&victim, &legacy);
    }
    let audit_log = h.dir.join("live_sidecar_audit.log");
    let srv_online = MockRemoteWorkersServer::start_online_cuda();
    h.set_mode("klaw-sem", "ok");
    h.set_mode("klaw-norm", "ok");
    h.set_mode("klaw-gpu", "worker_remote_fallback");

    let out_e2e = h.dir.join("out_validnb1_e2e");
    let o_e2e = Command::new(kb)
        .env("TMPDIR", &isolated_tmp)
        .env("KLAW_TEST_AUDIT_SIDECAR_TMP", &audit_log)
        .env("KLAW_RUST_ROOT", &h.rust_root)
        .env_remove("KLAW_GPU_REMOTE_URL")
        .args([
            "all",
            "--raw",
            &h.raw_law.to_string_lossy(),
            "--out",
            &out_e2e.to_string_lossy(),
            "--date",
            "20261220",
            "--jobs",
            "1",
            "--no-lean",
            "--gpu",
            "remote",
            "--gpu-remote-url",
            &srv_online.base_url,
        ])
        .output()
        .unwrap();
    let e2e_txt = combined_out(&o_e2e);
    assert!(o_e2e.status.success(), "e2e run failed:\n{e2e_txt}");
    assert_eq!(
        fs::read_to_string(&victim).unwrap(),
        sentinel,
        "pre-planted TMPDIR symlinks clobbered victim during klaw-build all"
    );

    let audit_txt = fs::read_to_string(&audit_log).unwrap_or_default();
    assert!(
        audit_txt.contains("dir_is_dir=true|dir_mode=700|file_is_file=true|file_mode=600|nlink=1"),
        "live worker sidecar permissions must be 0700 dir + 0600 single-link file, got:\n{audit_txt}"
    );

    let leftover: Vec<_> = fs::read_dir(&isolated_tmp)
        .unwrap()
        .flatten()
        .filter(|e| {
            let n = e.file_name();
            let s = n.to_string_lossy();
            s.starts_with("klaw_gpu_worker_") && !s.starts_with("klaw_gpu_worker_stderr_")
        })
        .collect();
    assert!(
        leftover.is_empty(),
        "TempWorkerStderrLog left behind private sidecar dirs after build exit: {leftover:?}"
    );

    let st_json: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(out_e2e.join("build_stages.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(st_json["gpu_remote_status"], "local-fallback");
    assert!(
        st_json["gpu_remote_error"]
            .as_str()
            .unwrap_or("")
            .contains("POST /v1/jobs HTTP 503; local fallback for 60s"),
        "worker fallback stderr lost after sidecar hardening: {st_json}"
    );
}

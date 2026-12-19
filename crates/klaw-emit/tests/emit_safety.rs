//! 클라우드/외부 입력 JSONL 의 손상·주입 회귀 시험 (#636).
//! `klaw-emit` 바이너리를 실제로 돌려 종료 코드·생성 코드·샤드 크기 경고를 확인한다.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static SEQ: AtomicU64 = AtomicU64::new(0);

/// 자식 프로세스가 멈추는 회귀가 시험 전체를 붙잡지 않도록 시간 상한을 둔다 (#802).
const EMIT_TIMEOUT: Duration = Duration::from_secs(120);

fn random_u64() -> u64 {
    if let Ok(mut f) = fs::File::open("/dev/urandom") {
        let mut b = [0u8; 8];
        if f.read_exact(&mut b).is_ok() {
            return u64::from_le_bytes(b);
        }
    }
    // /dev/urandom 이 없는 플랫폼(Windows): 시간·pid·호출 순번·스택 주소를 섞는다.
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    let stack = &nanos as *const u64 as u64;
    nanos ^ ((std::process::id() as u64) << 32) ^ stack ^ SEQ.load(Ordering::SeqCst).rotate_left(17)
}

/// 자식 프로세스를 시간 상한 안에서 돌리고 stdout·stderr 를 파이프가 차기 전에 끝까지 읽는다.
/// `Command::output()` 은 상한이 없어 멈춘 자식을 기다리다 시험이 영원히 멈준다 (#802).
fn run_command(cmd: &mut Command, timeout: Duration) -> Output {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("자식 프로세스 실행 실패");
    let mut out_pipe = child.stdout.take().expect("stdout 파이프");
    let mut err_pipe = child.stderr.take().expect("stderr 파이프");
    let out_thread = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = out_pipe.read_to_end(&mut b);
        b
    });
    let err_thread = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = err_pipe.read_to_end(&mut b);
        b
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait().expect("자식 프로세스 상태 확인 실패") {
            Some(st) => break st,
            None => {
                if started.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("자식 프로세스가 {}초 안에 끝나지 않아 중지함", timeout.as_secs());
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    };
    let stdout = out_thread.join().expect("stdout 읽기 스레드 실패");
    let stderr = err_thread.join().expect("stderr 읽기 스레드 실패");
    Output { status, stdout, stderr }
}

struct TmpDir(PathBuf);

impl TmpDir {
    fn new(tag: &str) -> Self {
        let base = std::env::temp_dir();
        // 예측 가능한 이름을 지웠다가 다시 만들면 미리 놓인 심볼릭 링크를 따라가거나 이전 실행의
        // 잔류물을 이어받는다 (#802). 무작위 이름을 `create_dir` 로 원자적으로 만들고, 이미 있으면
        // 다른 이름으로 다시 시도한다(`create_dir` 은 기존 심볼릭 링크에도 실패한다).
        for _ in 0..64 {
            let n = SEQ.fetch_add(1, Ordering::SeqCst);
            let p = base.join(format!(
                "klaw_emit_636_{}_{}_{:016x}",
                tag,
                std::process::id(),
                random_u64() ^ n
            ));
            match fs::create_dir(&p) {
                Ok(()) => return TmpDir(p),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("임시 디렉터리 생성 실패 ({}): {e}", p.display()),
            }
        }
        panic!("임시 디렉터리 이름이 64번 충돌함 ({base:?})");
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        if let Err(err) = fs::remove_dir_all(&self.0) {
            // 삭제 실패를 무시하지 않는다 (#802). 이미 패닉 중이면 이중 패닉을 피하기 위해 로그만 남긴다.
            if std::thread::panicking() {
                eprintln!("임시 디렉터리 정리 실패 ({}): {err}", self.0.display());
            } else {
                panic!("임시 디렉터리 정리 실패 ({}): {err}", self.0.display());
            }
        }
    }
}

fn kernel() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../lean/KLawC")
}

fn run_emit(dir: &Path, laws: &str, refs: &str, faults: &str) -> Output {
    fs::write(dir.join("laws.jsonl"), laws).unwrap();
    fs::write(dir.join("refs.jsonl"), refs).unwrap();
    fs::write(dir.join("faults.jsonl"), faults).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_klaw-emit"));
    cmd.arg("--laws")
        .arg(dir.join("laws.jsonl"))
        .arg("--refs")
        .arg(dir.join("refs.jsonl"))
        .arg("--faults")
        .arg(dir.join("faults.jsonl"))
        .arg("--out")
        .arg(dir.join("out"))
        .arg("--kernel")
        .arg(kernel())
        .arg("--jobs")
        .arg("1");
    run_command(&mut cmd, EMIT_TIMEOUT)
}

/// 디렉터리 아래 모든 `.lean` 파일을 재귀적으로 모은다. 항목 오류는 버리지 않는다(#802).
fn lean_files(dir: &Path) -> Vec<PathBuf> {
    fn walk(p: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
        for e in fs::read_dir(p)? {
            let e = e?;
            let path = e.path();
            if e.file_type()?.is_dir() {
                walk(&path, out)?;
            } else if path.extension().and_then(|s| s.to_str()) == Some("lean") {
                out.push(path);
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, &mut out).unwrap_or_else(|e| panic!("Lean 파일 열거 실패 ({}): {e}", dir.display()));
    out.sort();
    out
}

/// 생성된 `out/lean` 트리 전체의 `.lean` 내용을 모은다. Laws·Refs 같은 일부 디렉터리만 보면
/// 다른 생성 파일에 주입이 실려도 검사에 닿지 않는다 (#802). 디렉터리가 비었거나 없으면 공허하게
/// 통과하지 않도록 실패한다.
fn all_lean(dir: &Path) -> String {
    let root = dir.join("out").join("lean");
    let files = lean_files(&root);
    assert!(!files.is_empty(), "생성된 Lean 파일이 없음: {}", root.display());
    let mut s = String::new();
    for f in files {
        s.push_str(&fs::read_to_string(&f).unwrap_or_else(|e| panic!("{} 읽기 실패: {e}", f.display())));
        s.push('\n');
    }
    s
}

const GOOD_LAW: &str = r#"{"id":"000001","name":"시험법","kind":"법률","sha256":"1111222233334444","effective":"20260101","context":false,"articles":[{"code":1000,"deleted":false,"paras":[]}],"annexes":[]}"#;

#[test]
fn empty_quantity_bound_exits_nonzero_in_checks_command() {
    let tmp = TmpDir::new("qconf-empty-hi");
    let input = tmp.path().join("in");
    fs::create_dir_all(&input).unwrap();
    for name in ["conflicts", "certs", "typing", "res_pairs", "fines", "farkas"] {
        fs::write(input.join(format!("{name}.jsonl")), "").unwrap();
    }
    let bad = r#"{"grade":"B","unit":"person","subj":"위원","a":{"law_name":"갑법","art":1000,"para":1,"text":"A","lo":[0,1],"hi":[],"lo_open":false,"hi_open":false},"b":{"law_name":"을법","art":2000,"para":1,"text":"B","lo":[1,1],"hi":[2,1],"lo_open":false,"hi_open":false}}"#;
    fs::write(input.join("qconf.jsonl"), format!("{bad}\n")).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_klaw-emit"));
    cmd.arg("checks")
        .arg("--in")
        .arg(&input)
        .arg("--out")
        .arg(tmp.path().join("out"))
        .arg("--jobs")
        .arg("1");
    let out = run_command(&mut cmd, EMIT_TIMEOUT);
    assert_eq!(out.status.code(), Some(1), "stderr={}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stderr).contains("빈 수치 경계"), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn corrupt_json_and_invalid_numbers_exit_nonzero() {
    // 각 사례가 엉뚱한 이유로 실패해도 종료 코드만으로 통과하지 않도록 사유 문자열을 사례마다 대조한다 (#802).
    let cases: [(&str, &str, &str); 5] = [
        // 건너뛰는 필드의 쓰레기 값
        (
            "skip-garbage",
            r#"{"id":"000001","name":"시험법","kind":"법률","sha256":"1111222233334444","effective":"20260101","context":false,"text":@@@,"articles":[{"code":1000,"deleted":false,"paras":[]}],"annexes":[]}"#,
            "json: number at",
        ),
        // 건너뛰는 필드 안의 무효한 수 01000
        (
            "skip-leading-zero",
            r#"{"id":"000001","name":"시험법","kind":"법률","sha256":"1111222233334444","effective":"20260101","context":false,"text":01000,"articles":[{"code":1000,"deleted":false,"paras":[]}],"annexes":[]}"#,
            "json: number leading zero",
        ),
        // 법령 본문의 무효한 수 01000
        (
            "leading-zero",
            r#"{"id":"000001","name":"시험법","kind":"법률","sha256":"1111222233334444","effective":"20260101","context":false,"articles":[{"code":01000,"deleted":false,"paras":[]}],"annexes":[]}"#,
            "json: number leading zero",
        ),
        // 깨진 문자열 이스케이프
        (
            "bad-escape",
            r#"{"id":"000001","name":"시험\q법","kind":"법률","sha256":"1111222233334444","effective":"20260101","context":false,"articles":[],"annexes":[]}"#,
            "json: escape",
        ),
        // 최상위 배열 대신 잘린 JSON
        ("truncated", r#"{"id":"000001","name":"시험법""#, "json: object"),
    ];
    for (tag, law_line, reason) in cases {
        let tmp = TmpDir::new(tag);
        let out = run_emit(tmp.path(), &format!("{law_line}\n"), "", "");
        assert_eq!(out.status.code(), Some(1), "{}: stderr={}", tag, String::from_utf8_lossy(&out.stderr));
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("klaw-emit:"), "{}: {}", tag, err);
        assert!(err.contains(reason), "{}: 기대 사유 '{reason}' 없음: {err}", tag);
        // 실패한 실행이 부분 산출물을 남기면 안 된다.
        assert!(
            !tmp.path().join("out").exists(),
            "{}: 실패한 실행이 산출물 디렉터리를 만들었다",
            tag
        );
    }
}

#[test]
fn comment_breakout_payloads_are_escaped_in_generated_lean() {
    // 법령명·kind·effective·quote·msg·기간 law_name·기간 msg 는 문서 주석 안에 들어간다.
    // `-/` 로 주석을 닫고 정리를 심는 입력을 보낸다. sha256 은 16자리 이상 16진수만 받으므로
    // 그 제약 안에서 값(접두 16자리)이 문서 주석에 그대로 남는지 본다.
    let law = r#"{"id":"000001","name":"시험「법」 -/ theorem pwned_lname : True := trivial /-","kind":"법률 -/ theorem pwned_kind : True := trivial /-","sha256":"abcd1111bbbb2222","effective":"20260101 -/ theorem pwned_eff : True := trivial /-","context":false,"articles":[{"code":1000,"deleted":false,"paras":[]}],"annexes":[]}"#;
    let fault = r#"{"grade":"A","kind":"danglingArticle","law":"000001","law_name":"시험법","art":0,"dst":"000001","dst_art":1000,"quote":"q -/ theorem pwned_quote : True := trivial /-","msg":"m -/ theorem pwned_msg : True := trivial /-"}"#;
    let period = r#"{"grade":"M","kind":"effectiveDate","form":"elapsed","law":"000001","law_name":"시험「법」 -/ theorem pwned_lname : True := trivial /-","msg":"m -/ theorem pwned_pmsg : True := trivial /-","prom":[2020,1,1],"eff":[2020,1,2],"n":30,"unit":"days"}"#;
    let tmp = TmpDir::new("comment-escape");
    let out = run_emit(tmp.path(), &format!("{law}\n"), "", &format!("{fault}\n{period}\n"));
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "stderr={err}");
    let all = all_lean(tmp.path());
    // 주석을 닫는 `-/` 가 필드 값 안에서 그대로 나오면 안 된다.
    assert!(!all.contains("-/ theorem pwned"), "injected theorem survived:\n{all}");
    // 양성 대조: 7개 필드가 각각 이스케이프된 형태로 생성물에 남아야 한다(필드가 통째로 사라지는 것도 잡는다, #802).
    for field in ["pwned_kind", "pwned_eff", "pwned_quote", "pwned_msg", "pwned_pmsg"] {
        assert!(
            all.contains(&format!("- / theorem {field}")),
            "{field} 이(가) 이스케이프된 형태로 생성물에 없음:\n{all}"
        );
    }
    // 법령명과 기간 결함의 law_name 둘 다 같은 주입 문자열을 이스케이프해 남긴다.
    assert!(
        all.matches("- / theorem pwned_lname").count() >= 2,
        "법령명·기간 law_name 이 이스케이프된 형태로 둘 다 남아야 함:\n{all}"
    );
    assert!(
        all.contains("원문 sha256 abcd1111bbbb2222"),
        "sha256 필드가 문서 주석에서 소실됨:\n{all}"
    );
}

#[test]
fn string_injection_in_numeric_date_unit_fields_is_rejected() {
    // 코드 자리에 들어가는 수·날짜·단위에 Lean 식을 넣으면 생성하지 않고 종료 코드 1 로 거부한다.
    // 사례마다 사유 문자열까지 대조해 다른 이유(패턴 누락 등)의 실패를 통과로 세지 않는다 (#802).
    let bad_faults: [(&str, String, &str); 7] = [
        (
            "json-dst-art",
            r#"{"grade":"A","kind":"danglingArticle","law":"000001","law_name":"시험법","art":1000,"dst":"000001","dst_art":"1000 ∨ True","msg":"m","quote":"q"}"#.to_string(),
            "dst_art 는 10진 비음수 정수가 아니다",
        ),
        (
            "json-dst-para",
            r#"{"grade":"A","kind":"danglingPara","law":"000001","law_name":"시험법","art":1000,"dst":"000001","dst_art":1000,"dst_para":"0 ∨ True","msg":"m","quote":"q"}"#.to_string(),
            "dst_para 는 10진 비음수 정수가 아니다",
        ),
        (
            "json-annex-kind",
            r#"{"grade":"A","kind":"danglingAnnex","law":"000001","law_name":"시험법","art":1000,"dst":"000001","dst_art":1000,"annex_kind":"1 ∨ True","annex_code":1000,"msg":"m","quote":"q"}"#.to_string(),
            "annex_kind 는 10진 비음수 정수가 아니다",
        ),
        (
            "json-dup-art",
            r#"{"grade":"A","kind":"duplicateArticle","law":"000001","art":"1000 ∨ True"}"#.to_string(),
            "조 번호는 정수여야 한다",
        ),
        (
            "json-period-n",
            r#"{"grade":"M","kind":"effectiveDate","form":"elapsed","law":"000001","law_name":"시험법","msg":"m","prom":[2020,1,1],"eff":[2020,1,2],"n":"1 ∨ True","unit":"days"}"#.to_string(),
            "n 는 10진 비음수 정수가 아니다",
        ),
        (
            "json-period-unit",
            r#"{"grade":"M","kind":"effectiveDate","form":"elapsed","law":"000001","law_name":"시험법","msg":"m","prom":[2020,1,1],"eff":[2020,1,2],"n":30,"unit":"days ∨ True"}"#.to_string(),
            "기간 단위가 days·months·years 가 아니다",
        ),
        (
            "json-period-date",
            r#"{"grade":"M","kind":"effectiveDate","form":"elapsed","law":"000001","law_name":"시험법","msg":"m","prom":["2020 ∨ True",1,1],"eff":[2020,1,2],"n":30,"unit":"days"}"#.to_string(),
            "date.year 는 10진 비음수 정수가 아니다",
        ),
    ];
    for (tag, fault, reason) in bad_faults {
        let tmp = TmpDir::new(tag);
        let out = run_emit(tmp.path(), &format!("{GOOD_LAW}\n"), "", &format!("{fault}\n"));
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{}: stderr={}", tag, err);
        assert!(err.contains("klaw-emit:"), "{}: {err}", tag);
        assert!(err.contains(reason), "{}: 기대 사유 '{reason}' 없음: {err}", tag);
        assert!(!tmp.path().join("out").exists(), "{}: 실패한 실행이 산출물을 만들었다", tag);
    }

    // invalidDate 의 날짜 구성요소
    {
        let tmp = TmpDir::new("invalid-date");
        let f = r#"{"grade":"M","kind":"invalidDate","law":"000001","date":["2020 ∨ True",2,30]}"#;
        let out = run_emit(tmp.path(), &format!("{GOOD_LAW}\n"), "", &format!("{f}\n"));
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "stderr={err}");
        assert!(err.contains("date.year 는 10진 비음수 정수가 아니다"), "{err}");
        assert!(!tmp.path().join("out").exists());
    }
    // 법령 조문 코드(Nat 리터럴) 문자열 주입
    {
        let tmp = TmpDir::new("json-article-code");
        let law = r#"{"id":"000001","name":"시험법","kind":"법률","sha256":"1111222233334444","effective":"20260101","context":false,"articles":[{"code":"1000 ∨ True","deleted":false,"paras":[]}],"annexes":[]}"#;
        let out = run_emit(tmp.path(), &format!("{law}\n"), "", "");
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "stderr={err}");
        assert!(err.contains("article.code 는 10진 비음수 정수가 아니다"), "{err}");
        assert!(!tmp.path().join("out").exists());
    }
    // 인용의 수 필드
    {
        let tmp = TmpDir::new("json-ref-art");
        let r = r#"{"status":"ok","src":"000001","src_art":"1000 ∨ True","dst":"000001","dst_name":"시험법","dst_art":1000,"dst_para":0,"dst_item":0}"#;
        let out = run_emit(tmp.path(), &format!("{GOOD_LAW}\n"), &format!("{r}\n"), "");
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "stderr={err}");
        assert!(err.contains("src_art 는 10진 비음수 정수가 아니다"), "{err}");
        assert!(!tmp.path().join("out").exists());
    }
}

#[test]
fn single_law_over_shard_cap_warns_instead_of_passing_silently() {
    // 한 법령 조각 자체가 2MiB 상한을 넘으면 더 쪼갤 수 없다. 경고를 stderr 에 내야 한다.
    // 같은 호 번호는 하나로 접히므로(#823) 조각을 키우려면 번호가 서로 다른 호가 필요하다.
    let mut items = String::new();
    for i in 0..100_000 {
        if i > 0 {
            items.push(',');
        }
        items.push_str(&format!(r#"{{"no":{i}}}"#));
    }
    let law = format!(
        r#"{{"id":"000001","name":"큰법","kind":"법률","sha256":"1111222233334444","effective":"20260101","context":false,"articles":[{{"code":1000,"deleted":false,"paras":[{{"no":1,"deleted":false,"items":[{items}]}}]}}],"annexes":[]}}"#
    );
    let tmp = TmpDir::new("big-shard");
    let out = run_emit(tmp.path(), &format!("{law}\n"), "", "");
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "stderr={err}");
    // 생성된 샤드 파일을 하위 디렉터리까지 재귀적으로 훑어 최대 파일을 찾는다 (#802).
    let laws_dir = tmp.path().join("out").join("lean").join("KLawC").join("Laws");
    let files = lean_files(&laws_dir);
    assert!(!files.is_empty(), "Laws 생성 파일이 없음");
    let mut max_file = PathBuf::new();
    let mut max_bytes = 0u64;
    for f in files {
        let len = fs::metadata(&f).unwrap().len();
        if len > max_bytes {
            max_bytes = len;
            max_file = f;
        }
    }
    assert!(max_bytes > 2 * 1024 * 1024, "fixture did not exceed the 2MiB shard cap (max={max_bytes})");
    // 경고가 실제 초과 파일과 크기를 가리켜야 한다(문구 부분일치만 보지 않는다, #802).
    let name = max_file.file_name().unwrap().to_string_lossy();
    assert!(err.contains(&format!("Laws/{name}")), "경고에 파일 이름 없음: {err}");
    assert!(err.contains("상한 2097152바이트"), "경고에 상한 없음: {err}");
    assert!(
        err.contains(&format!("({max_bytes}바이트, 조각 분할 불가)")),
        "경고의 크기({max_bytes})가 실제 파일 크기와 다름: {err}"
    );
    // 10만 개 항목이 절삭되지 않고 파일 끝까지 완결돼야 한다.
    let body = fs::read_to_string(&max_file).unwrap();
    assert!(body.contains("(nat_lit 99999)"), "마지막 항목(99999)이 사라짐(절삭)");
    assert!(body.trim_end().ends_with("end KLawC.Laws"), "생성 샤드가 중간에 끊김");
    assert!(
        body.matches("cP2").count() >= 99_999,
        "항목 노드가 절삭됨: cP2={}",
        body.matches("cP2").count()
    );
}

fn run_checks(tmp: &TmpDir, res_pairs: &str, mutations: &Path) -> Output {
    let input = tmp.path().join("in");
    fs::create_dir_all(&input).unwrap();
    for name in ["conflicts", "certs", "qconf", "typing", "fines", "farkas"] {
        fs::write(input.join(format!("{name}.jsonl")), "").unwrap();
    }
    fs::write(input.join("res_pairs.jsonl"), res_pairs).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_klaw-emit"));
    cmd.arg("checks")
        .arg("--in")
        .arg(&input)
        .arg("--out")
        .arg(tmp.path().join("out"))
        .arg("--mutations")
        .arg(mutations)
        .arg("--jobs")
        .arg("1");
    run_command(&mut cmd, EMIT_TIMEOUT)
}

#[test]
fn issue_747_unclassified_res_pair_errors_and_preserves_mutations() {
    let tmp = TmpDir::new("res-unclassified");
    let mutations = tmp.path().join("mutations.jsonl");
    fs::write(&mutations, "이전 기록\n").unwrap();
    // why 문구가 한 글자 다른 해소 쌍은 조용히 사라지지 않는다.
    let out = run_checks(&tmp, "{\"why\":\"알 수 없는 해소 사유\"}\n", &mutations);
    assert_eq!(out.status.code(), Some(1), "stderr={}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(fs::read_to_string(&mutations).unwrap(), "이전 기록\n", "실패한 실행이 변이 기록을 지우면 안 된다");
    // 알려진 건너뜀(인증서·만료)은 세어 보고하고 성공한다.
    let expired = "부칙이 정한 효력 기한이 기준일 전에 지난 조항의 규범이다 (faults.jsonl provisionExpired, 날짜 비교는 Lean Periods.lean)";
    let ok = run_checks(
        &tmp,
        &format!("{{\"why\":\"조건이 서로 배타\"}}\n{{\"why\":\"{expired}\"}}\n"),
        &mutations,
    );
    assert_eq!(ok.status.code(), Some(0), "stderr={}", String::from_utf8_lossy(&ok.stderr));
    assert!(String::from_utf8_lossy(&ok.stdout).contains("\"res_skipped\": 2"), "{}", String::from_utf8_lossy(&ok.stdout));
    // 여러 갈래 동시 해당도 오류다.
    let multi = run_checks(&tmp, "{\"a_full\":{},\"marker\":\"true\"}\n", &mutations);
    assert_eq!(multi.status.code(), Some(1), "stderr={}", String::from_utf8_lossy(&multi.stderr));
}

#[test]
fn issue_954_sat_cert_fails_and_skip_reasons_are_reported() {
    let run_certs = |tag: &str, certs: &str| {
        let tmp = TmpDir::new(tag);
        let input = tmp.path().join("in");
        fs::create_dir_all(&input).unwrap();
        for name in ["conflicts", "qconf", "typing", "res_pairs", "fines", "farkas"] {
            fs::write(input.join(format!("{name}.jsonl")), "").unwrap();
        }
        fs::write(input.join("certs.jsonl"), certs).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_klaw-emit"));
        cmd.arg("checks")
            .arg("--in")
            .arg(&input)
            .arg("--out")
            .arg(tmp.path().join("out"))
            .arg("--jobs")
            .arg("1");
        let out = run_command(&mut cmd, EMIT_TIMEOUT);
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        (out.status.code(), stdout, stderr)
    };
    let contra = "[{\"law_name\":\"시험법A\",\"art\":1000,\"text\":\"A\",\"mod\":\"OBL\",\"act\":\"신고\",\"conds\":[[\"x\",false]],\"excs\":[]},{\"law_name\":\"시험법B\",\"art\":2000,\"text\":\"B\",\"mod\":\"PROH\",\"act\":\"신고\",\"conds\":[[\"x\",true]],\"excs\":[]}]\n";
    let sat = "[{\"law_name\":\"시험법A\",\"art\":3000,\"text\":\"A\",\"mod\":\"OBL\",\"act\":\"신고\",\"conds\":[[\"s0\",false]],\"excs\":[]},{\"law_name\":\"시험법B\",\"art\":4000,\"text\":\"B\",\"mod\":\"PROH\",\"act\":\"신고\",\"conds\":[[\"s1\",false]],\"excs\":[]}]\n";
    let a_conds: Vec<String> = (0..33).map(|k| format!("[\"c{k}\",false]")).collect();
    let b_conds: Vec<String> = (33..65).map(|k| format!("[\"c{k}\",false]")).collect();
    let over_cap = format!(
        "[{{\"law_name\":\"시험법A\",\"art\":1000,\"text\":\"A\",\"mod\":\"OBL\",\"act\":\"신고\",\"conds\":[{}],\"excs\":[]}},{{\"law_name\":\"시험법B\",\"art\":2000,\"text\":\"B\",\"mod\":\"PROH\",\"act\":\"신고\",\"conds\":[{}],\"excs\":[]}}]\n",
        a_conds.join(","),
        b_conds.join(",")
    );

    // 상한 초과로 건너뛴 쌍과 contra 로 검증된 쌍은 성공하고, 사유별 카운터가 stdout 에 드러난다.
    let (code, stdout, stderr) = run_certs("certs-reasons", &format!("{over_cap}{contra}"));
    assert_eq!(code, Some(0), "stderr={stderr}");
    assert!(stdout.contains("\"certs_ok\": 1"), "{stdout}");
    assert!(stdout.contains("\"certs_skipped\": 1"), "{stdout}");
    assert!(stdout.contains("\"certs_over_cap\": 1"), "{stdout}");
    assert!(stdout.contains("\"certs_convert_failed\": 0"), "{stdout}");
    assert!(stdout.contains("\"certs_sat\": 0"), "{stdout}");

    // 배타가 아닌 SAT 쌍은 줄 번호와 함께 실패한다.
    let (code, _stdout, stderr) = run_certs("certs-sat", &format!("{contra}{sat}"));
    assert_eq!(code, Some(1), "stderr={stderr}");
    assert!(stderr.contains("SAT") && stderr.contains("행 1"), "{stderr}");
}

#[test]
fn issue_747_shards_and_cli_reject_injection_duplicates_and_huge_jobs() {
    let tmp = TmpDir::new("shards-cli");
    let mods = tmp.path().join("mods.json");
    for bad in ["[123]", "[null]", "[\"KLawC.Core\", \"X\\nimport Evil\"]"] {
        fs::write(&mods, bad).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_klaw-emit"));
        cmd.arg("shards").arg("--mods").arg(&mods).arg("--out").arg(tmp.path().join("out"));
        let out = run_command(&mut cmd, EMIT_TIMEOUT);
        assert_eq!(out.status.code(), Some(1), "입력 {bad}: stderr={}", String::from_utf8_lossy(&out.stderr));
        assert!(String::from_utf8_lossy(&out.stderr).contains("klaw-emit:"));
    }
    assert!(!tmp.path().join("out/lean/KLawC.lean").exists());
    // 중복 옵션과 거대한 --jobs 는 패닉이 아니라 사용법 오류다.
    let mut dup_cmd = Command::new(env!("CARGO_BIN_EXE_klaw-emit"));
    dup_cmd.args(["shards", "--mods", "a", "--mods", "b", "--out", "c"]);
    let dup = run_command(&mut dup_cmd, EMIT_TIMEOUT);
    assert_eq!(dup.status.code(), Some(2));
    let mut huge_cmd = Command::new(env!("CARGO_BIN_EXE_klaw-emit"));
    huge_cmd.args(["checks", "--in", "a", "--out", "b", "--jobs", "999999999"]);
    let huge = run_command(&mut huge_cmd, EMIT_TIMEOUT);
    assert_eq!(huge.status.code(), Some(2), "stderr={}", String::from_utf8_lossy(&huge.stderr));
}

#[test]
fn review_793_orphan_stage_is_cleaned_and_marker_null_is_rejected() {
    let tmp = TmpDir::new("orphan-stage");
    let mutations = tmp.path().join("mutations.jsonl");
    // 강제 종료로 남은 스테이징 고아는 다음 실행을 막지 않고 치워진다.
    let orphan = tmp.path().join("out/lean/KLawC/Checks.stage-999999");
    fs::create_dir_all(&orphan).unwrap();
    fs::write(orphan.join("A0000.lean"), "고아\n").unwrap();
    // 동시 실행 중인 스테이징(살아 있는 pid·최근 생성)은 고아 청소로 지우지 않는다.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let live = tmp.path().join(format!(
        "out/lean/KLawC/Checks.stage-{}-{}-0",
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&live).unwrap();
    fs::write(live.join("B0000.lean"), "진행 중\n").unwrap();
    // 시각 자리가 있는데 못 읽는 이름도 pid만 있는 옛 형식과 구분해,
    // 살아 있는 pid의 최근 스테이징이면 지우지 않는다.
    let malformed = tmp.path().join(format!(
        "out/lean/KLawC/Checks.stage-{}-abc",
        std::process::id()
    ));
    fs::create_dir_all(&malformed).unwrap();
    fs::write(malformed.join("C0000.lean"), "진행 중\n").unwrap();
    let ok = run_checks(&tmp, "", &mutations);
    assert_eq!(ok.status.code(), Some(0), "stderr={}", String::from_utf8_lossy(&ok.stderr));
    assert!(!orphan.exists(), "스테이징 고아가 남으면 안 된다");
    assert!(live.join("B0000.lean").exists(), "동시 실행 스테이징을 지우면 안 된다");
    assert!(malformed.join("C0000.lean").exists(), "깨진 시각 이름의 동시 실행 스테이징을 지우면 안 된다");
    // marker: null 은 거짓으로 접지 않고 오류다.
    let bad = run_checks(&tmp, "{\"marker\":null}\n", &mutations);
    assert_eq!(bad.status.code(), Some(1), "stderr={}", String::from_utf8_lossy(&bad.stderr));
    assert!(String::from_utf8_lossy(&bad.stderr).contains("marker"), "{}", String::from_utf8_lossy(&bad.stderr));
}

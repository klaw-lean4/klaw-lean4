//! 클라우드/외부 입력 JSONL 의 손상·주입 회귀 시험 (#636).
//! `klaw-emit` 바이너리를 실제로 돌려 종료 코드·생성 코드·샤드 크기 경고를 확인한다.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TmpDir(PathBuf);

impl TmpDir {
    fn new(tag: &str) -> Self {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let p = std::env::temp_dir().join(format!("klaw_emit_636_{}_{}_{}", tag, std::process::id(), n));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        TmpDir(p)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn kernel() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../lean/KLawC")
}

fn run_emit(dir: &Path, laws: &str, refs: &str, faults: &str) -> Output {
    fs::write(dir.join("laws.jsonl"), laws).unwrap();
    fs::write(dir.join("refs.jsonl"), refs).unwrap();
    fs::write(dir.join("faults.jsonl"), faults).unwrap();
    Command::new(env!("CARGO_BIN_EXE_klaw-emit"))
        .arg("--laws")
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
        .arg("1")
        .output()
        .unwrap()
}

fn all_lean(dir: &Path) -> String {
    fn walk(p: &Path, out: &mut String) {
        if p.is_dir() {
            for e in fs::read_dir(p).unwrap().flatten() {
                walk(&e.path(), out);
            }
        } else if p.extension().and_then(|s| s.to_str()) == Some("lean") {
            out.push_str(&fs::read_to_string(p).unwrap());
            out.push('\n');
        }
    }
    let mut s = String::new();
    walk(&dir.join("out").join("lean").join("KLawC").join("Laws"), &mut s);
    walk(&dir.join("out").join("lean").join("KLawC").join("Refs"), &mut s);
    for name in ["Dates.lean", "Periods.lean", "PenaltyTargets.lean"] {
        let p = dir.join("out").join("lean").join("KLawC").join(name);
        if p.exists() {
            s.push_str(&fs::read_to_string(p).unwrap());
            s.push('\n');
        }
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
    let out = Command::new(env!("CARGO_BIN_EXE_klaw-emit"))
        .arg("checks")
        .arg("--in")
        .arg(&input)
        .arg("--out")
        .arg(tmp.path().join("out"))
        .arg("--jobs")
        .arg("1")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "stderr={}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stderr).contains("빈 수치 경계"), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn corrupt_json_and_invalid_numbers_exit_nonzero() {
    let cases: [(&str, &str, &str); 5] = [
        // 건너뛰는 필드의 쓰레기 값
        ("skip-garbage", GOOD_LAW, ""),
        // 건너뛰는 필드 안의 무효한 수 01000
        ("skip-leading-zero", GOOD_LAW, ""),
        // 법령 본문의 무효한 수 01000
        (
            "leading-zero",
            r#"{"id":"000001","name":"시험법","kind":"법률","sha256":"1111222233334444","effective":"20260101","context":false,"articles":[{"code":01000,"deleted":false,"paras":[]}],"annexes":[]}"#,
            "",
        ),
        // 깨진 문자열 이스케이프
        (
            "bad-escape",
            r#"{"id":"000001","name":"시험\q법","kind":"법률","sha256":"1111222233334444","effective":"20260101","context":false,"articles":[],"annexes":[]}"#,
            "",
        ),
        // 최상위 배열 대신 잘린 JSON
        ("truncated", r#"{"id":"000001","name":"시험법""#, ""),
    ];
    for (tag, law, _) in cases {
        let tmp = TmpDir::new(tag);
        let law_line = match tag {
            "skip-garbage" => {
                // text 는 LAW_SKIP 에 든 건너뛰는 필드다. 그 안이 쓰레기여도 거부해야 한다.
                r#"{"id":"000001","name":"시험법","kind":"법률","sha256":"1111222233334444","effective":"20260101","context":false,"text":@@@,"articles":[{"code":1000,"deleted":false,"paras":[]}],"annexes":[]}"#
            }
            "skip-leading-zero" => {
                r#"{"id":"000001","name":"시험법","kind":"법률","sha256":"1111222233334444","effective":"20260101","context":false,"text":01000,"articles":[{"code":1000,"deleted":false,"paras":[]}],"annexes":[]}"#
            }
            _ => law,
        };
        let out = run_emit(tmp.path(), &format!("{law_line}\n"), "", "");
        assert_eq!(out.status.code(), Some(1), "{}: stderr={}", tag, String::from_utf8_lossy(&out.stderr));
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("klaw-emit:"), "{}: {}", tag, err);
    }
}

#[test]
fn comment_breakout_payloads_are_escaped_in_generated_lean() {
    // effective·sha256·kind 는 문서 주석 안에 들어간다. `-/` 로 주석을 닫고 정리를 심는 입력을 보낸다.
    let law = r#"{"id":"000001","name":"시험「법」 -/ theorem pwned_lname : True := trivial /-","kind":"법률","sha256":"abcd1111bbbb2222","effective":"20260101 -/ theorem pwned_eff : True := trivial /-","context":false,"articles":[{"code":1000,"deleted":false,"paras":[]}],"annexes":[]}"#;
    let fault = r#"{"grade":"A","kind":"danglingArticle","law":"000001","law_name":"시험법","art":0,"dst":"000001","dst_art":1000,"quote":"q -/ theorem pwned_quote : True := trivial /-","msg":"m -/ theorem pwned_msg : True := trivial /-"}"#;
    let period = r#"{"grade":"M","kind":"effectiveDate","form":"elapsed","law":"000001","law_name":"시험「법」 -/ theorem pwned_lname : True := trivial /-","msg":"m -/ theorem pwned_pmsg : True := trivial /-","prom":[2020,1,1],"eff":[2020,1,2],"n":30,"unit":"days"}"#;
    let tmp = TmpDir::new("comment-escape");
    let out = run_emit(tmp.path(), &format!("{law}\n"), "", &format!("{fault}\n{period}\n"));
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "stderr={err}");
    let all = all_lean(tmp.path());
    // 주석을 닫는 `-/` 가 필드 값 안에서 그대로 나오면 안 된다.
    assert!(!all.contains("-/ theorem pwned"), "injected theorem survived:\n{all}");
    assert!(!all.contains("-/theorem pw"), "injected sha256 comment termination survived:\n{all}");
    assert!(all.contains("- / theorem pwned_eff"), "effective was not escaped: missing escaped form");
}

#[test]
fn string_injection_in_numeric_date_unit_fields_is_rejected() {
    // 코드 자리에 들어가는 수·날짜·단위에 Lean 식을 넣으면 생성하지 않고 종료 코드 1 로 거부한다.
    let bad_faults: [(&str, String); 7] = [
        (
            "json-dst-art",
            r#"{"grade":"A","kind":"danglingArticle","law":"000001","dst":"000001","dst_art":"1000 ∨ True"}"#.to_string(),
        ),
        (
            "json-dst-para",
            r#"{"grade":"A","kind":"danglingPara","law":"000001","dst":"000001","dst_art":1000,"dst_para":"0 ∨ True"}"#.to_string(),
        ),
        (
            "json-annex-kind",
            r#"{"grade":"A","kind":"danglingAnnex","law":"000001","dst":"000001","dst_art":0,"annex_kind":"1 ∨ True","annex_code":1000}"#.to_string(),
        ),
        (
            "json-dup-art",
            r#"{"grade":"A","kind":"duplicateArticle","law":"000001","art":"1000 ∨ True"}"#.to_string(),
        ),
        (
            "json-period-n",
            r#"{"grade":"M","kind":"effectiveDate","form":"elapsed","law":"000001","law_name":"시험법","msg":"m","prom":[2020,1,1],"eff":[2020,1,2],"n":"1 ∨ True","unit":"days"}"#.to_string(),
        ),
        (
            "json-period-unit",
            r#"{"grade":"M","kind":"effectiveDate","form":"elapsed","law":"000001","law_name":"시험법","msg":"m","prom":[2020,1,1],"eff":[2020,1,2],"n":30,"unit":"days ∨ True"}"#.to_string(),
        ),
        (
            "json-period-date",
            r#"{"grade":"M","kind":"effectiveDate","form":"elapsed","law":"000001","law_name":"시험법","msg":"m","prom":["2020 ∨ True",1,1],"eff":[2020,1,2],"n":30,"unit":"days"}"#.to_string(),
        ),
    ];
    for (tag, fault) in bad_faults {
        let tmp = TmpDir::new(tag);
        let out = run_emit(tmp.path(), &format!("{GOOD_LAW}\n"), "", &format!("{fault}\n"));
        assert_eq!(out.status.code(), Some(1), "{}: stderr={}", tag, String::from_utf8_lossy(&out.stderr));
    }

    // invalidDate 의 날짜 구성요소
    {
        let tmp = TmpDir::new("invalid-date");
        let f = r#"{"grade":"M","kind":"invalidDate","law":"000001","date":["2020 ∨ True",2,30]}"#;
        let out = run_emit(tmp.path(), &format!("{GOOD_LAW}\n"), "", &format!("{f}\n"));
        assert_eq!(out.status.code(), Some(1), "stderr={}", String::from_utf8_lossy(&out.stderr));
    }
    // 법령 조문 코드(Nat 리터럴) 문자열 주입
    {
        let tmp = TmpDir::new("json-article-code");
        let law = r#"{"id":"000001","name":"시험법","kind":"법률","sha256":"1111222233334444","effective":"20260101","context":false,"articles":[{"code":"1000 ∨ True","deleted":false,"paras":[]}],"annexes":[]}"#;
        let out = run_emit(tmp.path(), &format!("{law}\n"), "", "");
        assert_eq!(out.status.code(), Some(1), "stderr={}", String::from_utf8_lossy(&out.stderr));
    }
    // 인용의 수 필드
    {
        let tmp = TmpDir::new("json-ref-art");
        let r = r#"{"status":"ok","src":"000001","src_art":"1000 ∨ True","dst":"000001","dst_name":"시험법","dst_art":1000,"dst_para":0,"dst_item":0}"#;
        let out = run_emit(tmp.path(), &format!("{GOOD_LAW}\n"), &format!("{r}\n"), "");
        assert_eq!(out.status.code(), Some(1), "stderr={}", String::from_utf8_lossy(&out.stderr));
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
    assert!(err.contains("경고") && err.contains("상한"), "missing shard-cap warning: {err}");
    let mut max_bytes = 0usize;
    let laws_dir = tmp.path().join("out").join("lean").join("KLawC").join("Laws");
    for e in fs::read_dir(laws_dir).unwrap().flatten() {
        max_bytes = max_bytes.max(fs::metadata(e.path()).unwrap().len() as usize);
    }
    assert!(max_bytes > 2 * 1024 * 1024, "fixture did not exceed the 2MiB shard cap (max={max_bytes})");
}

fn run_checks(tmp: &TmpDir, res_pairs: &str, mutations: &Path) -> Output {
    let input = tmp.path().join("in");
    fs::create_dir_all(&input).unwrap();
    for name in ["conflicts", "certs", "qconf", "typing", "fines", "farkas"] {
        fs::write(input.join(format!("{name}.jsonl")), "").unwrap();
    }
    fs::write(input.join("res_pairs.jsonl"), res_pairs).unwrap();
    Command::new(env!("CARGO_BIN_EXE_klaw-emit"))
        .arg("checks")
        .arg("--in")
        .arg(&input)
        .arg("--out")
        .arg(tmp.path().join("out"))
        .arg("--mutations")
        .arg(mutations)
        .arg("--jobs")
        .arg("1")
        .output()
        .unwrap()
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
        let out = Command::new(env!("CARGO_BIN_EXE_klaw-emit"))
            .arg("checks")
            .arg("--in")
            .arg(&input)
            .arg("--out")
            .arg(tmp.path().join("out"))
            .arg("--jobs")
            .arg("1")
            .output()
            .unwrap();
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
        let out = Command::new(env!("CARGO_BIN_EXE_klaw-emit"))
            .arg("shards").arg("--mods").arg(&mods).arg("--out").arg(tmp.path().join("out"))
            .output().unwrap();
        assert_ne!(out.status.code(), Some(0), "입력 {bad} 를 받아들이면 안 된다");
    }
    assert!(!tmp.path().join("out/lean/KLawC.lean").exists());
    // 중복 옵션과 거대한 --jobs 는 패닉이 아니라 사용법 오류다.
    let dup = Command::new(env!("CARGO_BIN_EXE_klaw-emit"))
        .args(["shards", "--mods", "a", "--mods", "b", "--out", "c"])
        .output().unwrap();
    assert_eq!(dup.status.code(), Some(2));
    let huge = Command::new(env!("CARGO_BIN_EXE_klaw-emit"))
        .args(["checks", "--in", "a", "--out", "b", "--jobs", "999999999"])
        .output().unwrap();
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

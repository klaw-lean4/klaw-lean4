//! #875 재현: checks 렌더러 경계, 확정·샤드·스테이징, Periods·조 코드·구조 중복,
//! NaN·표기 정규화, 입력·출력 겹침, 권한·FIFO·트랜잭션.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TmpDir(PathBuf);

impl TmpDir {
    fn new(tag: &str) -> Self {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let p = std::env::temp_dir().join(format!("klaw_emit_875_{}_{}_{}", tag, std::process::id(), n));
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

fn bin() -> &'static str {
    static P: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    P.get_or_init(|| std::env::var("CARGO_BIN_EXE_klaw-emit").unwrap())
}

fn kernel() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../lean/KLawC")
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn one_art() -> &'static str {
    r#"{"code":1000,"deleted":false,"paras":[]}"#
}

fn law_with(id: &str, name: &str, kind: &str, context: &str, articles: &str) -> String {
    format!(
        r#"{{"id":"{id}","name":"{name}","kind":"{kind}","sha256":"1111222233334444","effective":"20260101","context":{context},"articles":[{articles}],"annexes":[]}}"#
    )
}

fn good_law() -> String {
    law_with("000001", "시험법", "법률", "false", one_art())
}

fn run_emit(dir: &Path, laws: &str, refs: &str, faults: &str) -> Output {
    fs::write(dir.join("laws.jsonl"), laws).unwrap();
    fs::write(dir.join("refs.jsonl"), refs).unwrap();
    fs::write(dir.join("faults.jsonl"), faults).unwrap();
    Command::new(bin())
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

fn run_checks_files(tmp: &TmpDir, files: &[(&str, &str)], mutations: Option<&Path>) -> Output {
    let input = tmp.path().join("in");
    fs::create_dir_all(&input).unwrap();
    for name in ["conflicts", "certs", "qconf", "typing", "res_pairs", "fines", "farkas"] {
        let mut text = String::new();
        for (k, v) in files {
            if *k == name {
                text.push_str(v);
            }
        }
        fs::write(input.join(format!("{name}.jsonl")), text).unwrap();
    }
    let mut c = Command::new(bin());
    c.arg("checks")
        .arg("--in")
        .arg(&input)
        .arg("--out")
        .arg(tmp.path().join("out"))
        .arg("--jobs")
        .arg("1");
    if let Some(m) = mutations {
        c.arg("--mutations").arg(m);
    }
    c.output().unwrap()
}

fn run_shards(dir: &Path, mods_json: &str) -> Output {
    let mods = dir.join("mods.json");
    fs::write(&mods, mods_json).unwrap();
    Command::new(bin())
        .arg("shards")
        .arg("--mods")
        .arg(&mods)
        .arg("--out")
        .arg(dir.join("out"))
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
            if let Ok(t) = fs::read_to_string(p) {
                out.push_str(&t);
                out.push('\n');
            }
        }
    }
    let mut s = String::new();
    walk(&dir.join("out/lean/KLawC/Laws"), &mut s);
    walk(&dir.join("out/lean/KLawC/Refs"), &mut s);
    for name in ["Dates.lean", "Periods.lean"] {
        let p = dir.join("out/lean/KLawC").join(name);
        if let Ok(t) = fs::read_to_string(&p) {
            s.push_str(&t);
            s.push('\n');
        }
    }
    s
}

const WIN_WHY: &str = "의무·허용의 기간·금액 구간 안에 금지의 구간 밖인 값이 있다: 그 값으로 이행하면 둘 다 지킨다 (Lean Restrict.inW, 증인 값을 커널이 계산)";

// ------------------------------------------------------------ checks 렌더러

#[test]
fn checks_reject_nonboolean_condition_flags_and_empty_or_missing_bounds() {
    let tmp = TmpDir::new("flag-cond");
    let conflict = r#"{"grade":"C","kind":"의무-금지","scope":"같은 위계","subj":"위원","act":"행위A","a_full":{"law_name":"갑법","art":1000,"text":"A","mod":"OBL","act":"행위A","conds":[["x","false"]],"excs":[]},"b_full":{"law_name":"을법","art":2000,"text":"B","mod":"PROH","act":"행위A","conds":[],"excs":[]}}"#;
    let out = run_checks_files(&tmp, &[("conflicts", &format!("{conflict}\n"))], None);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));

    let tmp = TmpDir::new("flag-cert");
    let cert = r#"[{"law_name":"갑법","art":1000,"text":"A","mod":"OBL","act":"행위A","conds":[["x",2]],"excs":[]},{"law_name":"을법","art":2000,"text":"B","mod":"PROH","act":"행위A","conds":[],"excs":[]}]"#;
    let out = run_checks_files(&tmp, &[("certs", &format!("{cert}\n"))], None);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));

    // 역전 구간·열린 점 구간·lo_open 누락
    let base = |a_extra: &str| {
        format!(
            r#"{{"grade":"B","unit":"person","subj":"위원","a":{{"law_name":"갑법","art":1000,"para":1,"text":"A",{a_extra}}},"b":{{"law_name":"을법","art":2000,"para":1,"text":"B","lo":[1,1],"hi":[2,1],"lo_open":false,"hi_open":false}}}}"#
        )
    };
    for (tag, extra) in [
        ("reversed", r#""lo":[5,1],"hi":[3,1],"lo_open":false,"hi_open":false"#),
        ("open-point", r#""lo":[3,1],"hi":[3,1],"lo_open":true,"hi_open":false"#),
        ("missing-open", r#""lo":[0,1],"hi":[2,1]"#),
    ] {
        let tmp = TmpDir::new(tag);
        let row = base(extra);
        let out = run_checks_files(&tmp, &[("qconf", &format!("{row}\n"))], None);
        assert_eq!(out.status.code(), Some(1), "{tag}: {}", stderr(&out));
    }
}

#[test]
fn checks_reject_reversed_window_and_missing_deleg_atoms_and_null_acts() {
    let tmp = TmpDir::new("window-rev");
    let row = format!(
        r#"{{"why":"{WIN_WHY}","win":{{"kind":"기간","pos":"a","neg":"b","wa":[0,10],"wb":[20,10],"t":5}},"a":{{"law":"갑법","art":"제1조","text":"A"}},"b":{{"law":"을법","art":"제2조","text":"B"}}}}"#
    );
    let out = run_checks_files(&tmp, &[("res_pairs", &format!("{row}\n"))], None);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).contains("역전"), "{}", stderr(&out));

    // 정상 창은 Lean 이 받는 `(some 상한)` 꼴로 생성된다(#875 CI 회귀).
    let tmp_ok = TmpDir::new("window-ok");
    let ok_row = format!(
        r#"{{"why":"{WIN_WHY}","win":{{"kind":"기간","pos":"a","neg":"b","wa":[0,10],"wb":[20,null],"t":5}},"a":{{"law":"갑법","art":"제1조","text":"A"}},"b":{{"law":"을법","art":"제2조","text":"B"}}}}"#
    );
    let out = run_checks_files(&tmp_ok, &[("res_pairs", &format!("{ok_row}\n"))], None);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let i_lean = fs::read_to_string(tmp_ok.path().join("out/lean/KLawC/Checks/I0000.lean")).unwrap();
    assert!(i_lean.contains("inW 0 (some 10) 5 = true"), "{i_lean}");
    assert!(i_lean.contains("inW 20 none 5 = false"), "{i_lean}");

    let fit_row = |deleg: &str, conds: &str| {
        format!(
            r#"{{"why":"적합 해소","act":"행위A","a_full":{{"law_name":"갑법","art":1000,"text":"A","mod":"OBL","act":"행위A","conds":{conds},"excs":[],"deleg":{deleg}}},"b_full":{{"law_name":"을법","art":2000,"text":"B","mod":"PROH","act":"행위A","conds":[],"excs":[]}}}}"#
        )
    };
    for (tag, deleg, conds) in [
        ("empty-deleg", "[]", "[]"),
        ("null-deleg", "null", "[]"),
        ("not-in-conds", r#"["D"]"#, "[]"),
    ] {
        let tmp = TmpDir::new(tag);
        let row = fit_row(deleg, conds);
        let out = run_checks_files(&tmp, &[("res_pairs", &format!("{row}\n"))], None);
        assert_eq!(out.status.code(), Some(1), "{tag}: {}", stderr(&out));
    }
    let tmp = TmpDir::new("deleg-ok");
    let row = fit_row(r#"["D"]"#, r#"[["D",false]]"#);
    let out = run_checks_files(&tmp, &[("res_pairs", &format!("{row}\n"))], None);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));

    // act null + 규범 act 누락
    let tmp = TmpDir::new("act-null");
    let conflict = r#"{"grade":"C","kind":"의무-금지","scope":"같은 위계","subj":"위원","act":null,"a_full":{"law_name":"갑법","art":1000,"text":"A","mod":"OBL","conds":[],"excs":[]},"b_full":{"law_name":"을법","art":2000,"text":"B","mod":"PROH","conds":[],"excs":[]}}"#;
    let out = run_checks_files(&tmp, &[("conflicts", &format!("{conflict}\n"))], None);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));

    // 조건 원자 null
    let tmp = TmpDir::new("atom-null");
    let conflict = r#"{"grade":"C","kind":"의무-금지","scope":"같은 위계","subj":"위원","act":"행위A","a_full":{"law_name":"갑법","art":1000,"text":"A","mod":"OBL","act":"행위A","conds":[[null,false]],"excs":[]},"b_full":{"law_name":"을법","art":2000,"text":"B","mod":"PROH","act":"행위A","conds":[],"excs":[]}}"#;
    let out = run_checks_files(&tmp, &[("conflicts", &format!("{conflict}\n"))], None);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
}

#[test]
fn checks_reject_missing_law_delegates_and_farkas_without_constraints_and_bad_labels() {
    let tmp = TmpDir::new("local-deleg");
    let typing = r#"{"level":5,"mod":"OBL","law_name":"조례","art":1000,"text":"T","local":{"addr":"resident","art_basis":false,"purpose_basis":false,"hortatory":false,"all_readings":true}}"#;
    let out = run_checks_files(&tmp, &[("typing", &format!("{typing}\n"))], None);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));

    let tmp = TmpDir::new("farkas-cons");
    let fk = r#"{"lin":[[[1,0],0]],"lam":["1"],"constraints":[]}"#;
    let out = run_checks_files(&tmp, &[("farkas", &format!("{fk}\n"))], None);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));

    for (tag, art, item) in [("art-1", "1", "0"), ("art-bool", "true", "0"), ("item-1", "1000", "1")] {
        let tmp = TmpDir::new(tag);
        let conflict = format!(
            r#"{{"grade":"C","kind":"의무-금지","scope":"같은 위계","subj":"위원","act":"행위A","a_full":{{"law_name":"갑법","art":{art},"item":{item},"text":"A","mod":"OBL","act":"행위A","conds":[],"excs":[]}},"b_full":{{"law_name":"을법","art":2000,"text":"B","mod":"PROH","act":"행위A","conds":[],"excs":[]}}}}"#
        );
        let out = run_checks_files(&tmp, &[("conflicts", &format!("{conflict}\n"))], None);
        assert_eq!(out.status.code(), Some(1), "{tag}: {}", stderr(&out));
    }
}

// ------------------------------------------------------------ checks 확정·샤드·스테이징

#[test]
#[cfg(unix)]
fn checks_does_not_swallow_checks_dir_read_error() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TmpDir::new("checks-readdir-perm");
    let checks = tmp.path().join("out/lean/KLawC/Checks");
    fs::create_dir_all(&checks).unwrap();
    fs::set_permissions(&checks, fs::Permissions::from_mode(0o000)).unwrap();
    let readable = fs::read_dir(&checks).is_ok();
    let out = run_checks_files(&tmp, &[], None);
    fs::set_permissions(&checks, fs::Permissions::from_mode(0o755)).unwrap();
    if !readable {
        assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    }
}

#[test]
#[cfg(unix)]
fn checks_certs_second_read_mismatch_is_an_error_not_a_silent_skip() {
    let cert_line = |text: &str| {
        // x 를 조건으로 요구하는 a, y 를 조건으로 요구하는 b, 그리고 (¬x ∨ ¬y) 절을 더해
        // contra 로는 잡히지 않는 UNSAT 해소 쌍을 만든다(둘째 읽기까지 진행해야 한다, #954).
        format!(
            r#"[{{"law_name":"갑법","art":1000,"text":"{text}","mod":"OBL","act":"행위A","conds":[["x",false]],"excs":[]}},{{"law_name":"을법","art":2000,"text":"B","mod":"PROH","act":"행위A","conds":[["y",false]],"excs":[]}},[["x",true],["y",true]]]"#
        )
    };
    // 첫 읽기와 둘째 읽기 사이에 certs.jsonl 이 절단되거나 내용이 바뀌는 경우를
    // FIFO 의 두 번 여는 쓰기로 결정적으로 만든다.
    for (tag, second) in [("truncated", "".to_string()), ("changed", cert_line("A2"))] {
        let tmp = TmpDir::new(tag);
        let input = tmp.path().join("in");
        fs::create_dir_all(&input).unwrap();
        for name in ["conflicts", "qconf", "typing", "res_pairs", "fines", "farkas"] {
            fs::write(input.join(format!("{name}.jsonl")), "").unwrap();
        }
        let fifo = input.join("certs.jsonl");
        let st = Command::new("mkfifo").arg(&fifo).status().unwrap();
        assert!(st.success());
        let first_file = tmp.path().join("first.txt");
        let second_file = tmp.path().join("second.txt");
        fs::write(&first_file, format!("{}\n", cert_line("A"))).unwrap();
        fs::write(&second_file, &second).unwrap();
        // 첫 읽기가 닫힌 뒤에야 둘째 열기를 하도록 잠깐 쉰다(열린 읽기 끝이 있으면
        // 둘째 쓰기 열기가 막히지 않고 먼저 지나갈 수 있다).
        let mut writer = Command::new("sh")
            .arg("-c")
            .arg(r#"cat "$1" > "$3"; sleep 0.2; cat "$2" > "$3""#)
            .arg("sh")
            .arg(&first_file)
            .arg(&second_file)
            .arg(&fifo)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let out = Command::new(bin())
            .arg("checks")
            .arg("--in")
            .arg(&input)
            .arg("--out")
            .arg(tmp.path().join("out"))
            .arg("--jobs")
            .arg("1")
            .output()
            .unwrap();
        let _ = writer.kill();
        let _ = writer.wait();
        assert_eq!(out.status.code(), Some(1), "{tag}: {}", stderr(&out));
        assert!(stderr(&out).contains("certs.jsonl"), "{tag}: {}", stderr(&out));
    }
}

#[test]
fn checks_replaces_symlink_modules_and_symbols_and_keeps_live_legacy_stage() {
    let tmp = TmpDir::new("checks-symlink");
    let qconf = r#"{"grade":"B","unit":"person","subj":"위원","a":{"law_name":"갑법","art":1000,"para":1,"text":"A","lo":[0,1],"hi":[1,1],"lo_open":false,"hi_open":false},"b":{"law_name":"을법","art":2000,"para":1,"text":"B","lo":[2,1],"hi":[3,1],"lo_open":false,"hi_open":false}}"#;
    let out = run_checks_files(&tmp, &[("qconf", &format!("{qconf}\n"))], None);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let q = tmp.path().join("out/lean/KLawC/Checks/Q0000.lean");
    let sym = tmp.path().join("out/check_symbols.json");
    assert!(q.is_file() && sym.is_file());
    let q_text = fs::read_to_string(&q).unwrap();
    let sym_text = fs::read_to_string(&sym).unwrap();

    let q_target = tmp.path().join("q_target.lean");
    fs::write(&q_target, &q_text).unwrap();
    fs::remove_file(&q).unwrap();
    std::os::unix::fs::symlink(&q_target, &q).unwrap();
    let sym_target = tmp.path().join("sym_target.json");
    fs::write(&sym_target, &sym_text).unwrap();
    fs::remove_file(&sym).unwrap();
    std::os::unix::fs::symlink(&sym_target, &sym).unwrap();

    // 살아 있는 pid 만 있는 옛 형식 스테이징은 지우지 않는다.
    let live = tmp.path().join(format!("out/lean/KLawC/Checks.stage-{}", std::process::id()));
    fs::create_dir_all(&live).unwrap();
    fs::write(live.join("A0000.lean"), "진행 중\n").unwrap();
    let out = run_checks_files(&tmp, &[("qconf", &format!("{qconf}\n"))], None);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(fs::symlink_metadata(&q).unwrap().file_type().is_file(), "모듈 심볼릭 링크가 남았다");
    assert!(fs::symlink_metadata(&sym).unwrap().file_type().is_file(), "심볼 심볼릭 링크가 남았다");
    assert_eq!(fs::read_to_string(&q_target).unwrap(), q_text);
    assert_eq!(fs::read_to_string(&sym_target).unwrap(), sym_text);
    assert!(live.join("A0000.lean").exists(), "살아 있는 pid 의 옛 형식 스테이징을 지웠다");

    // 비UTF-8 이름의 낡은 .lean 도 정리한다.
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        let bad = tmp
            .path()
            .join("out/lean/KLawC/Checks")
            .join(std::ffi::OsString::from_vec(b"X\xff.lean".to_vec()));
        fs::write(&bad, "stale\n").unwrap();
        let out = run_checks_files(&tmp, &[("qconf", &format!("{qconf}\n"))], None);
        assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
        assert!(fs::symlink_metadata(&bad).is_err(), "비UTF-8 낡은 모듈이 남았다");
    }
}

#[test]
fn checks_reject_mutations_overlapping_inputs_symbols_and_modules_and_restore_legacy_bak() {
    let tmp = TmpDir::new("mut-overlap");
    let qconf = r#"{"grade":"B","unit":"person","subj":"위원","a":{"law_name":"갑법","art":1000,"para":1,"text":"A","lo":[0,1],"hi":[1,1],"lo_open":false,"hi_open":false},"b":{"law_name":"을법","art":2000,"para":1,"text":"B","lo":[2,1],"hi":[3,1],"lo_open":false,"hi_open":false}}"#;
    let input = tmp.path().join("in");
    fs::create_dir_all(&input).unwrap();
    for name in ["conflicts", "certs", "qconf", "typing", "res_pairs", "fines", "farkas"] {
        fs::write(input.join(format!("{name}.jsonl")), "").unwrap();
    }
    let qconf_row = format!("{qconf}\n");
    fs::write(input.join("qconf.jsonl"), &qconf_row).unwrap();
    let conflicts_before = fs::read_to_string(input.join("conflicts.jsonl")).unwrap();

    // 변이 출력이 입력 파일과 같다
    let out = run_checks_files(&tmp, &[("qconf", &qconf_row)], Some(&input.join("conflicts.jsonl")));
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert_eq!(fs::read_to_string(input.join("conflicts.jsonl")).unwrap(), conflicts_before);

    // 변이 출력이 심볼·모듈 자리와 같다
    let out = run_checks_files(&tmp, &[("qconf", &qconf_row)], Some(&tmp.path().join("out/check_symbols.json")));
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let out = run_checks_files(&tmp, &[("qconf", &qconf_row)], Some(&tmp.path().join("out/lean/KLawC/Checks/Q0000.lean")));
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));

    // 예전 확정이 남긴 `.bak-*` 는 다음 실행이 되돌리고 새 확정 내용으로 바꾼다.
    let checks = tmp.path().join("out/lean/KLawC/Checks");
    fs::create_dir_all(&checks).unwrap();
    let bak = checks.join("Q0000.lean.bak-999999-123-0-0");
    fs::write(&bak, "old-bak\n").unwrap();
    let out = run_checks_files(&tmp, &[("qconf", &qconf_row)], None);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(!bak.exists(), "백업이 남았다");
    let all_bak = fs::read_dir(&checks)
        .unwrap()
        .flatten()
        .any(|e| e.file_name().to_string_lossy().contains(".bak-"));
    assert!(!all_bak, "Checks 에 .bak 파일이 남았다");
}

#[test]
fn shards_validate_inputs_guard_overlap_and_do_not_apply_partially() {
    let tmp = TmpDir::new("shards");
    let shards_dir = tmp.path().join("out/lean/KLawC/Shards");
    fs::create_dir_all(&shards_dir).unwrap();
    fs::write(shards_dir.join("S000.lean"), "old-shard\n").unwrap();
    let top = tmp.path().join("out/lean/KLawC.lean");
    fs::write(&top, "import old\n").unwrap();

    for bad in [
        r#"["KLawC.Core","KLawC.Theories","KLawC.Shards.S000"]"#,
        r#"["KLawC.Core","KLawC.Theories","KLawC.AuditCmd"]"#,
        r#"["KLawC.Core"]"#,
        r#"[]"#,
    ] {
        let out = run_shards(tmp.path(), bad);
        assert_eq!(out.status.code(), Some(1), "{bad}: {}", stderr(&out));
        assert_eq!(fs::read_to_string(&top).unwrap(), "import old\n");
        assert_eq!(fs::read_to_string(shards_dir.join("S000.lean")).unwrap(), "old-shard\n");
    }

    // 모듈 목록 파일이 출력 트리 안(최상위 KLawC.lean)이면 읽은 뒤 덮어쓰지 않는다.
    let overlap = tmp.path().join("out/lean/KLawC.lean");
    fs::write(&overlap, r#"["KLawC.Core","KLawC.Theories"]"#).unwrap();
    let out = Command::new(bin())
        .arg("shards")
        .arg("--mods")
        .arg(&overlap)
        .arg("--out")
        .arg(tmp.path().join("out"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert_eq!(
        fs::read_to_string(&overlap).unwrap(),
        r#"["KLawC.Core","KLawC.Theories"]"#
    );

    // 최상위 출력 자리가 디렉터리면 샤드를 먼저 바꾸지 않고 실패한다.
    fs::write(&top, "import old\n").unwrap();
    fs::remove_file(&top).unwrap();
    fs::create_dir_all(&top).unwrap();
    let out = run_shards(tmp.path(), r#"["KLawC.Core","KLawC.Theories","KLawC.Laws.B000"]"#);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert_eq!(fs::read_to_string(shards_dir.join("S000.lean")).unwrap(), "old-shard\n");
    fs::remove_dir_all(&top).unwrap();

    // 성공하면 새 샤드·최상위를 쓰고 낡은 샤드를 지운다.
    let out = run_shards(tmp.path(), r#"["KLawC.Core","KLawC.Theories","KLawC.Laws.B000"]"#);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let top_text = fs::read_to_string(&top).unwrap();
    assert!(top_text.contains("import KLawC.Core") && top_text.contains("import KLawC.Shards.S000"), "{top_text}");
    let s_text = fs::read_to_string(shards_dir.join("S000.lean")).unwrap();
    assert!(s_text.contains("import KLawC.AuditCmd") && s_text.contains("import KLawC.Laws.B000"), "{s_text}");
    assert!(!shards_dir.join("S999.lean").exists());
}

// ------------------------------------------------------------ Periods·조 코드·구조·플래그

#[test]
fn emit_periods_reject_invalid_dates_bad_mark_and_unknown_or_misnamed_laws() {
    let law = good_law();
    let eff = |prom: &str, eff: &str| {
        format!(
            r#"{{"grade":"M","kind":"effectiveDate","form":"elapsed","law":"000001","law_name":"시험법","msg":"m","prom":{prom},"eff":{eff},"n":30,"unit":"days"}}"#
        )
    };
    for (tag, f) in [
        ("bad-prom", eff("[2026,13,40]", "[2026,3,1]")),
        ("bad-eff", eff("[2026,1,1]", "[2026,2,30]")),
        ("missing-law", eff("[2026,1,1]", "[2026,1,2]").replace("\"law\":\"000001\"", "\"law\":\"999999\"")),
        ("wrong-name", eff("[2026,1,1]", "[2026,1,2]").replace("\"law_name\":\"시험법\"", "\"law_name\":\"다른법\"")),
    ] {
        let tmp = TmpDir::new(tag);
        let out = run_emit(tmp.path(), &format!("{law}\n"), "", &format!("{f}\n"));
        assert_eq!(out.status.code(), Some(1), "{tag}: {}", stderr(&out));
    }

    let pe = |mark: &str| {
        format!(
            r#"{{"grade":"M","kind":"provisionExpired","law":"000001","law_name":"시험법","expires":[2020,1,1],"basis":[2026,1,1],"prom":[2019,1,1],"mark":{mark},"msg":"m"}}"#
        )
    };
    for (tag, m) in [("mark-zero", "0"), ("mark-false", "false"), ("mark-empty-list", "[]"), ("mark-empty-str", "\"\"")] {
        let tmp = TmpDir::new(tag);
        let out = run_emit(tmp.path(), &format!("{law}\n"), "", &format!("{}\n", pe(m)));
        assert_eq!(out.status.code(), Some(1), "{tag}: {}", stderr(&out));
    }
    let tmp = TmpDir::new("mark-null-ok");
    let out = run_emit(tmp.path(), &format!("{law}\n"), "", &format!("{}\n", pe("null")));
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(all_lean(tmp.path()).contains("theorem p_"));

    // 생산자 인용문 표기(공백 제거)가 실제 이름과 같은 키면 통과한다.
    let tmp = TmpDir::new("period-ws-name");
    let ws_law = law_with("000001", "시험 법", "법률", "false", one_art());
    let ws = eff("[2026,1,1]", "[2026,1,2]");
    let out = run_emit(tmp.path(), &format!("{ws_law}\n"), "", &format!("{ws}\n"));
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));

    // 인용 dst_name 도 공백 표기 차이는 해소기 이름 키로 같은 이름으로 보고,
    // 주석에는 실제 법령 이름을 쓴다.
    let tmp = TmpDir::new("ref-ws-name");
    let ws_laws = format!(
        "{}\n{}\n",
        law_with("000001", "시험 법", "법률", "false", one_art()),
        law_with("000002", "시험 법", "법률", "false", one_art())
    );
    let ws_rows = r#"{"status":"ok","src":"000001","src_art":1000,"dst":"000002","dst_name":"시험법","dst_art":1000,"dst_para":0,"dst_item":0}"#;
    let out = run_emit(tmp.path(), &ws_laws, &format!("{ws_rows}\n"), "");
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let ws_all = all_lean(tmp.path());
    assert!(ws_all.contains("「시험 법」"), "실제 법령 이름이 쓰이지 않았다: {ws_all}");
}

#[test]
fn emit_rejects_out_of_range_article_codes_unvalidated_coordinates_and_duplicate_children() {
    // 법령 조 코드 999
    let tmp = TmpDir::new("law-art-999");
    let l = law_with("000001", "시험법", "법률", "false", r#"{"code":999,"deleted":false,"paras":[]}"#);
    let out = run_emit(tmp.path(), &format!("{l}\n"), "", "");
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));

    // 인용 src_art 0 / dst_art 999
    for (tag, src_art, dst_art) in [("src0", "0", "1000"), ("dst999", "1000", "999")] {
        let tmp = TmpDir::new(tag);
        let r = format!(
            r#"{{"status":"ok","src":"000001","src_art":{src_art},"dst":"000001","dst_name":"시험법","dst_art":{dst_art},"dst_para":0,"dst_item":0}}"#
        );
        let out = run_emit(tmp.path(), &format!("{}\n", good_law()), &format!("{r}\n"), "");
        assert_eq!(out.status.code(), Some(1), "{tag}: {}", stderr(&out));
    }

    // 결함 dst_art 0 / 999
    for (tag, dst_art) in [("fault-dst0", "0"), ("fault-dst999", "999")] {
        let tmp = TmpDir::new(tag);
        let f = format!(
            r#"{{"grade":"A","kind":"danglingArticle","law":"000001","art":1000,"dst":"000001","dst_art":{dst_art},"msg":"x","quote":"y"}}"#
        );
        let out = run_emit(tmp.path(), &format!("{}\n", good_law()), "", &format!("{f}\n"));
        assert_eq!(out.status.code(), Some(1), "{tag}: {}", stderr(&out));
    }

    // 결함의 안 쓰는 좌표 필드도 형식 검사
    for (tag, extra) in [
        ("f-para-x", r#""para":"x""#),
        ("f-dstpara-list", r#""dst_para":[]"#),
        ("f-dstitem-dict", r#""dst_item":{}"#),
    ] {
        let tmp = TmpDir::new(tag);
        let f = format!(
            r#"{{"grade":"A","kind":"danglingArticle","law":"000001","art":1000,"dst":"000001","dst_art":1000,{extra},"msg":"x","quote":"y"}}"#
        );
        let out = run_emit(tmp.path(), &format!("{}\n", good_law()), "", &format!("{f}\n"));
        assert_eq!(out.status.code(), Some(1), "{tag}: {}", stderr(&out));
    }
    let tmp = TmpDir::new("dup-dstart-x");
    let f = r#"{"grade":"A","kind":"duplicateArticle","law":"000001","art":1000,"dst_art":"x","msg":"x"}"#;
    let out = run_emit(tmp.path(), &format!("{}\n", good_law()), "", &format!("{f}\n"));
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));

    // 문자열 "0" dst_para 는 정수 0 과 같은 항 무관 명제다
    let tmp = TmpDir::new("dstpara-str0");
    let f = r#"{"grade":"A","kind":"danglingItem","law":"000001","art":1000,"dst":"000001","dst_art":1000,"dst_para":"0","dst_item":1000,"msg":"x","quote":"y"}"#;
    let out = run_emit(tmp.path(), &format!("{}\n", good_law()), "", &format!("{f}\n"));
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let all = all_lean(tmp.path());
    assert!(all.contains(".hasItemAny 1000 1000"), "{all}");
    assert!(!all.contains(".livePara"), "{all}");

    // 같은 번호 항·호가 서로 다른 구조를 합치지 않는다
    let dup_para = r#"{"code":1000,"deleted":false,"paras":[{"no":1,"deleted":false,"items":[{"no":1}]},{"no":1,"deleted":false,"items":[{"no":2}]}]}"#;
    let tmp = TmpDir::new("dup-para-conflict");
    let l = law_with("000001", "시험법", "법률", "false", dup_para);
    let out = run_emit(tmp.path(), &format!("{l}\n"), "", "");
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));

    let dup_item = r#"{"code":1000,"deleted":false,"paras":[{"no":1,"deleted":false,"items":[{"no":1,"subs":[{"no":1}]},{"no":1,"subs":[{"no":2}]}]}]}"#;
    let tmp = TmpDir::new("dup-item-conflict");
    let l = law_with("000001", "시험법", "법률", "false", dup_item);
    let out = run_emit(tmp.path(), &format!("{l}\n"), "", "");
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
}

#[test]
fn emit_rejects_all_context_empty_meta_numbers_for_flags_huge_nats_and_bad_kernel_tree() {
    // 전부 문맥 전용
    let tmp = TmpDir::new("all-context");
    let ctx_law = law_with("000001", "문맥법", "법률", "true", one_art());
    let out = run_emit(tmp.path(), &format!("{ctx_law}\n"), "", "");
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(!tmp.path().join("out/lean/lakefile.toml").exists());

    // 빈 이름·법종·시행일·조문 목록
    let bad_laws = [
        ("empty-name", good_law().replace("\"name\":\"시험법\"", "\"name\":\"\"")),
        ("empty-kind", good_law().replace("\"kind\":\"법률\"", "\"kind\":\"\"")),
        ("empty-eff", good_law().replace("\"effective\":\"20260101\"", "\"effective\":\"\"")),
        ("empty-articles", law_with("000001", "시험법", "법률", "false", "")),
        ("context-num", good_law().replace("\"context\":false", "\"context\":2")),
        (
            "deleted-float",
            law_with(
                "000001",
                "시험법",
                "법률",
                "false",
                r#"{"code":1000,"deleted":0.5,"paras":[]}"#,
            ),
        ),
        (
            "huge-code",
            law_with(
                "000001",
                "시험법",
                "법률",
                "false",
                &format!(r#"{{"code":"{}","deleted":false,"paras":[]}}"#, "1".repeat(70)),
            ),
        ),
    ];
    for (tag, law) in bad_laws {
        let tmp = TmpDir::new(tag);
        let out = run_emit(tmp.path(), &format!("{law}\n"), "", "");
        assert_eq!(out.status.code(), Some(1), "{tag}: {}", stderr(&out));
    }

    // 결함 kernel 숫자
    let tmp = TmpDir::new("kernel-num");
    let f = r#"{"grade":"M","kernel":-1,"kind":"danglingArticle","law":"000001","art":1000,"dst":"000001","dst_art":9999,"msg":"x","quote":"y"}"#;
    let out = run_emit(tmp.path(), &format!("{}\n", good_law()), "", &format!("{f}\n"));
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));

    // 기간 n 거대 Nat
    let tmp = TmpDir::new("huge-period-n");
    let f = format!(
        r#"{{"grade":"M","kind":"effectiveDate","form":"elapsed","law":"000001","law_name":"시험법","msg":"m","prom":[2020,1,1],"eff":[2020,1,2],"n":"{}","unit":"days"}}"#,
        "9".repeat(70)
    );
    let out = run_emit(tmp.path(), &format!("{}\n", good_law()), "", &format!("{f}\n"));
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));

    // 커널 루트 추가 .lean 과 하위 심볼릭 링크 디렉터리
    let mk_kernel = |tag: &str| {
        let tmp = TmpDir::new(tag);
        let k = tmp.path().join("kernel");
        fs::create_dir_all(k.join("Core")).unwrap();
        fs::create_dir_all(k.join("Theories")).unwrap();
        for f in ["Core.lean", "Theories.lean", "AuditCmd.lean"] {
            fs::write(k.join(f), "-- 시험\n").unwrap();
        }
        fs::write(k.join("Core/Refs.lean"), "-- 시험\n").unwrap();
        fs::write(k.join("Theories/Fit.lean"), "-- 시험\n").unwrap();
        fs::write(tmp.path().join("laws.jsonl"), format!("{}\n", good_law())).unwrap();
        fs::write(tmp.path().join("refs.jsonl"), "").unwrap();
        fs::write(tmp.path().join("faults.jsonl"), "").unwrap();
        (tmp, k)
    };
    let (tmp, k) = mk_kernel("kernel-extra-root");
    fs::write(k.join("Extra.lean"), "-- 추가\n").unwrap();
    let out = Command::new(bin())
        .arg("--laws").arg(tmp.path().join("laws.jsonl"))
        .arg("--refs").arg(tmp.path().join("refs.jsonl"))
        .arg("--faults").arg(tmp.path().join("faults.jsonl"))
        .arg("--out").arg(tmp.path().join("out"))
        .arg("--kernel").arg(&k)
        .arg("--jobs").arg("1")
        .output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    fs::remove_file(k.join("Extra.lean")).unwrap();
    #[cfg(unix)]
    {
        let real = tmp.path().join("linked-dir");
        fs::create_dir_all(&real).unwrap();
        std::os::unix::fs::symlink(&real, k.join("Core/Linked")).unwrap();
        let out = Command::new(bin())
            .arg("--laws").arg(tmp.path().join("laws.jsonl"))
            .arg("--refs").arg(tmp.path().join("refs.jsonl"))
            .arg("--faults").arg(tmp.path().join("faults.jsonl"))
            .arg("--out").arg(tmp.path().join("out"))
            .arg("--kernel").arg(&k)
            .arg("--jobs").arg("1")
            .output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    }
}

// ------------------------------------------------------------ NaN·표기 정규화·겹침·권한

#[test]
fn nan_is_rejected_as_any_key_and_float_symbol_is_canonical() {
    // 인용 대상 NaN
    let tmp = TmpDir::new("ref-nan");
    let r = r#"{"status":"ok","src":"000001","src_art":1000,"dst":NaN,"dst_name":"시험법","dst_art":1000,"dst_para":0,"dst_item":0}"#;
    let out = run_emit(tmp.path(), &format!("{}\n", good_law()), &format!("{r}\n"), "");
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));

    // 결함 대상 NaN
    let tmp = TmpDir::new("fault-nan");
    let f = r#"{"grade":"A","kind":"danglingArticle","law":"000001","art":1000,"dst":NaN,"dst_art":1000,"msg":"x","quote":"y"}"#;
    let out = run_emit(tmp.path(), &format!("{}\n", good_law()), "", &format!("{f}\n"));
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));

    // 원자 NaN
    let tmp = TmpDir::new("atom-nan");
    let conflict = r#"{"grade":"C","kind":"의무-금지","scope":"같은 위계","subj":"위원","act":"행위A","a_full":{"law_name":"갑법","art":1000,"text":"A","mod":"OBL","act":"행위A","conds":[[NaN,false]],"excs":[]},"b_full":{"law_name":"을법","art":2000,"text":"B","mod":"PROH","act":"행위A","conds":[],"excs":[]}}"#;
    let out = run_checks_files(&tmp, &[("conflicts", &format!("{conflict}\n"))], None);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));

    // 심볼 JSON 은 1.50 과 1.5 를 한 원자·정규 표기로 합친다(같은 원자의 반대 조건이라 contra 로 검증된다).
    let tmp = TmpDir::new("sym-float");
    let cert = |a_val: &str| {
        format!(
            r#"[{{"law_name":"갑법","art":1000,"text":"A","mod":"OBL","act":"행위A","conds":[[{a_val},false]],"excs":[]}},{{"law_name":"을법","art":2000,"text":"B","mod":"PROH","act":"행위A","conds":[[1.5,true]],"excs":[]}}]"#
        )
    };
    let rows = format!("{}\n{}\n", cert("1.50"), cert("1.5"));
    let out = run_checks_files(&tmp, &[("certs", &rows)], None);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let sym = fs::read_to_string(tmp.path().join("out/check_symbols.json")).unwrap();
    assert!(sym.contains("\"0\": 1.5"), "{sym}");
    assert!(!sym.contains("1.50"), "{sym}");
    assert!(!sym.contains("\"1\": "), "같은 원자가 번호 둘로 갈렸다: {sym}");
}

#[test]
fn emit_rejects_mods_inside_output_and_dates_removal_directory_before_writing() {
    let tmp = TmpDir::new("emit-mods-overlap");
    let mods = tmp.path().join("out/lean/KLawC.lean");
    fs::write(tmp.path().join("laws.jsonl"), format!("{}\n", good_law())).unwrap();
    fs::write(tmp.path().join("refs.jsonl"), "").unwrap();
    fs::write(tmp.path().join("faults.jsonl"), "").unwrap();
    let out = Command::new(bin())
        .arg("--laws").arg(tmp.path().join("laws.jsonl"))
        .arg("--refs").arg(tmp.path().join("refs.jsonl"))
        .arg("--faults").arg(tmp.path().join("faults.jsonl"))
        .arg("--out").arg(tmp.path().join("out"))
        .arg("--mods").arg(&mods)
        .arg("--kernel").arg(kernel())
        .arg("--jobs").arg("1")
        .output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(!mods.exists(), "출력 트리 안 --mods 경로를 막지 않았다");

    // Dates.lean 제거 대상이 디렉터리이면 다른 출력을 쓰기 전에 멈춘다.
    let tmp = TmpDir::new("dates-dir");
    let out = run_emit(tmp.path(), &format!("{}\n", good_law()), "", "");
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let lake_before = fs::read_to_string(tmp.path().join("out/lean/lakefile.toml")).unwrap();
    let dates_dir = tmp.path().join("out/lean/KLawC/Dates.lean");
    fs::create_dir_all(&dates_dir).unwrap();
    fs::write(dates_dir.join("keep.txt"), "x").unwrap();
    let out = run_emit(tmp.path(), &format!("{}\n", good_law()), "", "");
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(dates_dir.is_dir());
    assert_eq!(fs::read_to_string(tmp.path().join("out/lean/lakefile.toml")).unwrap(), lake_before);
}

#[test]
#[cfg(unix)]
fn output_permissions_drop_special_bits_and_non_regular_outputs_are_rejected() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TmpDir::new("perm-special");
    let f1 = r#"{"grade":"M","kind":"invalidDate","law":"000001","date":[2026,2,30]}"#;
    let f2 = r#"{"grade":"M","kind":"invalidDate","law":"000001","date":[2026,2,31]}"#;
    let out = run_emit(tmp.path(), &format!("{}\n", good_law()), "", &format!("{f1}\n"));
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let dates = tmp.path().join("out/lean/KLawC/Dates.lean");
    match fs::set_permissions(&dates, fs::Permissions::from_mode(0o4600)) {
        Ok(()) => {
            let out = run_emit(tmp.path(), &format!("{}\n", good_law()), "", &format!("{f2}\n"));
            assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
            let mode = fs::metadata(&dates).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{mode:o}");
            assert_eq!(mode & 0o7000, 0, "특수 비트가 새 파일에 이어졌다: {mode:o}");
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            use std::io::Write;
            let msg = format!(
                "SKIP: setuid 비트 설정이 차단된 환경(예: RestrictSUIDSGID=yes)이라 특수 비트 검증만 건너뜀: {e}\n"
            );
            // cargo test 는 통과한 시험의 stdout/stderr 를 캡처해 숨긴다. scripts/check.sh
            // 출력에 건너뜀을 남기려면 캡처를 거치지 않는 /dev/stderr 로 직접 쓴다.
            let wrote = std::fs::OpenOptions::new()
                .write(true)
                .open("/dev/stderr")
                .and_then(|mut f| f.write_all(msg.as_bytes()));
            if wrote.is_err() {
                eprint!("{msg}");
            }
        }
        Err(e) => panic!("set_permissions(0o4600) 실패: {e}"),
    }

    // 출력 자리가 FIFO 면 읽기에서 멈추지 않고 오류다.
    let tmp = TmpDir::new("fifo-out");
    let lean = tmp.path().join("out/lean");
    fs::create_dir_all(&lean).unwrap();
    let fifo = lean.join("lakefile.toml");
    let st = Command::new("mkfifo").arg(&fifo).status().unwrap();
    assert!(st.success());
    let out = run_emit(tmp.path(), &format!("{}\n", good_law()), "", "");
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));

    // --mods 자리가 FIFO 면 읽기에서 멈추지 않고 오류다.
    let tmp = TmpDir::new("fifo-mods");
    let mods_fifo = tmp.path().join("mods.json");
    let st = Command::new("mkfifo").arg(&mods_fifo).status().unwrap();
    assert!(st.success());
    fs::write(tmp.path().join("laws.jsonl"), format!("{}\n", good_law())).unwrap();
    fs::write(tmp.path().join("refs.jsonl"), "").unwrap();
    fs::write(tmp.path().join("faults.jsonl"), "").unwrap();
    let out = Command::new(bin())
        .arg("--laws").arg(tmp.path().join("laws.jsonl"))
        .arg("--refs").arg(tmp.path().join("refs.jsonl"))
        .arg("--faults").arg(tmp.path().join("faults.jsonl"))
        .arg("--out").arg(tmp.path().join("out"))
        .arg("--mods").arg(&mods_fifo)
        .arg("--kernel").arg(kernel())
        .arg("--jobs").arg("1")
        .output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
}

#[test]
fn string_deleg_requires_positive_cond_and_mutations_reject_lean_root() {
    // 단일 문자열 deleg 도 conds 에 양의 조건([atom, false])으로 들어 있어야
    // Fit.fit_resolves 전제가 성립한다(#875).
    let fit_str = |conds: &str| {
        format!(
            r#"{{"why":"적합 해소","act":"행위A","a_full":{{"law_name":"갑법","art":1000,"text":"A","mod":"OBL","act":"행위A","conds":{conds},"excs":[],"deleg":"대통령령으로 정한다"}},"b_full":{{"law_name":"을법","art":2000,"text":"B","mod":"PROH","act":"행위A","conds":[],"excs":[]}}}}"#
        )
    };
    let tmp_bad = TmpDir::new("str-deleg-missing-cond");
    let out_bad = run_checks_files(&tmp_bad, &[("res_pairs", &format!("{}\n", fit_str("[]")))], None);
    assert_eq!(out_bad.status.code(), Some(1), "{}", stderr(&out_bad));
    assert!(stderr(&out_bad).contains("conds"), "{}", stderr(&out_bad));

    let tmp_neg = TmpDir::new("str-deleg-neg-cond");
    let out_neg = run_checks_files(
        &tmp_neg,
        &[("res_pairs", &format!("{}\n", fit_str(r#"[["대통령령으로 정한다",true]]"#)))],
        None,
    );
    assert_eq!(out_neg.status.code(), Some(1), "{}", stderr(&out_neg));

    let tmp_ok = TmpDir::new("str-deleg-with-cond");
    let out_ok = run_checks_files(
        &tmp_ok,
        &[("res_pairs", &format!("{}\n", fit_str(r#"[["대통령령으로 정한다",false]]"#)))],
        None,
    );
    assert_eq!(out_ok.status.code(), Some(0), "{}", stderr(&out_ok));

    // --mutations 가 Checks 밖의 출력 lean 트리(KLawC.lean 등)를 덮어쓰는 것도 거부한다.
    let row = format!(
        r#"{{"why":"{WIN_WHY}","win":{{"kind":"기간","pos":"a","neg":"b","wa":[0,10],"wb":[20,30],"t":5}},"a":{{"law":"갑법","art":"제1조","text":"A"}},"b":{{"law":"을법","art":"제2조","text":"B"}}}}"#
    );
    let tmp_mut = TmpDir::new("mut-lean-root");
    let out_mut = run_checks_files(
        &tmp_mut,
        &[("res_pairs", &format!("{row}\n"))],
        Some(&tmp_mut.path().join("out/lean/KLawC.lean")),
    );
    assert_eq!(out_mut.status.code(), Some(1), "{}", stderr(&out_mut));
}

#[test]
fn emit_rejects_whitespace_only_meta_and_unreferenced_context_dup_mismatch() {
    for (tag, bad_law) in [
        ("ws-name", good_law().replace("\"name\":\"시험법\"", "\"name\":\"   \"")),
        ("ws-kind", good_law().replace("\"kind\":\"법률\"", "\"kind\":\" \\t \"")),
        ("ws-eff", good_law().replace("\"effective\":\"20260101\"", "\"effective\":\"  \"")),
    ] {
        let t = TmpDir::new(tag);
        let o = run_emit(t.path(), &format!("{bad_law}\n"), "", "");
        assert_eq!(o.status.code(), Some(1), "{tag}: {}", stderr(&o));
    }

    // 참조되지 않은 문맥 법령(context: true)도 check_law 에서 중복 항·호 구조 불일치를 거부한다.
    let dup_ctx_art = r#"{"code":1000,"deleted":false,"paras":[{"no":1,"deleted":false,"items":[{"no":1}]},{"no":1,"deleted":false,"items":[{"no":2}]}]}"#;
    let t_ctx = TmpDir::new("ctx-dup-para");
    let o_ctx = run_emit(
        t_ctx.path(),
        &format!("{}\n{}\n", good_law(), law_with("000099", "문맥법", "법률", "true", dup_ctx_art)),
        "",
        "",
    );
    assert_eq!(o_ctx.status.code(), Some(1), "{}", stderr(&o_ctx));
}

// ------------------------------------------------------------ 증분 재리뷰 잔여

#[cfg(unix)]
#[test]
fn legacy_backup_of_live_or_committed_txn_is_not_rolled_back() {
    // 살아 있는 pid 의 새 형식 백업: 병렬 확정 중일 수 있어 건드리지 않는다.
    let tmp = TmpDir::new("legacy-live-pid");
    let out_dir = tmp.path().join("out");
    fs::create_dir_all(&out_dir).unwrap();
    let bak = out_dir.join(format!(
        "check_symbols.json.bak-{}-123-0-0",
        std::process::id()
    ));
    fs::write(&bak, "in-flight-old\n").unwrap();
    let out = run_checks_files(&tmp, &[], None);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        fs::read_to_string(&bak).unwrap(),
        "in-flight-old\n",
        "살아 있는 트랜잭션 백업을 되돌렸다"
    );

    // 완료 표지가 있는 백업: 확정 완료 뒤 정리 실패 잔여라 되돌리지 않는다.
    let tmp = TmpDir::new("legacy-done-marker");
    let out_dir = tmp.path().join("out");
    fs::create_dir_all(out_dir.join("lean")).unwrap();
    fs::write(
        out_dir.join("lean/.klaw-txn-999999-123-0.done"),
        "999999-123-0",
    )
    .unwrap();
    let bak = out_dir.join("check_symbols.json.bak-999999-123-0-0");
    fs::write(&bak, "committed-old\n").unwrap();
    let out = run_checks_files(&tmp, &[], None);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(!bak.exists(), "확정 완료분 백업이 정리되지 않았다");
    let sym = fs::read_to_string(out_dir.join("check_symbols.json")).unwrap();
    assert!(!sym.contains("committed-old"), "{sym}");

    // 같은 원본 백업이 여럿이면 임의로 골라 나머지를 소실시키지 않는다.
    let tmp = TmpDir::new("legacy-duplicate-bak");
    let out_dir = tmp.path().join("out");
    fs::create_dir_all(&out_dir).unwrap();
    for pid in [999998, 999999] {
        fs::write(
            out_dir.join(format!("check_symbols.json.bak-{pid}-123-0-0")),
            "old\n",
        )
        .unwrap();
    }
    let out = run_checks_files(&tmp, &[], None);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).contains("백업이 여럿"), "{}", stderr(&out));
}

#[cfg(unix)]
#[test]
fn output_subdirectory_symlink_is_rejected_before_stale_cleanup() {
    // emit: Laws 가 출력 밖 디렉터리를 가리키면 그 안의 .lean 을 지우지 않는다.
    let tmp = TmpDir::new("emit-laws-symlink");
    let outside = tmp.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("keep.lean"), "outside\n").unwrap();
    let klawc = tmp.path().join("out/lean/KLawC");
    fs::create_dir_all(&klawc).unwrap();
    std::os::unix::fs::symlink(&outside, klawc.join("Laws")).unwrap();
    let out = run_emit(tmp.path(), &format!("{}\n", good_law()), "", "");
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).contains("심볼릭 링크"), "{}", stderr(&out));
    assert_eq!(
        fs::read_to_string(outside.join("keep.lean")).unwrap(),
        "outside\n"
    );

    // checks: Checks 가 출력 밖을 가리키는 경우도 같다.
    let tmp = TmpDir::new("checks-dir-symlink");
    let outside = tmp.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("keep.lean"), "outside\n").unwrap();
    let klawc = tmp.path().join("out/lean/KLawC");
    fs::create_dir_all(&klawc).unwrap();
    std::os::unix::fs::symlink(&outside, klawc.join("Checks")).unwrap();
    let out = run_checks_files(&tmp, &[], None);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert_eq!(
        fs::read_to_string(outside.join("keep.lean")).unwrap(),
        "outside\n"
    );
}

#[test]
fn deleg_contradiction_malformed_conds_and_farkas_dimension_are_rejected() {
    let fit_str = |conds: &str| {
        format!(
            r#"{{"why":"적합 해소","act":"행위A","a_full":{{"law_name":"갑법","art":1000,"text":"A","mod":"OBL","act":"행위A","conds":{conds},"excs":[],"deleg":"대통령령으로 정한다"}},"b_full":{{"law_name":"을법","art":2000,"text":"B","mod":"PROH","act":"행위A","conds":[],"excs":[]}}}}"#
        )
    };
    // 양·음 모순: 뒤쪽 양의 조건만 보고 통과하지 않는다.
    let tmp = TmpDir::new("deleg-contradiction");
    let out = run_checks_files(
        &tmp,
        &[(
            "res_pairs",
            &format!(
                "{}\n",
                fit_str(r#"[["대통령령으로 정한다",true],["대통령령으로 정한다",false]]"#)
            ),
        )],
        None,
    );
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).contains("양·음"), "{}", stderr(&out));

    // 앞쪽 형식 오류도 뒤쪽 양의 조건에 가려지지 않는다.
    let tmp = TmpDir::new("deleg-malformed-cond");
    let out = run_checks_files(
        &tmp,
        &[(
            "res_pairs",
            &format!("{}\n", fit_str(r#"[["x"],["대통령령으로 정한다",false]]"#)),
        )],
        None,
    );
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));

    // Farkas 행 차원 불일치
    let tmp = TmpDir::new("farkas-dim");
    let row = r#"{"lin":[[[1,0],0],[[1],0]],"lam":[1,1],"constraints":[{"law":"가","art":"제1조","text":"T"},{"law":"나","art":"제2조","text":"U"}]}"#;
    let out = run_checks_files(&tmp, &[("farkas", &format!("{row}\n"))], None);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).contains("차원"), "{}", stderr(&out));
}

#[cfg(unix)]
#[test]
fn kernel_broken_non_lean_link_is_ignored_but_broken_lean_link_fails() {
    let tmp = TmpDir::new("kernel-broken-link");
    let kernel = tmp.path().join("kernel");
    fs::create_dir_all(kernel.join("Core")).unwrap();
    fs::create_dir_all(kernel.join("Theories")).unwrap();
    for name in ["Core.lean", "Theories.lean", "AuditCmd.lean"] {
        fs::write(kernel.join(name), "-- kernel\n").unwrap();
    }
    std::os::unix::fs::symlink(tmp.path().join("missing"), kernel.join("README.bak")).unwrap();
    std::os::unix::fs::symlink(tmp.path().join("missing"), kernel.join("Core/notes.bak")).unwrap();
    fs::write(tmp.path().join("laws.jsonl"), format!("{}\n", good_law())).unwrap();
    fs::write(tmp.path().join("refs.jsonl"), "").unwrap();
    fs::write(tmp.path().join("faults.jsonl"), "").unwrap();
    let run = |tmp: &TmpDir| {
        Command::new(bin())
            .arg("--laws")
            .arg(tmp.path().join("laws.jsonl"))
            .arg("--refs")
            .arg(tmp.path().join("refs.jsonl"))
            .arg("--faults")
            .arg(tmp.path().join("faults.jsonl"))
            .arg("--out")
            .arg(tmp.path().join("out"))
            .arg("--kernel")
            .arg(tmp.path().join("kernel"))
            .arg("--jobs")
            .arg("1")
            .output()
            .unwrap()
    };
    let out = run(&tmp);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));

    std::os::unix::fs::symlink(tmp.path().join("missing"), kernel.join("Extra.lean")).unwrap();
    let out = run(&tmp);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
}

#[test]
fn deleted_article_dup_residue_and_null_fault_coords_are_tolerated() {
    // 삭제된 조 안의 중복 구조 잔재는 비참조·참조 문맥 법령과 일반 법령 생성 모두 막지 않는다.
    let dup_deleted = r#"{"code":1000,"deleted":true,"paras":[{"no":1,"deleted":false,"items":[{"no":1}]},{"no":1,"deleted":false,"items":[{"no":2}]}]}"#;
    let live_art_2 = r#"{"code":2000,"deleted":false,"paras":[]}"#;
    let tmp = TmpDir::new("ctx-deleted-dup");
    let out = run_emit(
        tmp.path(),
        &format!(
            "{}\n{}\n",
            good_law(),
            law_with("000099", "문맥법", "법률", "true", dup_deleted)
        ),
        "",
        "",
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));

    // 인용되어 실제로 Law.mk 정의(art_lit)를 생성하는 문맥 법령에서도 삭제된 조 잔재는 허용된다.
    let tmp = TmpDir::new("ctx-referenced-deleted-dup");
    let ref_to_ctx = r#"{"status":"ok","src":"000001","src_art":1000,"dst":"000099","dst_name":"문맥법","dst_art":2000,"dst_para":0,"dst_item":0,"dst_mok":0}"#;
    let out = run_emit(
        tmp.path(),
        &format!(
            "{}\n{}\n",
            good_law(),
            law_with("000099", "문맥법", "법률", "true", &format!("{dup_deleted},{live_art_2}"))
        ),
        &format!("{ref_to_ctx}\n"),
        "",
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));

    // 살아 있는 조(deleted: false)의 서로 다른 호 구조 중복은 여전히 거부한다.
    let dup_live = r#"{"code":1000,"deleted":false,"paras":[{"no":1,"deleted":false,"items":[{"no":1}]},{"no":1,"deleted":false,"items":[{"no":2}]}]}"#;
    let tmp = TmpDir::new("ctx-referenced-live-dup");
    let out = run_emit(
        tmp.path(),
        &format!(
            "{}\n{}\n",
            good_law(),
            law_with("000099", "문맥법", "법률", "true", &format!("{dup_live},{live_art_2}"))
        ),
        &format!("{ref_to_ctx}\n"),
        "",
    );
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));

    // 안 쓰는 결함 좌표의 null 은 없는 좌표와 같다.
    let tmp = TmpDir::new("fault-null-coords");
    let f = r#"{"grade":"A","kind":"danglingArticle","law":"000001","art":1000,"para":null,"item":null,"dst":"000001","dst_art":9999,"dst_para":null,"dst_item":null,"dst_mok":null,"annex_kind":null,"annex_code":null,"msg":"x","quote":"y"}"#;
    let out = run_emit(
        tmp.path(),
        &format!("{}\n", good_law()),
        "",
        &format!("{f}\n"),
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));

    // 명제에 쓰는 좌표가 null 이면 여전히 오류다.
    let tmp = TmpDir::new("fault-null-used-coord");
    let f = r#"{"grade":"A","kind":"danglingPara","law":"000001","art":1000,"dst":"000001","dst_art":1000,"dst_para":null,"msg":"x","quote":"y"}"#;
    let out = run_emit(
        tmp.path(),
        &format!("{}\n", good_law()),
        "",
        &format!("{f}\n"),
    );
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
}

#[test]
fn mods_output_must_not_overwrite_check_symbols() {
    let tmp = TmpDir::new("mods-check-symbols");
    fs::write(tmp.path().join("laws.jsonl"), format!("{}\n", good_law())).unwrap();
    fs::write(tmp.path().join("refs.jsonl"), "").unwrap();
    fs::write(tmp.path().join("faults.jsonl"), "").unwrap();
    let sym = tmp.path().join("out/check_symbols.json");
    fs::create_dir_all(sym.parent().unwrap()).unwrap();
    fs::write(&sym, "{\"atoms\": {}}\n").unwrap();
    let out = Command::new(bin())
        .arg("--laws")
        .arg(tmp.path().join("laws.jsonl"))
        .arg("--refs")
        .arg(tmp.path().join("refs.jsonl"))
        .arg("--faults")
        .arg(tmp.path().join("faults.jsonl"))
        .arg("--out")
        .arg(tmp.path().join("out"))
        .arg("--kernel")
        .arg(kernel())
        .arg("--mods")
        .arg(&sym)
        .arg("--jobs")
        .arg("1")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert_eq!(fs::read_to_string(&sym).unwrap(), "{\"atoms\": {}}\n");
}

#[test]
fn mods_output_must_not_overwrite_kernel_tree() {
    let tmp = TmpDir::new("mods-kernel-tree");
    fs::write(tmp.path().join("laws.jsonl"), format!("{}\n", good_law())).unwrap();
    fs::write(tmp.path().join("refs.jsonl"), "").unwrap();
    fs::write(tmp.path().join("faults.jsonl"), "").unwrap();
    // 임시 커널 트리: 원본 파일이 모듈 목록으로 덮이면 안 된다.
    let kern = tmp.path().join("kernel");
    fs::create_dir_all(&kern).unwrap();
    let core = kern.join("Core.lean");
    fs::write(&core, "-- kernel original\n").unwrap();
    let out = Command::new(bin())
        .arg("--laws")
        .arg(tmp.path().join("laws.jsonl"))
        .arg("--refs")
        .arg(tmp.path().join("refs.jsonl"))
        .arg("--faults")
        .arg(tmp.path().join("faults.jsonl"))
        .arg("--out")
        .arg(tmp.path().join("out"))
        .arg("--kernel")
        .arg(&kern)
        .arg("--mods")
        .arg(&core)
        .arg("--jobs")
        .arg("1")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert_eq!(fs::read_to_string(&core).unwrap(), "-- kernel original\n");
}

#[test]
fn mods_nonexistent_check_symbols_relative_and_mutations_input_backup_are_safe() {
    // check_symbols.json 이 아직 없을 때도 `./`·`..` 경유 --mods 겹침을 거부한다.
    let tmp = TmpDir::new("mods-uncreated-check-symbols");
    let laws_text = format!("{}\n", good_law());
    fs::write(tmp.path().join("laws.jsonl"), &laws_text).unwrap();
    fs::write(tmp.path().join("refs.jsonl"), "").unwrap();
    fs::write(tmp.path().join("faults.jsonl"), "").unwrap();
    let out = Command::new(bin())
        .current_dir(tmp.path())
        .arg("--laws")
        .arg("laws.jsonl")
        .arg("--refs")
        .arg("refs.jsonl")
        .arg("--faults")
        .arg("faults.jsonl")
        .arg("--out")
        .arg("./out")
        .arg("--kernel")
        .arg(kernel())
        .arg("--mods")
        .arg("out/missing_sub/../check_symbols.json")
        .arg("--jobs")
        .arg("1")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(!tmp.path().join("out/check_symbols.json").exists());

    // 없는 중간 디렉터리를 거친 입력 파일 덮어쓰기(`missing/../laws.jsonl`)도 막는다.
    let out_in = Command::new(bin())
        .current_dir(tmp.path())
        .arg("--laws")
        .arg("laws.jsonl")
        .arg("--refs")
        .arg("refs.jsonl")
        .arg("--faults")
        .arg("faults.jsonl")
        .arg("--out")
        .arg("out")
        .arg("--kernel")
        .arg(kernel())
        .arg("--mods")
        .arg("missing_sub/../laws.jsonl")
        .arg("--jobs")
        .arg("1")
        .output()
        .unwrap();
    assert_eq!(out_in.status.code(), Some(1), "{}", stderr(&out_in));
    assert_eq!(fs::read_to_string(tmp.path().join("laws.jsonl")).unwrap(), laws_text);

    // --mutations 가 입력 파일과 같을 때 옆에 `.bak` 이 있어도 입력을 건드리지 않고 거부한다.
    let tmp_chk = TmpDir::new("mutations-input-bak-untouched");
    let in_dir = tmp_chk.path().join("in");
    fs::create_dir_all(&in_dir).unwrap();
    for name in ["conflicts", "certs", "qconf", "typing", "res_pairs", "fines", "farkas"] {
        fs::write(in_dir.join(format!("{name}.jsonl")), "").unwrap();
    }
    fs::write(in_dir.join("conflicts.jsonl"), "current-input\n").unwrap();
    fs::write(in_dir.join("conflicts.jsonl.bak"), "stale-user-backup\n").unwrap();
    let chk = Command::new(bin())
        .arg("checks")
        .arg("--in")
        .arg(&in_dir)
        .arg("--out")
        .arg(tmp_chk.path().join("out"))
        .arg("--mutations")
        .arg(in_dir.join("conflicts.jsonl"))
        .arg("--jobs")
        .arg("1")
        .output()
        .unwrap();
    assert_eq!(chk.status.code(), Some(1), "{}", stderr(&chk));
    assert_eq!(
        fs::read_to_string(in_dir.join("conflicts.jsonl")).unwrap(),
        "current-input\n",
        "잘못된 --mutations 거부 전에 입력 파일을 .bak 으로 덮어썼다"
    );
    assert!(in_dir.join("conflicts.jsonl.bak").exists());
}

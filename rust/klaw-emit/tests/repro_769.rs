//! #769 회귀 시험: klaw-emit 잔여 경로의 침묵 실패가 명시 오류·경고로 드러나는지 본다.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TmpDir(PathBuf);
impl TmpDir {
    fn new(tag: &str) -> Self {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let p = std::env::temp_dir().join(format!("klaw_emit_769_{}_{}_{}", tag, std::process::id(), n));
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

const LAW: &str = r#"{"id":"000001","name":"시험법","kind":"법률","sha256":"1111222233334444","effective":"20260101","context":false,"articles":[{"code":1000,"deleted":false,"paras":[{"no":0,"deleted":false,"items":[{"no":0,"subs":[{"no":1}]},{"no":1,"subs":[{"no":0},{"no":1}]}]}]}],"annexes":[]}"#;

fn run_emit(dir: &Path, laws: &str, refs: &str, faults: &str) -> Output {
    fs::write(dir.join("laws.jsonl"), laws).unwrap();
    fs::write(dir.join("refs.jsonl"), refs).unwrap();
    fs::write(dir.join("faults.jsonl"), faults).unwrap();
    Command::new(env!("CARGO_BIN_EXE_klaw-emit"))
        .arg("--laws").arg(dir.join("laws.jsonl"))
        .arg("--refs").arg(dir.join("refs.jsonl"))
        .arg("--faults").arg(dir.join("faults.jsonl"))
        .arg("--out").arg(dir.join("out"))
        .arg("--kernel").arg(kernel())
        .arg("--jobs").arg("1")
        .output()
        .unwrap()
}

fn run_penalty(dir: &Path, rows: &str) -> Output {
    fs::write(dir.join("rows.jsonl"), rows).unwrap();
    Command::new(env!("CARGO_BIN_EXE_klaw-emit"))
        .arg("penalty")
        .arg("--rows").arg(dir.join("rows.jsonl"))
        .arg("--out").arg(dir.join("out"))
        .output()
        .unwrap()
}

fn err(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn penalty_unknown_mod_empty_and_bad_meta_are_errors() {
    for (tag, row) in [
        ("typo", r#"{"law_name":"시험법","art":1000,"msg":"벌칙","target_mods":["OBLL"]}"#),
        ("lower", r#"{"law_name":"시험법","art":1000,"msg":"벌칙","target_mods":["obl"]}"#),
        ("null", r#"{"law_name":"시험법","art":1000,"msg":"벌칙","target_mods":[null]}"#),
        ("empty", r#"{"law_name":"시험법","art":1000,"msg":"벌칙","target_mods":[]}"#),
        ("name-null", r#"{"law_name":null,"art":1000,"msg":"벌칙","target_mods":["DEF"]}"#),
        ("msg-num", r#"{"law_name":"시험법","art":1000,"msg":0,"target_mods":["DEF"]}"#),
    ] {
        let tmp = TmpDir::new(tag);
        let out = run_penalty(tmp.path(), &format!("{row}\n"));
        assert_eq!(out.status.code(), Some(1), "{tag}: {}", err(&out));
        assert!(err(&out).contains("rows.jsonl:1"), "{tag} 줄 번호: {}", err(&out));
    }
    // 생산자가 내는 비의무 양상은 none 으로 정상 생성된다.
    let tmp = TmpDir::new("nonduty");
    let out = run_penalty(tmp.path(), "{\"law_name\":\"시험법\",\"art\":1000,\"msg\":\"벌칙\",\"target_mods\":[\"DEF\",\"PERM\"]}\n");
    assert_eq!(out.status.code(), Some(0), "{}", err(&out));
    let lean = fs::read_to_string(tmp.path().join("out/lean/KLawC/PenaltyTargets.lean")).unwrap();
    assert!(lean.contains("[none, some .perm]"), "{lean}");
}

#[test]
fn penalty_rows_same_as_output_is_rejected() {
    let tmp = TmpDir::new("rows-same");
    let out_dir = tmp.path().join("out/lean/KLawC");
    fs::create_dir_all(&out_dir).unwrap();
    let rows = out_dir.join("PenaltyTargets.lean");
    fs::write(&rows, "{\"law_name\":\"시험법\",\"art\":1000,\"msg\":\"벌칙\",\"target_mods\":[\"DEF\"]}\n").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_klaw-emit"))
        .arg("penalty").arg("--rows").arg(&rows).arg("--out").arg(tmp.path().join("out"))
        .output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", err(&out));
    assert!(fs::read_to_string(&rows).unwrap().contains("target_mods"), "입력 행 파일이 덮였다");
}

#[test]
fn status_variant_unknown_fault_kind_and_empty_dst_are_errors() {
    let tmp = TmpDir::new("status");
    let refs = "{\"status\":\"OK\",\"src\":\"000001\",\"dst\":\"000001\",\"src_art\":1000,\"dst_art\":1000,\"dst_para\":0,\"dst_item\":0}\n";
    let out = run_emit(tmp.path(), &format!("{LAW}\n"), refs, "");
    assert_eq!(out.status.code(), Some(1), "{}", err(&out));
    assert!(err(&out).contains("status"), "{}", err(&out));

    let tmp = TmpDir::new("kind");
    let faults = "{\"kind\":\"brandNewFault\",\"grade\":\"A\",\"law\":\"000001\",\"art\":1000,\"msg\":\"x\",\"quote\":\"y\"}\n";
    let out = run_emit(tmp.path(), &format!("{LAW}\n"), "", faults);
    assert_eq!(out.status.code(), Some(1), "{}", err(&out));
    assert!(err(&out).contains("brandNewFault"), "{}", err(&out));

    let tmp = TmpDir::new("dst0");
    let faults = "{\"kind\":\"danglingArticle\",\"grade\":\"A\",\"law\":\"000001\",\"dst\":0,\"art\":1000,\"dst_art\":2000,\"msg\":\"x\",\"quote\":\"y\"}\n";
    let out = run_emit(tmp.path(), &format!("{LAW}\n"), "", faults);
    assert_eq!(out.status.code(), Some(1), "{}", err(&out));
    assert!(err(&out).contains("dst"), "{}", err(&out));
}

#[test]
fn empty_laws_and_bad_meta_are_errors_and_write_nothing() {
    let tmp = TmpDir::new("empty");
    let out = run_emit(tmp.path(), "", "", "");
    assert_eq!(out.status.code(), Some(1), "{}", err(&out));
    assert!(!tmp.path().join("out/lean/lakefile.toml").exists(), "검증 실패인데 산출물을 썼다");

    for (tag, law) in [
        ("name-null", LAW.replace("\"name\":\"시험법\"", "\"name\":null")),
        ("eff-list", LAW.replace("\"effective\":\"20260101\"", "\"effective\":[\"2026\",\"01\"]")),
        ("sha-short", LAW.replace("1111222233334444", "abc")),
    ] {
        let tmp = TmpDir::new(tag);
        let out = run_emit(tmp.path(), &format!("{law}\n"), "", "");
        assert_eq!(out.status.code(), Some(1), "{tag}: {}", err(&out));
        assert!(!tmp.path().join("out/lean/lakefile.toml").exists(), "{tag}: 부분 산출물");
    }
}

#[test]
fn failed_emit_leaves_previous_tree_untouched() {
    let tmp = TmpDir::new("partial");
    let out = run_emit(tmp.path(), &format!("{LAW}\n"), "", "");
    assert_eq!(out.status.code(), Some(0), "{}", err(&out));
    let before = fs::read_to_string(tmp.path().join("out/lean/lakefile.toml")).unwrap();
    // 늦게 드러나는 오류(invalidDate 의 date 꼴)에서도 트리가 바뀌면 안 된다.
    let law2 = LAW.replace("시험법", "바뀐법");
    let faults = "{\"kind\":\"invalidDate\",\"grade\":\"B\",\"law\":\"000001\",\"art\":1000,\"date\":[2026,13],\"msg\":\"x\",\"quote\":\"y\"}\n";
    let out = run_emit(tmp.path(), &format!("{law2}\n"), "", faults);
    assert_eq!(out.status.code(), Some(1), "{}", err(&out));
    assert_eq!(fs::read_to_string(tmp.path().join("out/lean/lakefile.toml")).unwrap(), before);
    let mut found = String::new();
    for e in fs::read_dir(tmp.path().join("out/lean/KLawC/Laws")).unwrap().flatten() {
        found.push_str(&fs::read_to_string(e.path()).unwrap());
    }
    assert!(found.contains("시험법") && !found.contains("바뀐법"), "신구 혼합 트리: {found}");
}

#[test]
fn stale_kernel_and_root_files_are_pruned_and_input_inside_out_rejected() {
    let tmp = TmpDir::new("stale");
    let out = run_emit(tmp.path(), &format!("{LAW}\n"), "", "");
    assert_eq!(out.status.code(), Some(0), "{}", err(&out));
    let klawc = tmp.path().join("out/lean/KLawC");
    fs::write(klawc.join("Core/Old.lean"), "-- stale\n").unwrap();
    fs::write(klawc.join("OldRoot.lean"), "-- stale\n").unwrap();
    fs::write(klawc.join("PenaltyTargets.lean"), "-- penalty 소유\n").unwrap();
    // klaw-num·klaw-tables 소유 직속 모듈: emit 가 뒤에 돌아도 지우면 안 된다(#852).
    let other_stage = [
        "Caps.lean",
        "Delegs.lean",
        "Surcharges.lean",
        "Mirrors.lean",
        "AmendImpact.lean",
        "Quorums.lean",
        "Limitations.lean",
        "HoursChecks.lean",
    ];
    for name in other_stage {
        fs::write(klawc.join(name), "-- 타 단계 소유\n").unwrap();
    }
    let out = run_emit(tmp.path(), &format!("{LAW}\n"), "", "");
    assert_eq!(out.status.code(), Some(0), "{}", err(&out));
    assert!(!klawc.join("Core/Old.lean").exists(), "커널 stale 잔류");
    assert!(!klawc.join("OldRoot.lean").exists(), "직속 stale 잔류");
    assert!(klawc.join("PenaltyTargets.lean").exists(), "penalty 소유 파일을 지웠다");
    for name in other_stage {
        assert!(klawc.join(name).exists(), "타 단계 소유 파일을 지웠다: {name}");
    }

    // .lean 이름의 디렉터리는 stale 정리 실패로 드러나야 한다.
    fs::create_dir_all(klawc.join("Laws/StaleDir.lean")).unwrap();
    let out = run_emit(tmp.path(), &format!("{LAW}\n"), "", "");
    assert_eq!(out.status.code(), Some(1), "{}", err(&out));
    fs::remove_dir_all(klawc.join("Laws/StaleDir.lean")).unwrap();

    // 입력이 출력 Laws 안에 있으면 거부하고 입력을 지우지 않는다.
    let input = klawc.join("Laws/input.lean");
    fs::write(&input, &format!("{LAW}\n")).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_klaw-emit"))
        .arg("--laws").arg(&input)
        .arg("--refs").arg(tmp.path().join("refs.jsonl"))
        .arg("--faults").arg(tmp.path().join("faults.jsonl"))
        .arg("--out").arg(tmp.path().join("out"))
        .arg("--kernel").arg(kernel())
        .output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", err(&out));
    assert!(input.exists(), "입력 파일을 지웠다");
}

#[test]
fn numeric_collision_is_split_and_zero_units_are_placeholders() {
    let tmp = TmpDir::new("numeric");
    let law2 = LAW.replace("\"000001\"", "\"1\"").replace("시험법", "다른법");
    let out = run_emit(tmp.path(), &format!("{LAW}\n{law2}\n"), "", "");
    assert_eq!(out.status.code(), Some(0), "{}", err(&out));
    assert!(err(&out).contains("numeric"), "충돌 경고 없음: {}", err(&out));
    let mut found = String::new();
    for e in fs::read_dir(tmp.path().join("out/lean/KLawC/Laws")).unwrap().flatten() {
        found.push_str(&fs::read_to_string(e.path()).unwrap());
    }
    // 0번 항·호는 목록에 없고, 그 아래 호·목은 남는다.
    assert!(found.contains("(cP2 (nat_lit 0) (nat_lit 1)"), "0번 항의 호 소실: {found}");
    assert!(!found.contains("(cP2 (nat_lit 0) (nat_lit 0)"), "0번 호가 목록에 남음: {found}");
    assert!(found.contains("(cP3 (nat_lit 0) (nat_lit 0) (nat_lit 1)"), "0번 호의 목 소실: {found}");
}

#[test]
fn non_string_law_id_ambiguous_kind_split_attribution_and_kernel_tree_edges_are_rejected() {
    // 1. 비문자열 id(정수·null·불리언)가 numeric 선배정에서 문자열로 침묵 변환되면 안 된다.
    for (tag, bad_id) in [("id-int", "123"), ("id-null", "null"), ("id-bool", "true")] {
        let tmp = TmpDir::new(tag);
        let law = LAW.replace("\"id\":\"000001\"", &format!("\"id\":{bad_id}"));
        let out = run_emit(tmp.path(), &format!("{law}\n"), "", "");
        assert_eq!(out.status.code(), Some(1), "{tag}: {}", err(&out));
        assert!(err(&out).contains("laws.jsonl:1"), "{tag} 줄 번호 누락: {}", err(&out));
    }

    // 2. 같은 id 다른 법종 분리 대상을 가리키는 인용(src/dst)이나 결함(law/dst)은
    //    잘못된 법령에 대한 Lean 정리를 만들지 않고 오류로 거부한다(이순위·동순위 모두).
    let law_a = LAW;
    let law_b = LAW.replace("\"법률\"", "\"대통령령\"").replace("시험법", "시험법 시행령");
    let law_other = LAW.replace("\"000001\"", "\"999999\"").replace("시험법", "다른법");
    for (tag, laws, refs, faults) in [
        (
            "split-ref-dst",
            format!("{law_a}\n{law_b}\n{law_other}\n"),
            "{\"status\":\"ok\",\"src\":\"999999\",\"src_art\":1000,\"dst\":\"000001\",\"dst_name\":\"시험법 시행령\",\"dst_art\":1000,\"dst_para\":0,\"dst_item\":0}\n",
            "",
        ),
        (
            "split-fault-dst",
            format!("{law_a}\n{law_b}\n{law_other}\n"),
            "",
            "{\"kind\":\"danglingArticle\",\"grade\":\"A\",\"law\":\"999999\",\"dst\":\"000001\",\"art\":1000,\"dst_art\":2000,\"msg\":\"x\",\"quote\":\"y\"}\n",
        ),
        (
            // Periods.lean 수집(등급 M validityExpired)도 law 귀속이 남으므로 같은 거부.
            "split-period-law",
            format!("{law_a}\n{law_b}\n"),
            "",
            "{\"kind\":\"validityExpired\",\"grade\":\"M\",\"law\":\"000001\",\"law_name\":\"시험법 시행령\",\"start\":[2020,1,1],\"n\":1,\"unit\":\"years\",\"basis\":[2026,1,1],\"msg\":\"x\"}\n",
        ),
        (
            "split-tie-src",
            format!(
                "{}\n{}\n",
                LAW.replace("\"법률\"", "\"훈령\"").replace("시험법", "갑훈령"),
                LAW.replace("\"법률\"", "\"고시\"").replace("시험법", "갑고시")
            ),
            "",
            "{\"kind\":\"duplicateArticle\",\"grade\":\"A\",\"law\":\"000001\",\"art\":1000,\"msg\":\"중복\"}\n",
        ),
    ] {
        let tmp = TmpDir::new(tag);
        let out = run_emit(tmp.path(), &laws, refs, faults);
        assert_eq!(out.status.code(), Some(1), "{tag}: {}", err(&out));
        assert!(err(&out).contains("귀속이 모호"), "{tag}: {}", err(&out));
    }

    // 3. kernel_tree 는 Core/·Theories/ 아래 중첩 디렉터리나 대소문자 다른 .LEAN 확장자를 침묵 제외하지 않는다.
    for (tag, make_nested) in [("kernel-nested", true), ("kernel-upper", false)] {
        let tmp = TmpDir::new(tag);
        let k = tmp.path().join("kernel");
        fs::create_dir_all(k.join("Core")).unwrap();
        fs::create_dir_all(k.join("Theories")).unwrap();
        for f in ["Core.lean", "Theories.lean", "AuditCmd.lean"] {
            fs::write(k.join(f), "-- 시험\n").unwrap();
        }
        fs::write(k.join("Core/Refs.lean"), "-- 시험\n").unwrap();
        fs::write(k.join("Theories/Fit.lean"), "-- 시험\n").unwrap();
        if make_nested {
            fs::create_dir_all(k.join("Core/Sub")).unwrap();
            fs::write(k.join("Core/Sub/Deep.lean"), "-- 중첩\n").unwrap();
        } else {
            fs::write(k.join("Core/UPPER.LEAN"), "-- 대문자\n").unwrap();
        }
        fs::write(tmp.path().join("laws.jsonl"), format!("{LAW}\n")).unwrap();
        fs::write(tmp.path().join("refs.jsonl"), "").unwrap();
        fs::write(tmp.path().join("faults.jsonl"), "").unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_klaw-emit"))
            .arg("--laws").arg(tmp.path().join("laws.jsonl"))
            .arg("--refs").arg(tmp.path().join("refs.jsonl"))
            .arg("--faults").arg(tmp.path().join("faults.jsonl"))
            .arg("--out").arg(tmp.path().join("out"))
            .arg("--kernel").arg(&k)
            .arg("--jobs").arg("1")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{tag}: {}", err(&out));
    }

    // 4. refs·faults 의 2번째 줄 오류에도 물리 줄 번호가 포함된다.
    let tmp = TmpDir::new("line-no");
    let refs = "\n{\"src\":\"000001\"}\n";
    let out = run_emit(tmp.path(), &format!("{LAW}\n"), refs, "");
    assert_eq!(out.status.code(), Some(1), "{}", err(&out));
    assert!(err(&out).contains("refs.jsonl:2"), "인용 줄 번호 누락: {}", err(&out));

    let tmp = TmpDir::new("fault-line-no");
    let faults = "\n\n{\"kind\":\"danglingArticle\",\"grade\":\"a\",\"law\":\"000001\"}\n";
    let out = run_emit(tmp.path(), &format!("{LAW}\n"), "", faults);
    assert_eq!(out.status.code(), Some(1), "{}", err(&out));
    assert!(err(&out).contains("faults.jsonl:3"), "결함 줄 번호 누락: {}", err(&out));
}

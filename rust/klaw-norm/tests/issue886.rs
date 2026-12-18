//! #886 회귀 시험: 구간 대표 정규화·타입 검증·변형 대표성·기한 정규 대표·이름 일관성·중복 키·scope·하드링크·정리·탐침
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_klaw-norm")
}

fn tmpdir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "klaw_norm_886_{name}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&d).unwrap();
    d
}

fn write_shards(dir: &Path, norm: &[String], qty: &[String], def: &[String], dl: &[String]) {
    fs::create_dir_all(dir).unwrap();
    for (pre, lines) in [("norm", norm), ("qty", qty), ("def", def), ("dl", dl)] {
        let body = lines.iter().map(|l| format!("{l}\n")).collect::<String>();
        fs::write(dir.join(format!("{pre}-00.jsonl")), body).unwrap();
    }
}

fn run(shards: &Path, out: &Path, extra: &[&str]) -> Output {
    Command::new(bin())
        .arg("check")
        .arg("--shards")
        .arg(shards)
        .arg("--out")
        .arg(out)
        .args(extra)
        .output()
        .unwrap()
}

fn norm_rec(law: &str, name: &str, modal: &str, art: i64, idx: i64) -> String {
    serde_json::json!({
        "fam": "시험법", "subj": "장관", "act": "허가", "law": law, "law_name": name,
        "art": art, "para": 1, "item": 0, "idx": idx, "level": 1, "role": "주체",
        "mod": modal, "conds": [], "excs": [], "qual": [], "text": "장관은 허가해야 한다.",
        "obj_raw": "허가", "readings": 1, "ext": false
    })
    .to_string()
}

fn qty_rec(
    subj: &str,
    law: &str,
    art: i64,
    lo: serde_json::Value,
    hi: serde_json::Value,
    hi_open: bool,
    text: &str,
) -> String {
    serde_json::json!({
        "fam": "시험법", "subj": subj, "act": "|정하다", "kind": "명",
        "law": law, "law_name": "시험법", "art": art, "para": 1, "item": 0,
        "lo": lo, "hi": hi, "lo_open": false, "hi_open": hi_open,
        "mod": "OBL", "conds": [], "qqual": null, "anaph": false, "defin": true,
        "ext": false, "readings": 1, "text": text
    })
    .to_string()
}

#[test]
fn qty_dedup_normalizes_interval_value_and_ignores_hi_open_without_hi() {
    let root = tmpdir("qty_dedup");
    let shards = root.join("shards");
    let out = root.join("out");
    let mut lines = Vec::new();
    // 같은 값 1..1 의 다른 표기([2,2], [1,1]) 는 한 대표로 합쳐져 2..2 와의 충돌이 한 번만 난다
    lines.push(qty_rec("위원회의 위원", "000001", 1000, serde_json::json!([2, 2]), serde_json::json!([2, 2]), false, "위원회의 위원 임기는 1년이다."));
    lines.push(qty_rec("위원회의 위원", "000001", 1000, serde_json::json!([1, 1]), serde_json::json!([1, 1]), false, "위원회의 위원 임기는 1년이다."));
    lines.push(qty_rec("위원회의 위원", "000002", 2000, serde_json::json!([2, 1]), serde_json::json!([2, 1]), false, "위원회의 위원 임기는 2년이다."));
    // 상한이 없는 구간은 hi_open 차이로 대표가 갈리지 않는다
    lines.push(qty_rec("다른위원회의 위원", "000001", 3000, serde_json::json!([5, 1]), serde_json::Value::Null, true, "다른위원회의 위원 기한은 5명 이상이다."));
    lines.push(qty_rec("다른위원회의 위원", "000001", 3000, serde_json::json!([5, 1]), serde_json::Value::Null, false, "다른위원회의 위원 기한은 5명 이상이다."));
    lines.push(qty_rec("다른위원회의 위원", "000002", 4000, serde_json::json!([1, 1]), serde_json::json!([4, 1]), false, "다른위원회의 위원 기한은 4명 이하이다."));
    write_shards(&shards, &[], &lines, &[], &[]);
    let r = run(&shards, &out, &[]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let rows = fs::read_to_string(out.join("quantity_conflicts.jsonl")).unwrap();
    assert_eq!(rows.lines().count(), 2, "대표 중복 제거 뒤 충돌이 한 번씩만 나와야 한다: {rows}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn qty_and_norm_law_art_para_types_are_validated() {
    let root = tmpdir("types");
    let shards = root.join("shards");
    let out = root.join("out");
    // Qty: law 숫자, art 참거짓, art 문자열, para 문자열
    let base = qty_rec("위원회의 위원", "000001", 1000, serde_json::json!([1, 1]), serde_json::json!([2, 1]), false, "값");
    for (k, v) in [
        ("law", serde_json::json!(1)),
        ("art", serde_json::json!(true)),
        ("art", serde_json::json!("1000")),
        ("para", serde_json::json!("1")),
    ] {
        let mut rec: serde_json::Value = serde_json::from_str(&base).unwrap();
        rec[k] = v.clone();
        write_shards(&shards, &[], &[rec.to_string()], &[], &[]);
        let r = run(&shards, &out, &[]);
        assert!(!r.status.success(), "qty {k}={v} 는 거부돼야 한다");
    }
    // Norm: law 숫자, art 참거짓, para 참거짓
    let nbase = norm_rec("000001", "시험법", "OBL", 1000, 1);
    for (k, v) in [
        ("law", serde_json::json!(1)),
        ("art", serde_json::json!(true)),
        ("para", serde_json::json!(true)),
    ] {
        let mut rec: serde_json::Value = serde_json::from_str(&nbase).unwrap();
        rec[k] = v.clone();
        write_shards(&shards, &[rec.to_string()], &[], &[], &[]);
        let r = run(&shards, &out, &[]);
        assert!(!r.status.success(), "norm {k}={v} 는 거부돼야 한다");
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn def_variants_show_largest_and_report_omitted_members() {
    let root = tmpdir("defvar");
    let shards = root.join("shards");
    let out = root.join("out");
    let bodies = [
        "산림 보호 구역 안의 모든 토지와 건축물",
        "수질 오염 방지 시설을 운영하는 사업장",
        "항만 배후 단지에 입주한 물류 기업",
        "도시 철도 승강장 안전 설비의 전부",
        "농업용 저수지 둑의 상시 관리 구역",
        "전력 계통 예비 설비의 물리적 범위",
        "통신 구간 접속 장비의 설치 공간",
    ];
    let mut lines = Vec::new();
    let mut n = 0;
    // 작은 변형 일곱 개(각 2건)를 먼저, 큰 변형(10건)을 마지막에 둔다
    for body in bodies.iter() {
        for _ in 0..2 {
            lines.push(serde_json::json!({
                "fam": "시험법", "term": "공직자", "scope": "법", "scope_key": "",
                "law": "000001", "law_name": "시험법", "art": 2000, "para": 1, "item": 1000,
                "body": body, "text": format!("\"공직자\"란 {body}를 말한다."), "ext": false
            }).to_string());
            n += 1;
        }
    }
    let big = "대형 변형 정의 본문: 중앙 행정 기관 소속 공무원 및 공공 기관 임직원 전원";
    for _ in 0..10 {
        lines.push(serde_json::json!({
            "fam": "시험법", "term": "공직자", "scope": "법", "scope_key": "",
            "law": "000002", "law_name": "시험법", "art": 2000, "para": 1, "item": 1000,
            "body": big, "text": format!("\"공직자\"란 {big}을 말한다."), "ext": false
        }).to_string());
        n += 1;
    }
    assert_eq!(n, 24);
    write_shards(&shards, &[], &[], &lines, &[]);
    let r = run(&shards, &out, &[]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let rows = fs::read_to_string(out.join("definition_conflicts.jsonl")).unwrap();
    let row: serde_json::Value = serde_json::from_str(rows.lines().next().unwrap()).unwrap();
    let vars = row["variants"].as_array().unwrap();
    assert_eq!(vars.len(), 6);
    assert_eq!(vars[0]["count"], 10, "최대 변형이 앞에 와야 한다: {rows}");
    assert_eq!(row["variants_omitted"], 2);
    assert_eq!(row["variants_omitted_members"], 4, "빠진 변형 두 개(각 2건)의 합: {rows}");
    let _ = fs::remove_dir_all(&root);
}

fn dl_record(from: &str, to: &str, w: i64, law_name: &str, art: i64, text: &str) -> serde_json::Value {
    serde_json::json!({
        "fam": "기한시험법", "law": "000001", "law_name": law_name,
        "art": art, "para": 1, "item": 0, "ext": false,
        "e_from": from, "e_to": to, "w": w, "text": text
    })
}

#[test]
fn dl_representative_source_and_sources_order_are_order_independent() {
    let root = tmpdir("dlrep");
    let shards = root.join("shards");
    let a1 = dl_record("신청", "통보", -10, "나법", 2000, "신청일부터 10일 전에 통보");
    let a2 = dl_record("신청", "통보", -10, "가법", 1000, "신청 전 10일까지 통보");
    let b = dl_record("통보", "신청", 5, "기한시험법", 1000, "통보일부터 5일 내 신청");
    let fwd = [a1.clone(), a2.clone(), b.clone()];
    let rev = [a2.clone(), a1.clone(), b.clone()];
    write_shards(&shards, &[], &[], &[], &fwd.iter().map(|v| v.to_string()).collect::<Vec<_>>());
    let out_fwd = root.join("out_fwd");
    let r = run(&shards, &out_fwd, &[]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    write_shards(&shards, &[], &[], &[], &rev.iter().map(|v| v.to_string()).collect::<Vec<_>>());
    let out_rev = root.join("out_rev");
    let r = run(&shards, &out_rev, &[]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let f1 = fs::read_to_string(out_fwd.join("farkas_conflicts.jsonl")).unwrap();
    let f2 = fs::read_to_string(out_rev.join("farkas_conflicts.jsonl")).unwrap();
    assert_eq!(f1.lines().count(), 1, "{f1}");
    assert_eq!(f1, f2, "입력 순서를 바꾸면 대표 출처·sources 순서가 같아야 한다");
    let row: serde_json::Value = serde_json::from_str(f1.lines().next().unwrap()).unwrap();
    let c = row["constraints"].as_array().unwrap();
    let edge = c.iter().find(|x| x["w"] == -10).unwrap();
    assert_eq!(edge["law"], "가법", "내용 기준 정규 대표(가법)여야 한다: {edge}");
    let srcs = edge["sources"].as_array().unwrap();
    assert_eq!(srcs[0]["law"], "가법");
    assert_eq!(srcs[1]["law"], "나법");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn dl_event_names_are_trimmed_and_discarded_records_are_validated() {
    let root = tmpdir("dlevents");
    let shards = root.join("shards");
    let out = root.join("out");
    // 말미 공백이 있어도 같은 사건으로 묶여 순환이 잡힌다
    let a = dl_record("신청 ", "통보", -10, "기한시험법", 1000, "신청 10일 전 통보");
    let b = dl_record("통보", "신청", 5, "기한시험법", 2000, "통보 5일 내 신청");
    write_shards(&shards, &[], &[], &[], &[a.to_string(), b.to_string()]);
    let r = run(&shards, &out, &[]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let rows = fs::read_to_string(out.join("farkas_conflicts.jsonl")).unwrap();
    assert_eq!(rows.lines().count(), 1, "공백 뒤 사건 이름이 순환으로 잡혀야 한다: {rows}");
    assert!(rows.contains("\"from\": \"신청\""), "사건 이름을 다듬어 낸다: {rows}");

    // 버려지는 자기 간선(가중치 0 이상) 레코드도 깨진 법령 이름·조를 거부한다
    let mut bad_name = dl_record("신청", "신청", 0, "기한시험법", 1000, "자기 간선");
    bad_name.as_object_mut().unwrap().remove("law_name");
    write_shards(&shards, &[], &[], &[], &[bad_name.to_string()]);
    assert!(!run(&shards, &out, &[]).status.success(), "법령 이름 없는 버려지는 레코드는 거부");
    let mut bad_art = dl_record("신청", "신청", 0, "기한시험법", 1000, "자기 간선");
    bad_art["art"] = serde_json::json!("1000");
    write_shards(&shards, &[], &[], &[], &[bad_art.to_string()]);
    assert!(!run(&shards, &out, &[]).status.success(), "조가 문자열인 버려지는 레코드는 거부");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn grouper_rejects_law_name_mismatch_within_and_across_groups() {
    let root = tmpdir("lawname");
    let shards = root.join("shards");
    let out = root.join("out");
    // 한 후보 안에서 같은 법령 ID 의 이름이 다르다
    let lines = vec![
        norm_rec("000001", "가법", "OBL", 1000, 1),
        norm_rec("000001", "나법", "PROH", 2000, 2),
    ];
    write_shards(&shards, &lines, &[], &[], &[]);
    assert!(!run(&shards, &out, &[]).status.success(), "한 후보 안 같은 법령 ID 이름 불일치");
    // 서로 다른 그룹(다른 subj/act)에서 같은 법령 ID 가 다른 이름으로 등장한다
    let mut lines = Vec::new();
    let mk = |subj: &str, act: &str, law: &str, name: &str, modal: &str, art: i64, idx: i64| {
        serde_json::json!({
            "fam": "시험법", "subj": subj, "act": act, "law": law, "law_name": name,
            "art": art, "para": 1, "item": 0, "idx": idx, "level": 1, "role": "주체",
            "mod": modal, "conds": [], "excs": [], "qual": [], "text": "내용.",
            "obj_raw": "행위", "readings": 1, "ext": false
        }).to_string()
    };
    lines.push(mk("장관", "허가", "000001", "가법", "OBL", 1000, 1));
    lines.push(mk("장관", "허가", "000002", "나법", "PROH", 2000, 2));
    lines.push(mk("청장", "승인", "000001", "다른법", "OBL", 3000, 3));
    lines.push(mk("청장", "승인", "000003", "라법", "PROH", 4000, 4));
    write_shards(&shards, &lines, &[], &[], &[]);
    assert!(!run(&shards, &out, &[]).status.success(), "다른 그룹 사이 같은 법령 ID 이름 불일치");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn shard_duplicate_key_and_def_scope_mismatch_are_errors() {
    let root = tmpdir("keys");
    let shards = root.join("shards");
    let out = root.join("out");
    // Qty 줄에 lo 키가 두 번 나온다
    let dup = r#"{"fam":"시험법","subj":"위원회의 위원","act":"|정하다","kind":"명","law":"000001","law_name":"시험법","art":1000,"para":1,"item":0,"lo":[1,1],"lo":[2,1],"hi":null,"lo_open":false,"hi_open":false,"mod":"OBL","conds":[],"qqual":null,"anaph":false,"defin":true,"ext":false,"readings":1,"text":"값"}"#;
    write_shards(&shards, &[], &[dup.to_string()], &[], &[]);
    let r = run(&shards, &out, &[]);
    assert!(!r.status.success(), "중복 키는 오류여야 한다");
    assert!(String::from_utf8_lossy(&r.stderr).contains("중복 키"), "{}", String::from_utf8_lossy(&r.stderr));

    // Def scope 와 scope_key 불일치
    let mk_def = |scope: serde_json::Value, sk: serde_json::Value| {
        let mut v = serde_json::json!({
            "fam": "시험법", "term": "공직자", "scope": scope, "scope_key": sk,
            "law": "000001", "law_name": "시험법", "art": 2000, "para": 1, "item": 1000,
            "body": "소속 공무원을 말한다", "text": "정의", "ext": false
        });
        v.as_object_mut().unwrap();
        v.to_string()
    };
    for (scope, sk) in [
        (serde_json::json!("법"), serde_json::json!("000001:2000:1")),
        (serde_json::json!("항"), serde_json::json!("")),
        (serde_json::json!("항"), serde_json::json!("000001:2000:2")),
        (serde_json::json!("없는범위"), serde_json::json!("")),
    ] {
        write_shards(&shards, &[], &[], &[mk_def(scope.clone(), sk.clone())], &[]);
        assert!(!run(&shards, &out, &[]).status.success(), "{scope} {sk} 는 불일치");
    }
    // 생산자 계약에 맞는 지역 범위는 통과하고 그룹도 된다
    let good = vec![
        mk_def(serde_json::json!("항"), serde_json::json!("000001:2000:1")),
        {
            let mut v: serde_json::Value = serde_json::from_str(&mk_def(
                serde_json::json!("항"),
                serde_json::json!("000001:2000:1"),
            ))
            .unwrap();
            v["body"] = serde_json::json!("선출직 정무직 위원만을 말한다");
            v.to_string()
        },
    ];
    write_shards(&shards, &[], &[], &good, &[]);
    let r = run(&shards, &out, &[]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    assert_eq!(fs::read_to_string(out.join("definition_conflicts.jsonl")).unwrap().lines().count(), 1);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn hardlink_duplicate_detected_and_failure_cleans_temp_dir() {
    let root = tmpdir("hardlink");
    let shards = root.join("shards");
    write_shards(&shards, &[], &[], &[], &[]);
    fs::hard_link(shards.join("norm-00.jsonl"), shards.join("norm-01.jsonl")).unwrap();
    let out = root.join("out");
    let r = run(&shards, &out, &[]);
    assert!(!r.status.success(), "하드링크로 같은 inode 를 가리키는 샤드는 중복이다");
    assert!(String::from_utf8_lossy(&r.stderr).contains("같은 샤드 파일"));

    // 처리 중 패닉이 나면 임시 디렉터리가 남지 않는다
    let root2 = tmpdir("tmpclean");
    let shards2 = root2.join("shards");
    let mut bad: serde_json::Value = serde_json::from_str(&norm_rec("000001", "시험법", "OBL", 1000, 1)).unwrap();
    bad["mod"] = serde_json::json!("MAYBE");
    write_shards(&shards2, &[bad.to_string()], &[], &[], &[]);
    let out2 = root2.join("out");
    let r = run(&shards2, &out2, &[]);
    assert!(!r.status.success(), "잘못된 mod 는 실패해야 한다");
    let leftovers: Vec<String> = fs::read_dir(&out2)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".klaw-norm-tmp-"))
        .collect();
    assert!(leftovers.is_empty(), "실패 뒤 임시 디렉터리가 남았다: {leftovers:?}");
    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&root2);
}

#[cfg(unix)]
#[test]
fn dangling_symlink_output_into_shards_rejected_before_creation() {
    use std::os::unix::fs::symlink;
    let root = tmpdir("dangling");
    let shards = root.join("shards");
    write_shards(&shards, &[], &[], &[], &[]);
    let link = root.join("outlink");
    symlink(shards.join("newdir"), &link).unwrap();
    let out = link.join("sub");
    let r = run(&shards, &out, &[]);
    assert!(!r.status.success(), "입력 안을 가리키는 깨진 링크 출력 경로는 거부돼야 한다");
    assert!(!shards.join("newdir").exists(), "거부 전에 입력 안에 디렉터리를 만들면 안 된다");
    let _ = fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn non_utf8_arg_is_usage_error_and_probe_reports_flush_and_input_errors() {
    use std::io::Write;
    use std::os::unix::ffi::OsStringExt;
    let bad = std::ffi::OsString::from_vec(vec![b'x', 0xff]);
    let out = Command::new(bin()).arg("check").arg(bad).output().unwrap();
    assert_eq!(out.status.code(), Some(2), "비UTF-8 인자는 사용법 오류이어야 한다: {}", String::from_utf8_lossy(&out.stderr));
    assert!(!String::from_utf8_lossy(&out.stderr).contains("panicked"));

    // 작은 출력이 flush 에서 실패하면 종료 코드 0 이 아니다
    if Path::new("/dev/full").exists() {
        let full = fs::OpenOptions::new().write(true).open("/dev/full").unwrap();
        let mut child = Command::new(bin())
            .arg("probe-qty")
            .stdin(Stdio::piped())
            .stdout(Stdio::from(full))
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all("\"3년 이내\"\n".as_bytes()).unwrap();
        let r = child.wait_with_output().unwrap();
        assert!(!r.status.success(), "flush 실패를 종료 코드 0 으로 숨기면 안 된다");
    }

    // 입력 오류로 끝나기 전에 앞부분 정상 출력을 비운다
    let mut child = Command::new(bin())
        .arg("probe-qty")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut si = child.stdin.take().unwrap();
        si.write_all("\"3년 이내\"\nnot json\n".as_bytes()).unwrap();
    }
    let r = child.wait_with_output().unwrap();
    assert_eq!(r.status.code(), Some(2));
    let so = String::from_utf8_lossy(&r.stdout);
    assert!(so.starts_with('['), "앞부분 정상 출력이 남아야 한다: {so:?}");
}

#[cfg(unix)]
#[test]
fn many_norm_shards_do_not_keep_all_side_files_open() {
    // 옆 기록 파일을 샤드 수만큼 열어 두면 열린 파일 제한에서 실패한다
    let root = tmpdir("fd");
    let shards = root.join("shards");
    fs::create_dir_all(&shards).unwrap();
    for i in 0..48 {
        let p = shards.join(format!("norm-{i:02}.jsonl"));
        let lines = [
            norm_rec("000001", "가법", "OBL", 1000 + i as i64 * 1000, 1),
            norm_rec("000002", "나법", "PROH", 2000 + i as i64 * 1000, 2),
        ];
        fs::write(&p, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
    }
    for pre in ["qty", "def", "dl"] {
        fs::write(shards.join(format!("{pre}-00.jsonl")), "").unwrap();
    }
    let out = root.join("out");
    let r = Command::new("sh")
        .arg("-c")
        .arg("ulimit -n 32; exec \"$@\"")
        .arg("sh")
        .arg(bin())
        .args(["check", "--shards", shards.to_str().unwrap(), "--out", out.to_str().unwrap(), "--jobs", "1"])
        .output()
        .unwrap();
    assert!(r.status.success(), "옆 기록 파일을 모두 열어 두면 안 된다: {}", String::from_utf8_lossy(&r.stderr));
    let stats: serde_json::Value = serde_json::from_str(&fs::read_to_string(out.join("check_stats.json")).unwrap()).unwrap();
    assert_eq!(stats["conflicts"], 48);
    let _ = fs::remove_dir_all(&root);
}

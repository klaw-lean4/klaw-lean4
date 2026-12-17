//! `klaw-sem` 실행기 경계 시험 (#760).

use super::*;
use serde_json::json;

fn args(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "klaw_sem_760_{tag}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// #760: `opts` 가 알 수 없는 옵션을 받아들이고, 중복은 마지막이 이기며, 값 자리의 다음 옵션을 값으로 흡수했다.
#[test]
fn issue_760_option_boundaries_are_enforced() {
    let spec = run_spec();
    assert!(opts(&args(&["--laws", "a", "--bogus", "1"]), spec).is_err(), "알 수 없는 옵션은 오류여야 함");
    assert!(opts(&args(&["--laws", "a", "--laws", "b"]), spec).is_err(), "중복 옵션은 오류여야 함");
    assert!(opts(&args(&["--laws", "--ord-deleg-only", "--out", "d"]), spec).is_err(), "값 자리 옵션 흡수");
    assert!(opts(&args(&["--laws"]), spec).is_err(), "값 없는 옵션은 오류여야 함");
    assert!(opts(&args(&["laws", "a"]), spec).is_err(), "`--` 없는 인자는 오류여야 함");
    let o = opts(&args(&["--laws", "a", "--ord-deleg-only"]), spec).unwrap();
    assert_eq!(o.get("laws").map(String::as_str), Some("a"));
    assert!(o.contains_key("ord-deleg-only"));
}

/// #760: `--ord-deleg-only` 는 다른 명령에서도 받아들여졌다.
#[test]
fn issue_760_ord_deleg_only_is_run_only() {
    assert!(opts(&args(&["--laws", "a", "--sem-dir", "s", "--ord-deleg-only"]), penalty_spec()).is_err());
    assert!(opts(&args(&["--laws", "a", "--refs", "r", "--ord-deleg-only"]), chains_spec()).is_err());
}

/// #760: `--version`+`--ksem-dir`, `--chains`+`--refs` 를 함께 주면 하나가 침묵으로 이겼다.
#[test]
fn issue_760_exclusive_options_are_rejected() {
    let both = opts(&args(&["--laws", "a", "--out", "o", "--version", "v", "--ksem-dir", "k"]), run_spec()).unwrap();
    assert!(validate_run(&both).is_err(), "--version 과 --ksem-dir 동시 지정은 오류여야 함");
    let both2 = opts(&args(&["--laws", "a", "--out", "o", "--version", "v", "--chains", "c", "--refs", "r"]), run_spec()).unwrap();
    assert!(validate_run(&both2).is_err(), "--chains 와 --refs 동시 지정은 오류여야 함");
    let ok = opts(&args(&["--laws", "a", "--out", "o", "--version", "v"]), run_spec()).unwrap();
    assert!(validate_run(&ok).is_ok());
}

/// #760: `--window` 파싱 실패는 `unwrap` 패닉이고, 거대한 값은 선할당으로 이어졌다.
#[test]
fn issue_760_window_parse_and_capacity() {
    let bad = opts(&args(&["--laws", "a", "--window", "abc"]), run_spec()).unwrap();
    assert!(parse_window(&bad, 4).is_err(), "`--window abc` 는 오류여야 함");
    let zero = opts(&args(&["--laws", "a", "--window", "0"]), run_spec()).unwrap();
    assert!(parse_window(&zero, 4).is_err());
    let huge = opts(&args(&["--laws", "a", "--window", "18446744073709551615"]), run_spec()).unwrap();
    assert!(parse_window(&huge, 4).is_err(), "64비트를 넘는 --window 는 오류여야 함");
    assert!(batch_capacity(18446744073709551615usize.min(i64::MAX as usize)) <= 4096, "거대한 --window 로 선할당하면 안 됨");
}

/// #760: `for_each_law` 가 `law: null` 오류 줄을 집계 없이 건너뛰었고, `articles` 가 함께 있는 감싸기 줄은 풀지 않았다.
#[test]
fn issue_760_for_each_law_reports_error_lines_and_unwraps() {
    let d = tmp_dir("laws");
    let p = d.join("laws.jsonl");
    let body = format!(
        "{}\n{}\n{}\n",
        json!({"file": "a.xml", "law": null, "err": "parse failed"}),
        json!({"file": "b.xml", "law": {"id": "000002", "name": "시험법", "kind": "법률"}, "articles": [{"code": 1000, "text": "", "paras": []}]}),
        json!({"file": "c.xml", "law": null, "err": "bad xml"})
    );
    std::fs::write(&p, body).unwrap();
    let mut ids: Vec<String> = vec![];
    let scan = for_each_law(&p.to_string_lossy(), |l| {
        ids.push(klaw_rec::text::py_str(l.get("id").unwrap_or(&Value::Null)));
        true
    })
    .unwrap();
    assert_eq!(scan.errs, 2, "오류 줄을 집계해야 함: {scan:?}");
    assert_eq!(ids, vec!["000002"], "감싸기 줄을 풀이 안 함: {ids:?}");

    // 오류 줄만 있는 파일은 빈 산출물로 성공하면 안 된다.
    std::fs::write(&p, format!("{}\n", json!({"file": "a.xml", "law": null, "err": "parse failed"}))).unwrap();
    assert!(for_each_law(&p.to_string_lossy(), |_| true).is_err(), "전건 오류는 오류여야 함");
    let _ = std::fs::remove_dir_all(&d);
}

/// #760: `write_ord_deleg` 가 법령별 추출 오류를 `if let Ok` 로 버렸다.
#[test]
fn issue_760_ord_deleg_extraction_error_is_reported() {
    let d = tmp_dir("ord");
    let p = d.join("laws.jsonl");
    // 이름이 빠진 법령은 `extract_ord_deleg_law` 가 오류를 낸다(조례 위임 추출 실패).
    std::fs::write(&p, format!("{}\n", json!({"id": "000001", "kind": "법률", "articles": []}))).unwrap();
    let r = write_ord_deleg(&p.to_string_lossy(), &d.join("out"));
    assert!(r.is_err(), "조례 위임 추출 실패는 오류여야 함: {r:?}");
    let _ = std::fs::remove_dir_all(&d);
}

/// #760: refs 의 비문자 `src`/`dst` 는 `None` 으로 침묵 변환돼 간선이 사라졌다.
#[test]
fn issue_760_ref_pairs_reject_non_string_endpoints() {
    let d = tmp_dir("refs");
    let p = d.join("refs.jsonl");
    std::fs::write(&p, format!("{}\n", json!({"src": 1, "dst": "000002"}))).unwrap();
    assert!(ref_pairs(&p.to_string_lossy()).is_err(), "비문자 src 는 오류여야 함");
    std::fs::write(&p, format!("{}\n", json!({"src": "000001", "dst": null}))).unwrap();
    assert!(ref_pairs(&p.to_string_lossy()).is_ok(), "dst null 은 빈 인용(허용)");
    std::fs::write(&p, "{not json\n").unwrap();
    assert!(ref_pairs(&p.to_string_lossy()).is_err(), "깨진 refs 줄은 오류여야 함");
    let _ = std::fs::remove_dir_all(&d);
}

/// #760: 법령 id 가 `py_str` 로 바뀌어 `1` 과 `"1"` 이 같은 법령으로 충돌했다.
#[test]
fn issue_760_duplicate_law_ids_are_rejected() {
    let d = tmp_dir("dup");
    let p = d.join("laws.jsonl");
    let body = format!(
        "{}\n{}\n",
        json!({"id": 1, "name": "가법", "kind": "법률", "articles": []}),
        json!({"id": "1", "name": "나법", "kind": "법률", "articles": []})
    );
    std::fs::write(&p, body).unwrap();
    let r = read_briefs(&p.to_string_lossy());
    assert!(r.is_err(), "중복 id 는 오류여야 함: {:?}", r.map(|b| b.len()));
    let _ = std::fs::remove_dir_all(&d);
}

/// #760: id 에 `../` 가 들어가면 sem 캐시·penalty·준용 읽기가 출력 디렉터리 밖으로 나갔다.
#[test]
fn issue_760_unsafe_law_ids_are_rejected() {
    let d = tmp_dir("escape");
    let p = d.join("laws.jsonl");
    for bad in ["../evil", "00/01", "..", ".", "a\\b", ""] {
        std::fs::write(&p, format!("{}\n", json!({"id": bad, "name": "탈출법", "kind": "법률", "articles": []}))).unwrap();
        assert!(read_briefs(&p.to_string_lossy()).is_err(), "위험한 id 는 오류여야 함: {bad:?}");
    }
    std::fs::write(&p, format!("{}\n", json!({"id": "000001", "name": "정상법", "kind": "법률", "articles": []}))).unwrap();
    assert!(read_briefs(&p.to_string_lossy()).is_ok());
    let _ = std::fs::remove_dir_all(&d);
}

/// #760: 옵션 서명이 경로 문자열만 해시해 같은 경로의 내용 교체가 반영되지 않았다.
#[test]
fn issue_760_option_signature_tracks_file_contents() {
    let d = tmp_dir("sig");
    let lib = d.join("kiwi.lib");
    let extra = d.join("extra.jsonl");
    let model = d.join("model");
    std::fs::create_dir_all(&model).unwrap();
    std::fs::write(model.join("m.bin"), "m1").unwrap();
    std::fs::write(&lib, "v1").unwrap();
    std::fs::write(&extra, "a").unwrap();
    let o = opts(
        &args(&[
            "--laws",
            "a",
            "--out",
            "o",
            "--version",
            "v",
            "--kiwi-lib",
            &lib.to_string_lossy(),
            "--kiwi-model",
            &model.to_string_lossy(),
            "--ord-deleg",
            &extra.to_string_lossy(),
        ]),
        run_spec(),
    )
    .unwrap();
    let s1 = rec_opt_sig(&o, "v").unwrap();
    std::fs::write(&lib, "v2").unwrap();
    let s2 = rec_opt_sig(&o, "v").unwrap();
    assert_ne!(s1, s2, "--kiwi-lib 내용 교체가 서명에 반영되지 않음");
    std::fs::write(model.join("m.bin"), "m2").unwrap();
    let s3 = rec_opt_sig(&o, "v").unwrap();
    assert_ne!(s2, s3, "--kiwi-model 내용 교체가 서명에 반영되지 않음");
    std::fs::write(&extra, "b").unwrap();
    let s4 = rec_opt_sig(&o, "v").unwrap();
    assert_ne!(s3, s4, "추가 --ord-deleg 파일 내용 교체가 서명에 반영되지 않음");
    let _ = std::fs::remove_dir_all(&d);
}

/// #760: 샤드 정리는 확장자 `jsonl` 소문자만 지워 `.JSONL` 잔류물이 남았다.
#[test]
fn issue_760_shard_cleanup_is_case_insensitive() {
    let d = tmp_dir("shards");
    std::fs::write(d.join("norm-01.jsonl"), "x\n").unwrap();
    std::fs::write(d.join("norm-02.JSONL"), "y\n").unwrap();
    std::fs::write(d.join("keep.txt"), "z\n").unwrap();
    cleanup_shards(&d).unwrap();
    assert!(!d.join("norm-01.jsonl").exists());
    assert!(!d.join("norm-02.JSONL").exists(), "대문자 확장자 잔류물이 남음");
    assert!(d.join("keep.txt").exists());
    let _ = std::fs::remove_dir_all(&d);
}

/// #760: `version_from_dir` 은 `_ksem_fast.c` 를 읽지 못하면 없는 것으로 보고 해시를 냈다.
#[test]
fn issue_760_version_from_dir_separates_absence_from_read_error() {
    let d = tmp_dir("ver");
    std::fs::write(d.join("ksem.py"), "# ksem").unwrap();
    assert!(klaw_sem::version_from_dir(&d).is_ok(), "_ksem_fast.c 가 없는 것은 정상");
    std::fs::create_dir_all(d.join("_ksem_fast.c")).unwrap();
    assert!(klaw_sem::version_from_dir(&d).is_err(), "읽을 수 없는 _ksem_fast.c 는 오류여야 함");
    let _ = std::fs::remove_dir_all(&d);
}

/// #760: 법령 오류로 penalty 단계를 건너뛰면서도 옛 penalty 산출 파일이 남았다.
#[test]
fn issue_760_stale_penalty_outputs_removed_when_step_skipped() {
    let bin = bin_path().expect("klaw-sem 실행 파일을 찾지 못했다 (CLI 시험이 조용히 건너뛰어짐)");
    let d = tmp_dir("stale_pen");
    let laws = d.join("laws.jsonl");
    let out = d.join("out");
    let pen = d.join("penalty.jsonl");
    let stats = d.join("penalty-stats.json");
    std::fs::write(&laws, format!("{}\n", json!({"id": "BAD2", "name": "실패법", "kind": "법률", "articles": "not_a_list"}))).unwrap();
    std::fs::write(&pen, "{\"stale\":1}\n").unwrap();
    std::fs::write(&stats, "{}").unwrap();
    let status = std::process::Command::new(bin)
        .args([
            "run",
            "--laws",
            &laws.to_string_lossy(),
            "--out",
            &out.to_string_lossy(),
            "--version",
            "vtest",
            "--penalty",
            &pen.to_string_lossy(),
            "--penalty-stats",
            &stats.to_string_lossy(),
            "--jobs",
            "1",
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(1));
    assert!(!pen.exists(), "법령 오류로 penalty 를 건너뛰면 옛 산출물을 지워야 함");
    assert!(!stats.exists());
    let _ = std::fs::remove_dir_all(&d);
}

/// 이 크레이트의 실행 파일. 단위 시험은 `target/debug/build/...` 아래에서 돌아 바로 옆에 없으므로
/// 위로 올라가며 `klaw-sem` 실행 파일을 찾는다.
fn bin_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let mut d = exe.parent()?;
    for _ in 0..6 {
        let cand = d.join("klaw-sem");
        if cand.is_file() {
            return Some(cand);
        }
        d = d.parent()?;
    }
    None
}

#[test]
fn test_opts_ord_deleg_only_flag() {
    let o = opts(&args(&["--laws", "a.jsonl", "--out", "out_dir", "--ord-deleg-only", "--jobs", "4"]), run_spec()).unwrap();
    assert_eq!(o.get("laws").map(String::as_str), Some("a.jsonl"));
    assert_eq!(o.get("out").map(String::as_str), Some("out_dir"));
    assert!(o.contains_key("ord-deleg-only"));
    assert_eq!(o.get("jobs").map(String::as_str), Some("4"));

    let trailing = args(&["--laws", "a.jsonl", "--out", "out_dir", "--ord-deleg-only"]);
    let o2 = opts(&trailing, run_spec()).unwrap();
    assert!(o2.contains_key("ord-deleg-only"));
}

#[test]
fn test_write_ord_deleg_empty_and_match() {
    let d = tmp_dir("ord_deleg_ok");
    let laws_p = d.join("laws.jsonl");
    let law = json!({
        "id": "000001",
        "name": "시험법",
        "kind": "법률",
        "articles": [{
            "code": 100,
            "text": "필요한 사항은 조례로 정한다.",
            "paras": []
        }]
    });
    std::fs::write(&laws_p, format!("{}\n", law)).unwrap();
    let out_dir = d.join("out");
    let out_file = write_ord_deleg(&laws_p.to_string_lossy(), &out_dir).unwrap();
    assert!(out_file.exists());
    let body = std::fs::read_to_string(&out_file).unwrap();
    assert!(body.contains("시험법"));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn test_worker_does_not_commit_poisoned_cache_and_heals_existing_poison() {
    let d = tmp_dir("cache_guard");
    let sem_dir = d.join("sem");
    std::fs::create_dir_all(&sem_dir).unwrap();

    // 1) articles 필드가 숫자인 불량 법령: process_rows/sem_law 실패 시 sem/<id>.jsonl 이 생성되면 안 된다.
    let bad_law = json!({
        "id": "BAD001",
        "name": "불량시험법",
        "kind": "법률",
        "sha256": "deadbeef",
        "articles": "not_a_list"
    });
    let env = Env {
        sem_dir: &sem_dir,
        version: "vtest",
        style: Style::Std,
        chains: None,
        knp: None,
        ord_deleg: None,
        rec: None,
    };
    let w_bad = sem::worker(&bad_law, &env);
    assert!(w_bad.err.is_some(), "불량 법령은 오류가 반환되어야 함");
    assert!(!sem_dir.join("BAD001.jsonl").exists(), "검증 실패 법령의 캐시가 디스크에 남으면 안 됨");

    // 2) 기존에 잘못 기록된 오염 캐시("ir": [[{...}]])가 있을 때 폐기 후 정상 재분석되는지 검증
    let good_law = json!({
        "id": "GOOD001",
        "name": "정상시험법",
        "kind": "법률",
        "sha256": "cafebabe",
        "effective": "20260101",
        "articles": [{
            "code": 1000,
            "title": "목적",
            "text": "제1조(목적) 시장은 계획을 수립하여야 한다.",
            "deleted": false,
            "paras": []
        }]
    });
    let sig = sem::law_input_sig(&good_law);
    let poisoned_path = sem_dir.join("GOOD001.jsonl");
    let poisoned_body = format!(
        "{}\n{}\n",
        json!({"_meta": true, "sha256": "cafebabe", "version": "vtest", "ast": sig}),
        json!({
            "law": "GOOD001",
            "art": 1000,
            "para": 0,
            "item": 0,
            "sub": 0,
            "clause": 0,
            "proviso": false,
            "ok": true,
            "readings": 1,
            "ir": [[{"mod": "ITEM", "np": "오염"}]]
        })
    );
    std::fs::write(&poisoned_path, poisoned_body).unwrap();

    let w_healed = sem::worker(&good_law, &env);
    assert!(w_healed.err.is_none(), "오염 캐시 폐기 후 재분석 성공해야 함: {:?}", w_healed.err);
    assert!(!w_healed.cached, "오염 캐시는 캐시 히트로 치면 안 됨");
    let healed_text = std::fs::read_to_string(&poisoned_path).unwrap();
    assert!(!healed_text.contains("[[{"), "재기록된 캐시에는 이중 리스트가 없어야 함: {healed_text}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn test_cli_run_exits_nonzero_on_law_error() {
    let bin = bin_path().expect("klaw-sem 실행 파일을 찾지 못했다 (CLI 시험이 조용히 건너뛰어짐)");
    let dir = tmp_dir("cli_fail");
    let laws_p = dir.join("laws.jsonl");
    let out_dir = dir.join("out");
    let pen_p = dir.join("penalty.jsonl");
    let rep_p = dir.join("report.json");
    std::fs::create_dir_all(out_dir.join("sem").join("_rec")).unwrap();
    // 손상된 구버전 sem 캐시 및 구버전 _rec 캐시·색인이 남아 있어도 재분석 실패 시 모두 정리되고 rc=1 로 종료해야 한다.
    std::fs::write(out_dir.join("sem").join("BADCLI.jsonl"), "{corrupt_stale_cache\n").unwrap();
    let rec_ver_str = "[\"vtest\",\"rhash\",false]";
    let rec_ver_p = klaw_rec::recpkl::ver_of(rec_ver_str).unwrap();
    let stale_rec_p = klaw_rec::recpkl::rec_path(&out_dir.join("sem").join("_rec"), "BADCLI");
    std::fs::write(&stale_rec_p, b"stale_rec_payload").unwrap();
    let mut stale_idx = klaw_rec::recpkl::Index::load(&out_dir.join("sem").join("_rec_index.pkl"), &rec_ver_p);
    stale_idx.map.insert(
        "BADCLI".into(),
        klaw_rec::recpkl::P::Tuple(vec![
            klaw_rec::recpkl::P::Str("old_sha".into()),
            klaw_rec::recpkl::P::Str("old_cs".into()),
            klaw_rec::recpkl::P::Str("old_sig".into()),
        ]),
    );
    stale_idx.save(&out_dir.join("sem").join("_rec_index.pkl")).unwrap();
    let bad_law = json!({
        "id": "BADCLI",
        "name": "실패법",
        "kind": "법률",
        "sha256": "1234",
        "articles": "not_a_list"
    });
    std::fs::write(&laws_p, format!("{bad_law}\n")).unwrap();
    let status = std::process::Command::new(bin)
        .args([
            "run",
            "--laws",
            &laws_p.to_string_lossy(),
            "--out",
            &out_dir.to_string_lossy(),
            "--version",
            "vtest",
            "--rec-ver",
            rec_ver_str,
            "--penalty",
            &pen_p.to_string_lossy(),
            "--report",
            &rep_p.to_string_lossy(),
            "--jobs",
            "1",
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(1), "법령 오류 발생 시 klaw-sem run 은 종료 코드 1 이어야 함");
    assert!(!out_dir.join("sem").join("BADCLI.jsonl").exists());
    assert!(!stale_rec_p.exists(), "실패 법령의 구버전 _rec 피클이 삭제되어야 함");
    let reloaded_idx = klaw_rec::recpkl::Index::load(&out_dir.join("sem").join("_rec_index.pkl"), &rec_ver_p);
    assert!(!reloaded_idx.map.contains_key("BADCLI"), "실패 법령이 _rec_index.pkl 에 남으면 안 됨");
    let rep_v: Value = serde_json::from_str(&std::fs::read_to_string(&rep_p).unwrap()).unwrap();
    assert_eq!(rep_v["errors"], json!(1));
    let _ = std::fs::remove_dir_all(&dir);
}

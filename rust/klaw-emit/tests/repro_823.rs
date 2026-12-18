//! 이슈 #823 재현: `lean_ident` 충돌, `Dates.lean` 정리 이름 중복, 비객체 인용 침묵 건너뜀,
//! dedup·`context`·`kind` 접힘, 항 타입 혼합·중복 보존, 파일·인자 경계.
//!
//! `klaw-emit` 바이너리를 실제로 돌려 종료 코드와 생성 코드를 확인한다(수정 전 코드에서 실패해야 한다).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TmpDir(PathBuf);

impl TmpDir {
    fn new(tag: &str) -> Self {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let p = std::env::temp_dir().join(format!("klaw_emit_823_{}_{}_{}", tag, std::process::id(), n));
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

fn bin() -> &'static str {
    static P: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    P.get_or_init(|| std::env::var("CARGO_BIN_EXE_klaw-emit").unwrap())
}

fn emit_args(dir: &Path) -> Command {
    let mut c = Command::new(bin());
    c.arg("--laws")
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
    c
}

fn run_emit(dir: &Path, laws: &str, refs: &str, faults: &str) -> Output {
    fs::write(dir.join("laws.jsonl"), laws).unwrap();
    fs::write(dir.join("refs.jsonl"), refs).unwrap();
    fs::write(dir.join("faults.jsonl"), faults).unwrap();
    emit_args(dir).output().unwrap()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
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
    walk(&dir.join("out/lean/KLawC/Laws"), &mut s);
    walk(&dir.join("out/lean/KLawC/Refs"), &mut s);
    for name in ["Dates.lean", "Periods.lean", "PenaltyTargets.lean"] {
        let p = dir.join("out/lean/KLawC").join(name);
        if p.exists() || fs::symlink_metadata(&p).is_ok() {
            if let Ok(t) = fs::read_to_string(&p) {
                s.push_str(&t);
                s.push('\n');
            }
        }
    }
    s
}

fn law(id: &str, name: &str, kind: &str, ctx: bool, articles: &str) -> String {
    format!(
        r#"{{"id":"{id}","name":"{name}","kind":"{kind}","sha256":"1111222233334444","effective":"20260101","context":{ctx},"articles":[{articles}],"annexes":[]}}"#
    )
}

const ONE_ART: &str = r#"{"code":1000,"deleted":false,"paras":[]}"#;

fn good_law() -> String {
    law("000001", "시험법", "법률", false, ONE_ART)
}

// ------------------------------------------------------------ 1. lean_ident

/// 정제된 결과와 같은 글자의 id 가 같은 Lean 이름을 만들면 두 정의가 한 이름이 된다.
#[test]
fn lean_ident_is_injective_over_sanitized_and_literal_escape_forms() {
    use sha2::{Digest, Sha256};
    let h = {
        let d = Sha256::digest(b"a-b");
        d.iter().map(|b| format!("{:02x}", b)).collect::<String>()
    };
    let sanitized = klaw_emit::lean_ident(&klaw_emit::pyval::parse_json(r#""a-b""#).unwrap());
    for tail in [8usize, 16] {
        let literal = format!("a_b_h{}", &h[..tail]);
        let other = klaw_emit::lean_ident(&klaw_emit::pyval::parse_json(&format!(r#""{literal}""#)).unwrap());
        assert_ne!(sanitized, other, "정제된 id 와 그 이름을 그대로 적은 id 가 같은 이름이 된다: {literal}");
    }
    // 빈 id 도 자기 이름을 갖고, 다른 id 와 섞이지 않는다.
    let empty = klaw_emit::lean_ident(&klaw_emit::pyval::parse_json(r#""""#).unwrap());
    let dash = klaw_emit::lean_ident(&klaw_emit::pyval::parse_json(r#""-""#).unwrap());
    assert_ne!(empty, dash);
    assert_ne!(empty, "L");
}

/// 두 법령이 같은 정의 이름을 만들면 emit 이 조용히 넘어가지 않고 멈춘다(정의 가림·중복 정의).
#[test]
fn emit_rejects_two_laws_that_share_one_lean_ident() {
    use sha2::{Digest, Sha256};
    let h = {
        let d = Sha256::digest("가:1".as_bytes());
        d.iter().map(|b| format!("{:02x}", b)).collect::<String>()
    };
    // `가:1` 의 정제 이름과, 그 이름을 그대로 적은 id
    let literal = format!("__1_h{}", &h[..8]);
    let laws = format!(
        "{}\n{}\n",
        law("가:1", "갑법", "법률", false, ONE_ART),
        law(&literal, "을법", "법률", false, ONE_ART)
    );
    let tmp = TmpDir::new("ident-collision");
    let out = run_emit(tmp.path(), &laws, "", "");
    let all = all_lean(tmp.path());
    let defs = all.matches("noncomputable def ").count();
    assert!(
        out.status.code() != Some(0) || defs >= 2,
        "같은 이름의 정의가 겹치는데 성공으로 끝났다: code={:?}\n{all}",
        out.status.code()
    );
    if out.status.code() == Some(0) {
        let mut names: Vec<&str> = all
            .lines()
            .filter_map(|l| l.strip_prefix("noncomputable def "))
            .map(|l| l.split(' ').next().unwrap())
            .collect();
        names.sort();
        let n = names.len();
        names.dedup();
        assert_eq!(names.len(), n, "정의 이름이 겹친다: {:?}", names);
    }
}

// ------------------------------------------------------------ 2. Dates.lean

/// 타입·앞자리 0 변형이 같은 정리 이름을 여러 번 만들면 Lean 이 중복 정의로 거부한다.
#[test]
fn invalid_dates_with_type_and_leading_zero_variants_emit_one_theorem() {
    let faults = [
        r#"{"grade":"M","kind":"invalidDate","law":"000001","date":[2026,2,30]}"#,
        r#"{"grade":"M","kind":"invalidDate","law":"000001","date":[2026,"2",30]}"#,
        r#"{"grade":"M","kind":"invalidDate","law":"000001","date":["2026",2,30]}"#,
        r#"{"grade":"M","kind":"invalidDate","law":"000001","date":[2026,"02",30]}"#,
    ]
    .join("\n")
        + "\n";
    let tmp = TmpDir::new("dates-dup");
    let out = run_emit(tmp.path(), &format!("{}\n", good_law()), "", &faults);
    let err = stderr(&out);
    assert_eq!(out.status.code(), Some(0), "stderr={err}");
    let dates = fs::read_to_string(tmp.path().join("out/lean/KLawC/Dates.lean")).unwrap();
    assert_eq!(
        dates.matches("theorem invalid_").count(),
        1,
        "같은 날짜의 정리가 여러 번 생성됐다:\n{dates}"
    );
    assert!(dates.contains("theorem invalid_2026_2_30 : Date.valid 2026 2 30 = false"), "{dates}");
}

/// 달력에 있는 날짜를 `invalidDate` 로 넘기면 지금은 빌드할 때서야 `decide` 가 실패한다.
#[test]
fn invalid_date_fault_with_a_real_calendar_date_is_rejected_at_emit() {
    let fault = r#"{"grade":"M","kind":"invalidDate","law":"000001","date":[2026,2,28]}"#;
    let tmp = TmpDir::new("dates-valid");
    let out = run_emit(tmp.path(), &format!("{}\n", good_law()), "", &format!("{fault}\n"));
    assert_eq!(out.status.code(), Some(1), "stderr={}", stderr(&out));
    assert!(!all_lean(tmp.path()).contains("invalid_2026_2_28"), "달력에 있는 날짜의 정리를 생성했다");
}

// ------------------------------------------------------------ 3. 인용 입력

/// 인용 줄이 객체가 아니면 status 가 없다는 이유로 조용히 빠진다.
#[test]
fn non_object_ref_lines_are_rejected_instead_of_silently_skipped() {
    for bad in [r#"[1, 2]"#, r#""ok""#, "123", "null", "true"] {
        let tmp = TmpDir::new("ref-nonobj");
        let out = run_emit(tmp.path(), &format!("{}\n", good_law()), &format!("{bad}\n"), "");
        assert_eq!(out.status.code(), Some(1), "{bad} 를 받아들였다: stderr={}", stderr(&out));
    }
    // 객체지만 status 가 없는 줄도 깨진 입력이다.
    let tmp = TmpDir::new("ref-nostatus");
    let out = run_emit(
        tmp.path(),
        &format!("{}\n", good_law()),
        "{\"src\":\"000001\",\"src_art\":1000,\"dst\":\"000001\",\"dst_art\":1000,\"dst_para\":0,\"dst_item\":0}\n",
        "",
    );
    assert_eq!(out.status.code(), Some(1), "status 없는 인용 줄을 받아들였다: stderr={}", stderr(&out));
}

/// 대상의 인용 여러 행에서 dst_name 이 실제 법령 이름과 다르면 `·` 로 이어 붙이지 않고 오류다(#875).
/// 첫 행에 이름이 없고 뒤 행에 이름이 있으면 그 이름을 쓴다.
#[test]
fn ref_group_comment_rejects_mismatched_dst_name_and_tolerates_a_missing_first_name() {
    let rows = concat!(
        r#"{"status":"ok","src":"000001","src_art":1000,"dst":"000002","dst_name":"갑법","dst_art":1000,"dst_para":0,"dst_item":0}"#,
        "\n",
        r#"{"status":"ok","src":"000001","src_art":1001,"dst":"000002","dst_name":"을법","dst_art":1000,"dst_para":0,"dst_item":0}"#,
        "\n",
    );
    let laws = format!("{}\n{}\n", good_law(), law("000002", "갑법", "법률", false, ONE_ART));
    let tmp = TmpDir::new("ref-names");
    let out = run_emit(tmp.path(), &laws, rows, "");
    assert_eq!(out.status.code(), Some(1), "다른 이름을 받아들였다: {}", stderr(&out));
    assert!(stderr(&out).contains("이름"), "{}", stderr(&out));

    // 같은 이름의 행 둘은 한 번만 센다.
    let rows_ok = concat!(
        r#"{"status":"ok","src":"000001","src_art":1000,"dst":"000002","dst_name":"갑법","dst_art":1000,"dst_para":0,"dst_item":0}"#,
        "\n",
        r#"{"status":"ok","src":"000001","src_art":1001,"dst":"000002","dst_name":"갑법","dst_art":1000,"dst_para":0,"dst_item":0}"#,
        "\n",
    );
    let tmp_ok = TmpDir::new("ref-names-ok");
    let out_ok = run_emit(tmp_ok.path(), &laws, rows_ok, "");
    assert_eq!(out_ok.status.code(), Some(0), "stderr={}", stderr(&out_ok));
    let all = all_lean(tmp_ok.path());
    assert!(all.contains("「갑법」"), "실제 이름이 없다: {all}");

    // 첫 행에 dst_name 이 없고 뒤 행에 있으면 그 이름을 쓴다.
    let rows2 = concat!(
        r#"{"status":"ok","src":"000001","src_art":1000,"dst":"000002","dst_art":1000,"dst_para":0,"dst_item":0}"#,
        "\n",
        r#"{"status":"ok","src":"000001","src_art":1001,"dst":"000002","dst_name":"갑법","dst_art":1000,"dst_para":0,"dst_item":0}"#,
        "\n",
    );
    let tmp2 = TmpDir::new("ref-names2");
    let out2 = run_emit(tmp2.path(), &laws, rows2, "");
    assert_eq!(out2.status.code(), Some(0), "첫 행에 이름이 없다는 이유로 실패했다: {}", stderr(&out2));
    assert!(all_lean(tmp2.path()).contains("갑법"));
}

/// 결함 kind 의 표기 변형(InvalidDate)과 비문자열 kind 는 날짜·기간 수집에서 조용히 빠진다.
#[test]
fn fault_kind_spelling_variants_and_non_string_kinds_are_rejected() {
    let variant = r#"{"grade":"M","kind":"InvalidDate","law":"000001","date":[2026,2,30]}"#;
    let tmp = TmpDir::new("kind-variant");
    let out = run_emit(tmp.path(), &format!("{}\n", good_law()), "", &format!("{variant}\n"));
    assert_eq!(out.status.code(), Some(1), "표기 변형 kind 를 받아들였다: stderr={}", stderr(&out));

    for bad_kind in ["null", "1", "true", r#"["invalidDate"]"#] {
        let f = format!(r#"{{"grade":"M","kind":{bad_kind},"law":"000001","date":[2026,2,30]}}"#);
        let tmp = TmpDir::new("kind-type");
        let out = run_emit(tmp.path(), &format!("{}\n", good_law()), "", &format!("{f}\n"));
        assert_eq!(out.status.code(), Some(1), "kind {bad_kind} 를 받아들였다: stderr={}", stderr(&out));
    }
}

// ------------------------------------------------------------ 4. dedup·context·kind

/// 같은 (id, kind) 레코드가 내용이 다르면 한쪽이 보고 없이 사라진다.
#[test]
fn conflicting_duplicate_law_records_are_reported() {
    let a = law("000001", "갑법", "법률", false, ONE_ART);
    let b = r#"{"id":"000001","name":"갑법 개정","kind":"법률","sha256":"9999888877776666","effective":"20270101","context":false,"articles":[{"code":2000,"deleted":false,"paras":[]}],"annexes":[]}"#;
    let tmp = TmpDir::new("dup-conflict");
    let out = run_emit(tmp.path(), &format!("{a}\n{b}\n"), "", "");
    let err = stderr(&out);
    assert_eq!(out.status.code(), Some(0), "stderr={err}");
    assert!(
        err.contains("경고") && err.contains("000001"),
        "내용이 다른 중복 레코드를 보고하지 않았다: {err}"
    );
}

/// `context: "false"` 문자열이 참으로 읽혀 문맥 전용 법령이 된다.
#[test]
fn string_context_flag_is_rejected() {
    let l = r#"{"id":"000001","name":"시험법","kind":"법률","sha256":"1111222233334444","effective":"20260101","context":"false","articles":[{"code":1000,"deleted":false,"paras":[]}],"annexes":[]}"#;
    let tmp = TmpDir::new("ctx-string");
    let out = run_emit(tmp.path(), &format!("{l}\n"), "", "");
    assert_eq!(out.status.code(), Some(1), "문자열 context 를 받아들였다: stderr={}", stderr(&out));
}

/// `kind` 가 null·숫자·불리언이면 빈 문자열로 접혀 kind 누락과 같은 dedup 키가 된다.
#[test]
fn non_string_law_kind_is_rejected() {
    for k in ["null", "1", "true"] {
        let l = format!(
            r#"{{"id":"000001","name":"시험법","kind":{k},"sha256":"1111222233334444","effective":"20260101","context":false,"articles":[{{"code":1000,"deleted":false,"paras":[]}}],"annexes":[]}}"#
        );
        let tmp = TmpDir::new("kind-nonstr");
        let out = run_emit(tmp.path(), &format!("{l}\n"), "", "");
        assert_eq!(out.status.code(), Some(1), "kind {k} 를 받아들였다: stderr={}", stderr(&out));
    }
}

/// 필요해지지 않은 문맥 법령은 law_chunk 를 거치지 않아 깨진 조문·sha256 도 검증 없이 통과한다.
#[test]
fn unused_context_law_with_broken_fields_is_rejected() {
    let broken = r#"{"id":"000002","name":"문맥법","kind":"법률","sha256":"1111222233334444","effective":"20260101","context":true,"articles":[{"deleted":false,"paras":[]}],"annexes":[]}"#;
    let tmp = TmpDir::new("ctx-broken");
    let out = run_emit(tmp.path(), &format!("{}\n{broken}\n", good_law()), "", "");
    assert_eq!(out.status.code(), Some(1), "깨진 문맥 법령을 통과시켰다: stderr={}", stderr(&out));

    let no_sha = r#"{"id":"000002","name":"문맥법","kind":"법률","effective":"20260101","context":true,"articles":[]}"#;
    let tmp = TmpDir::new("ctx-broken2");
    let out = run_emit(tmp.path(), &format!("{}\n{no_sha}\n", good_law()), "", "");
    assert_eq!(out.status.code(), Some(1), "sha256 없는 문맥 법령을 통과시켰다: stderr={}", stderr(&out));
}

// ------------------------------------------------------------ 5. 조 구조

/// 항 번호가 문자열 `"1"`(삭제)과 정수 `1`(현행)로 섞이면 현행 항이 삭제된 것으로 기록된다.
#[test]
fn mixed_item_number_types_do_not_mark_a_live_para_as_deleted() {
    let arts = concat!(
        r#"{"code":1000,"deleted":false,"paras":["#,
        r#"{"no":"1","deleted":true,"items":[]},"#,
        r#"{"no":1,"deleted":false,"items":[]}]}"#
    );
    let tmp = TmpDir::new("para-mixed");
    let out = run_emit(tmp.path(), &format!("{}\n", law("000001", "시험법", "법률", false, arts)), "", "");
    assert_eq!(out.status.code(), Some(0), "stderr={}", stderr(&out));
    let all = all_lean(tmp.path());
    // Art.mk code live paras items delParas moks — delParas 는 비어 있어야 한다.
    assert!(
        all.contains("(Art.mk (nat_lit 1000) true (cN (nat_lit 1) nilN) nilP2 nilN nilP3)"),
        "현행 항 1 이 삭제 항으로 기록됐다: {all}"
    );
}

/// 삭제된 항 목록(`delParas`)에는 항 dict 가 아니라 항 번호가 들어가야 한다.
/// (`sample_ext` 견본에서 실제로 났던 오류: `nat 는 Nat 정수가 아니다 (dict)`.)
#[test]
fn deleted_para_numbers_are_emitted_as_numbers_not_dicts() {
    let arts = concat!(
        r#"{"code":3000,"deleted":false,"paras":["#,
        r#"{"no":1,"deleted":false,"items":[]},"#,
        r#"{"no":2,"deleted":true,"items":[]}]}"#
    );
    let tmp = TmpDir::new("dps");
    let out = run_emit(tmp.path(), &format!("{}\n", law("000001", "시험법", "법률", false, arts)), "", "");
    assert_eq!(out.status.code(), Some(0), "stderr={}", stderr(&out));
    let all = all_lean(tmp.path());
    assert!(
        all.contains("(Art.mk (nat_lit 3000) true (cN (nat_lit 1) (cN (nat_lit 2) nilN)) nilP2 (cN (nat_lit 2) nilN) nilP3)"),
        "삭제된 항 번호가 잘못 나왔다: {all}"
    );
}

/// 같은 항·호·목 번호와 같은 별표 (kind, code) 중복은 목록에 그대로 남는다.
#[test]
fn duplicate_para_item_mok_and_annex_numbers_are_collapsed() {
    let arts = concat!(
        r#"{"code":1000,"deleted":false,"paras":["#,
        r#"{"no":1,"deleted":false,"items":[{"no":1,"deleted":false,"subs":[{"no":1,"deleted":false}]}]},"#,
        r#"{"no":1,"deleted":false,"items":[{"no":1,"deleted":false,"subs":[{"no":1,"deleted":false}]}]}]}"#
    );
    let l = format!(
        r#"{{"id":"000001","name":"시험법","kind":"법률","sha256":"1111222233334444","effective":"20260101","context":false,"articles":[{arts}],"annexes":[{{"kind":1,"code":1000}},{{"kind":1,"code":1000}}]}}"#
    );
    let tmp = TmpDir::new("struct-dup");
    let out = run_emit(tmp.path(), &format!("{l}\n"), "", "");
    assert_eq!(out.status.code(), Some(0), "stderr={}", stderr(&out));
    let all = all_lean(tmp.path());
    assert!(
        all.contains(
            "(Art.mk (nat_lit 1000) true (cN (nat_lit 1) nilN) (cP2 (nat_lit 1) (nat_lit 1) nilP2) nilN \
             (cP3 (nat_lit 1) (nat_lit 1) (nat_lit 1) nilP3))"
        ),
        "항·호·목 중복이 남았다: {all}"
    );
    assert!(
        all.contains("(cP2 (nat_lit 1) (nat_lit 1000) nilP2)"),
        "별표 중복이 남았다: {all}"
    );
}

/// `artlabel` 이 0·음수·불리언을 그럴듯한 조 표기로 바꿔 문서 주석(벌칙 표)을 만든다.
#[test]
fn artlabel_rejects_zero_negative_and_boolean_codes() {
    // 결함 인용의 조 표기: 0 은 `부칙` 이지만, 음수·불리언·조 코드(1000) 미만은 조 표기가 아니다.
    for art in ["-1", "true", "1", "999"] {
        let f = format!(
            r#"{{"grade":"A","kind":"danglingArticle","law":"000001","art":{art},"dst":"000001","dst_art":9999,"msg":"없는 조","quote":"제1조"}}"#
        );
        let tmp = TmpDir::new("artlabel");
        let out = run_emit(tmp.path(), &format!("{}\n", good_law()), "", &format!("{f}\n"));
        assert_eq!(out.status.code(), Some(1), "art {art} 를 받아들였다: stderr={}", stderr(&out));
    }
    // 벌칙 표(PenaltyTargets.lean)의 조 표기도 같은 규칙이다.
    for art in ["0", "-1", "true", "1"] {
        let tmp = TmpDir::new("artlabel-penalty");
        let rows = format!(
            r#"{{"law_name":"시험법","art":{art},"msg":"벌칙","target_mods":["OBL"]}}"#
        );
        fs::write(tmp.path().join("rows.jsonl"), format!("{rows}\n")).unwrap();
        let out = Command::new(bin())
            .arg("penalty")
            .arg("--rows")
            .arg(tmp.path().join("rows.jsonl"))
            .arg("--out")
            .arg(tmp.path().join("out"))
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "벌칙 표의 art {art} 를 받아들였다: stderr={}", stderr(&out));
    }
}

// ------------------------------------------------------------ 6. 파일·인자 경계

/// CLI 값이 다음 옵션을 값으로 흡수하고, `--jobs 0` 은 기본값으로 침묵 해석되며, 비UTF-8 인자는 패닉한다.
#[test]
fn cli_rejects_absorbed_values_zero_jobs_and_non_utf8_arguments() {
    let tmp = TmpDir::new("cli-values");
    fs::write(tmp.path().join("laws.jsonl"), format!("{}\n", good_law())).unwrap();
    fs::write(tmp.path().join("refs.jsonl"), "").unwrap();
    fs::write(tmp.path().join("faults.jsonl"), "").unwrap();

    let absorbed = emit_args(tmp.path())
        .arg("--mods")
        .arg("--out")
        .arg(tmp.path().join("out2"))
        .output()
        .unwrap();
    assert_eq!(absorbed.status.code(), Some(2), "stderr={}", stderr(&absorbed));

    let zero = emit_args(tmp.path()).arg("--jobs").arg("0").output().unwrap();
    assert_eq!(zero.status.code(), Some(2), "--jobs 0 을 받아들였다: stderr={}", stderr(&zero));

    use std::os::unix::ffi::OsStrExt;
    let non_utf8 = std::ffi::OsStr::from_bytes(b"laws\xff.jsonl");
    let bad = emit_args(tmp.path())
        .arg("--mods")
        .arg(non_utf8)
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(2), "비UTF-8 인자에서 패닉했다: stderr={}", stderr(&bad));
    assert!(!stderr(&bad).contains("panicked"), "{}", stderr(&bad));
}

/// `--mods` 쓰기는 링크를 따라가고 입력 파일과 같은 경로여도 막지 않는다.
#[test]
fn mods_output_does_not_follow_symlinks_or_overwrite_an_input() {
    let tmp = TmpDir::new("mods-link");
    let laws = tmp.path().join("laws.jsonl");
    fs::write(&laws, format!("{}\n", good_law())).unwrap();
    fs::write(tmp.path().join("refs.jsonl"), "").unwrap();
    fs::write(tmp.path().join("faults.jsonl"), "").unwrap();
    let target = tmp.path().join("target.txt");
    fs::write(&target, "원본\n").unwrap();
    std::os::unix::fs::symlink(&target, tmp.path().join("mods.json")).unwrap();

    let out = emit_args(tmp.path()).arg("--mods").arg(tmp.path().join("mods.json")).output().unwrap();
    assert_eq!(out.status.code(), Some(0), "stderr={}", stderr(&out));
    assert_eq!(fs::read_to_string(&target).unwrap(), "원본\n", "링크를 따라가 대상을 덮어썼다");
    let md = fs::symlink_metadata(tmp.path().join("mods.json")).unwrap();
    assert!(md.file_type().is_file(), "--mods 경로가 링크 그대로다");

    // --mods 가 입력 파일과 같은 경로면 입력을 덮어쓴다.
    let same = emit_args(tmp.path()).arg("--mods").arg(&laws).output().unwrap();
    assert_eq!(same.status.code(), Some(1), "입력과 같은 --mods 경로를 막지 않았다: stderr={}", stderr(&same));
    assert_eq!(
        fs::read_to_string(&laws).unwrap(),
        format!("{}\n", good_law()),
        "입력 laws.jsonl 을 --mods 로 덮어썼다"
    );
}

/// `Dates.lean` 제거를 `exists()` 로 판단해 깨진 심볼릭 링크가 남으면 stale 파일이 그대로다.
#[test]
fn stale_date_file_behind_a_broken_symlink_is_removed() {
    let tmp = TmpDir::new("broken-link");
    let dates = tmp.path().join("out/lean/KLawC/Dates.lean");
    fs::create_dir_all(dates.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(tmp.path().join("없는파일.lean"), &dates).unwrap();
    let out = run_emit(tmp.path(), &format!("{}\n", good_law()), "", "");
    assert_eq!(out.status.code(), Some(0), "stderr={}", stderr(&out));
    assert!(
        fs::symlink_metadata(&dates).is_err(),
        "깨진 링크 뒤의 stale Dates.lean 이 남았다"
    );
}

/// `kernel_tree` 가 비UTF-8 파일명을 손실 변환해 엉뚱한 이름을 읽으려 한다.
#[test]
fn kernel_tree_rejects_non_utf8_file_names() {
    use std::os::unix::ffi::OsStringExt;
    let tmp = TmpDir::new("kernel-nonutf8");
    let k = tmp.path().join("kernel");
    fs::create_dir_all(k.join("Core")).unwrap();
    fs::create_dir_all(k.join("Theories")).unwrap();
    fs::write(k.join("Theories/Fit.lean"), "-- 시험\n").unwrap();
    for f in ["Core.lean", "Theories.lean", "AuditCmd.lean"] {
        fs::write(k.join(f), "-- 시험\n").unwrap();
    }
    fs::write(k.join("Core/Refs.lean"), "-- 시험\n").unwrap();
    let bad = k.join("Core").join(std::ffi::OsString::from_vec(b"X\xff.lean".to_vec()));
    fs::write(&bad, "-- 시험\n").unwrap();
    // 손실 변환한 이름의 파일도 함께 둔다. lossy 로 읽으면 이 파일을 읽고 성공한다.
    fs::write(k.join("Core").join("X\u{fffd}.lean"), "-- 다른 파일\n").unwrap();
    fs::write(tmp.path().join("laws.jsonl"), format!("{}\n", good_law())).unwrap();
    fs::write(tmp.path().join("refs.jsonl"), "").unwrap();
    fs::write(tmp.path().join("faults.jsonl"), "").unwrap();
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
        .arg(&k)
        .arg("--jobs")
        .arg("1")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "비UTF-8 커널 파일명을 lossy 변환했다: stderr={}", stderr(&out));
}

/// 내용이 바뀐 파일을 다시 쓸 때 권한을 잃는다.
#[test]
fn rewriting_a_generated_file_keeps_its_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TmpDir::new("perm");
    let f1 = r#"{"grade":"M","kind":"invalidDate","law":"000001","date":[2026,2,30]}"#;
    let f2 = r#"{"grade":"M","kind":"invalidDate","law":"000001","date":[2026,2,31]}"#;
    let out = run_emit(tmp.path(), &format!("{}\n", good_law()), "", &format!("{f1}\n"));
    assert_eq!(out.status.code(), Some(0), "stderr={}", stderr(&out));
    let dates = tmp.path().join("out/lean/KLawC/Dates.lean");
    fs::set_permissions(&dates, fs::Permissions::from_mode(0o600)).unwrap();
    let out = run_emit(tmp.path(), &format!("{}\n", good_law()), "", &format!("{f2}\n"));
    assert_eq!(out.status.code(), Some(0), "stderr={}", stderr(&out));
    let mode = fs::metadata(&dates).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "다시 쓰면서 권한이 바뀌었다: {mode:o}");
}

// ------------------------------------------------------------ 함께 확인

/// 등급 A 가 아닌 결함의 `dst` 도 `needed` 에 들어가 생성되지 않는 결함 때문에 정의가 늘어난다.
#[test]
fn non_grade_a_fault_dst_does_not_force_a_context_law_definition() {
    let ctx_law = law("000002", "문맥법", "법률", true, ONE_ART);
    let fault = r#"{"grade":"M","kind":"copySplit","law":"000001","dst":"000002","msg":"같은 번호 사본"}"#;
    let tmp = TmpDir::new("nonA-dst");
    let out = run_emit(tmp.path(), &format!("{}\n{ctx_law}\n", good_law()), "", &format!("{fault}\n"));
    assert_eq!(out.status.code(), Some(0), "stderr={}", stderr(&out));
    let all = all_lean(tmp.path());
    assert!(!all.contains("def L000002 "), "생성되지 않는 결함의 대상 정의를 만들었다: {all}");
}

/// 인용 중복 행이 개수와 목록에 그대로 중복 반영된다.
#[test]
fn duplicate_ref_rows_are_counted_once() {
    let row = r#"{"status":"ok","src":"000001","src_art":1000,"dst":"000002","dst_name":"갑법","dst_art":1000,"dst_para":0,"dst_item":0}"#;
    // 선행 0 문자열이나 dst_name 누락이 섞인 동일 5-튜플도 한 번만 세되, 다른 행의 dst_name 은 보존해야 한다.
    let row_no_name_leading_zero =
        r#"{"status":"ok","src":"000001","src_art":"01000","dst":"000002","dst_art":"1000","dst_para":0,"dst_item":0}"#;
    let laws = format!("{}\n{}\n", good_law(), law("000002", "갑법", "법률", false, ONE_ART));
    let tmp = TmpDir::new("ref-dup");
    let out = run_emit(tmp.path(), &laws, &format!("{row_no_name_leading_zero}\n{row}\n"), "");
    assert_eq!(out.status.code(), Some(0), "stderr={}", stderr(&out));
    let all = all_lean(tmp.path());
    assert!(all.contains("인용 1개가"), "중복 행이 개수에 두 번 들어갔다: {all}");
    assert!(all.contains("갑법"), "뒤 행의 dst_name 이 빠졌다: {all}");
    assert_eq!(all.matches("(cR5 ").count(), 1, "중복 행이 목록에 두 번 들어갔다: {all}");
}

/// 삭제 항·조문 번호에 문자열·정수 혼합이나 다자리 문자열("10000" vs "2000")이 섞여도
/// TypeError 없이 수치 오름차순(ATree 이진 탐색 불변식)으로 정렬·병합된다.
#[test]
fn mixed_deleted_paras_and_string_article_codes_sort_numerically_and_preserve_atree_bst() {
    let arts = concat!(
        r#"{"code":"10000","deleted":false,"paras":[{"no":"10","deleted":true,"items":[]},{"no":2,"deleted":true}]},"#,
        r#"{"code":2000,"deleted":false,"paras":[]},"#,
        r#"{"code":"02000","deleted":true,"paras":[]}"#
    );
    let tmp = TmpDir::new("mixed-codes-dps");
    let out = run_emit(tmp.path(), &format!("{}\n", law("000001", "시험법", "법률", false, arts)), "", "");
    assert_eq!(out.status.code(), Some(0), "stderr={}", stderr(&out));
    let all = all_lean(tmp.path());
    // delParas: 2 가 "10" 보다 앞에 와야 하고, 삭제 항에 items 가 없어도 통과해야 한다.
    assert!(
        all.contains("(cN (nat_lit 2) (cN (nat_lit 10) nilN))"),
        "delParas 수치 정렬이 깨졌다: {all}"
    );
    // ATree: 2000 과 "02000" 은 대표(live=true) 1개 + dups(live=false) 1개로 분리되고,
    // 트리 순서상 2000 이 10000 보다 앞에 와야 ATree.find? 가 성립한다.
    let pos_2000 = all.find("(Art.mk (nat_lit 2000) true").expect("대표 2000 없음");
    let pos_10000 = all.find("(Art.mk (nat_lit 10000) true").expect("10000 없음");
    let pos_dup = all.find("(cA\n    (Art.mk (nat_lit 02000) false").expect("중복 02000 이 dups 로 분리되지 않음");
    assert!(pos_2000 < pos_10000 && pos_10000 < pos_dup, "ATree 수치 순서 또는 중복 분리가 깨졌다:\n{all}");
}

/// `--mods` 심볼릭 링크 대상이 이미 출력 내용과 같거나 비UTF-8 바이너리여도
/// 링크를 그대로 두거나 UnicodeDecodeError 로 죽지 않고 새 일반 파일로 교체하며,
/// 현재 디렉터리 기준 상대 파일명(`mods.json`)도 부모 경로 오류 없이 기록한다.
#[test]
fn mods_symlink_with_matching_or_binary_target_and_bare_filename_are_replaced_cleanly() {
    let tmp = TmpDir::new("mods-link-same");
    fs::write(tmp.path().join("laws.jsonl"), format!("{}\n", good_law())).unwrap();
    fs::write(tmp.path().join("refs.jsonl"), "").unwrap();
    fs::write(tmp.path().join("faults.jsonl"), "").unwrap();

    // 1) 먼저 상대 파일명 `mods.json` 으로 정상 출력 내용을 얻는다(빈 parent 경로 회귀 겸용).
    let first = Command::new(bin())
        .current_dir(tmp.path())
        .args(["--laws", "laws.jsonl", "--refs", "refs.jsonl", "--faults", "faults.jsonl", "--out", "out", "--jobs", "1", "--mods", "mods.json"])
        .arg("--kernel")
        .arg(kernel())
        .output()
        .unwrap();
    assert_eq!(first.status.code(), Some(0), "상대 파일명 --mods 실패: {}", stderr(&first));
    let expected = fs::read_to_string(tmp.path().join("mods.json")).unwrap();
    fs::remove_file(tmp.path().join("mods.json")).unwrap();

    // 2) 링크 대상이 이미 expected 와 똑같은 내용을 담고 있어도 링크가 일반 파일로 교체되어야 한다.
    let same_target = tmp.path().join("same_target.json");
    fs::write(&same_target, &expected).unwrap();
    std::os::unix::fs::symlink(&same_target, tmp.path().join("mods.json")).unwrap();
    let second = emit_args(tmp.path()).arg("--mods").arg(tmp.path().join("mods.json")).output().unwrap();
    assert_eq!(second.status.code(), Some(0), "stderr={}", stderr(&second));
    assert!(
        fs::symlink_metadata(tmp.path().join("mods.json")).unwrap().file_type().is_file(),
        "대상 내용이 같을 때 --mods 심볼릭 링크가 교체되지 않고 남았다"
    );

    // 3) 링크 대상이 비UTF-8 바이트여도 따라가 읽지 않고 새 일반 파일로 교체되어야 한다.
    fs::remove_file(tmp.path().join("mods.json")).unwrap();
    let bin_target = tmp.path().join("target.bin");
    fs::write(&bin_target, [0xffu8, 0xfe, 0x00]).unwrap();
    std::os::unix::fs::symlink(&bin_target, tmp.path().join("mods.json")).unwrap();
    let third = emit_args(tmp.path()).arg("--mods").arg(tmp.path().join("mods.json")).output().unwrap();
    assert_eq!(third.status.code(), Some(0), "비UTF-8 링크 대상에서 실패: {}", stderr(&third));
    assert_eq!(fs::read(&bin_target).unwrap(), vec![0xffu8, 0xfe, 0x00]);
    assert!(fs::symlink_metadata(tmp.path().join("mods.json")).unwrap().file_type().is_file());
}

/// 결함의 불리언 `art: false`·`null` 과 문자열 플래그(`kernel: "false"`, `first_day_counted: "false"`)도 거부한다.
#[test]
fn fault_false_boolean_art_and_string_flags_are_rejected() {
    for art in ["false", "null", r#""""#] {
        let f = format!(
            r#"{{"grade":"A","kind":"danglingArticle","law":"000001","art":{art},"dst":"000001","dst_art":9999,"msg":"없는 조","quote":"제1조"}}"#
        );
        let tmp = TmpDir::new("artlabel-falsy");
        let out = run_emit(tmp.path(), &format!("{}\n", good_law()), "", &format!("{f}\n"));
        assert_eq!(out.status.code(), Some(1), "결함 art {art} 가 부칙으로 침묵 변환됐다: stderr={}", stderr(&out));
    }

    let bad_kernel = r#"{"grade":"M","kernel":"false","kind":"danglingArticle","law":"000001","art":1000,"dst":"000001","dst_art":9999,"msg":"m"}"#;
    let tmp_k = TmpDir::new("str-kernel");
    let out_k = run_emit(tmp_k.path(), &format!("{}\n", good_law()), "", &format!("{bad_kernel}\n"));
    assert_eq!(out_k.status.code(), Some(1), "문자열 kernel 플래그를 받아들였다: {}", stderr(&out_k));

    let bad_fdc = r#"{"grade":"M","kind":"effectiveDate","form":"elapsed","first_day_counted":"false","law":"000001","law_name":"시험법","msg":"m","prom":[2020,1,1],"eff":[2020,1,2],"n":30,"unit":"days"}"#;
    let tmp_f = TmpDir::new("str-fdc");
    let out_f = run_emit(tmp_f.path(), &format!("{}\n", good_law()), "", &format!("{bad_fdc}\n"));
    assert_eq!(out_f.status.code(), Some(1), "문자열 first_day_counted 플래그를 받아들였다: {}", stderr(&out_f));
}

/// 조·항 `deleted` 누락·null 은 현행으로 접히지 않는다(생산자는 항상 채운다).
/// 호·목 `deleted` 는 생산자가 거짓일 때 생략하므로 누락을 허용한다.
#[test]
fn missing_article_or_para_deleted_is_rejected_but_item_mok_may_omit() {
    for arts in [
        r#"{"code":1000,"paras":[]}"#,
        r#"{"code":1000,"deleted":null,"paras":[]}"#,
        r#"{"code":1000,"deleted":false,"paras":[{"no":1,"items":[]}]}"#,
        r#"{"code":1000,"deleted":false,"paras":[{"no":1,"deleted":null,"items":[]}]}"#,
    ] {
        let tmp = TmpDir::new("deleted-missing");
        let out = run_emit(tmp.path(), &format!("{}\n", law("000001", "시험법", "법률", false, arts)), "", "");
        assert_eq!(out.status.code(), Some(1), "deleted 누락 {arts} 를 받아들였다: {}", stderr(&out));
    }
    let ok = r#"{"code":1000,"deleted":false,"paras":[{"no":1,"deleted":false,"items":[{"no":1,"subs":[{"no":1}]}]}]}"#;
    let tmp = TmpDir::new("deleted-omit-item");
    let out = run_emit(tmp.path(), &format!("{}\n", law("000001", "시험법", "법률", false, ok)), "", "");
    assert_eq!(out.status.code(), Some(0), "호·목 deleted 생략을 거부했다: {}", stderr(&out));
}

/// dedup 지문 경계: 값 안 `\0` 이동이나 조/항 구조 이동으로 다른 레코드가 같은 지문이 되면 안 된다.
#[test]
fn duplicate_fingerprint_distinguishes_nul_shift_and_structure_shift() {
    // effective/sha256 경계를 \0 으로 민 쌍 (구분자만 쓰면 같은 수열)
    let a = r#"{"id":"000001","name":"갑법\u0000x","kind":"법률","sha256":"1111222233334444","effective":"20260101","context":false,"articles":[{"code":1000,"deleted":false,"paras":[]}],"annexes":[]}"#;
    let b = r#"{"id":"000001","name":"갑법","kind":"법률","sha256":"1111222233334444","effective":"\u0000x20260101","context":false,"articles":[{"code":1000,"deleted":false,"paras":[]}],"annexes":[]}"#;
    let tmp = TmpDir::new("fp-nul");
    let out = run_emit(tmp.path(), &format!("{a}\n{b}\n"), "", "");
    let err = stderr(&out);
    assert_eq!(out.status.code(), Some(0), "stderr={err}");
    assert!(err.contains("경고") && err.contains("000001"), "\\0 경계 이동 중복을 보고하지 않았다: {err}");

    // 한 조의 항 1 인 쌍 대 조 1000 + 조 1 인 쌍 (구조 표지 없으면 같은 수열)
    let c = law("000001", "갑법", "법률", false, r#"{"code":1000,"deleted":false,"paras":[{"no":1,"deleted":false,"items":[]}]}"#);
    let d = law(
        "000001",
        "갑법",
        "법률",
        false,
        r#"{"code":1000,"deleted":false,"paras":[]},{"code":1001,"deleted":false,"paras":[]}"#,
    );
    let tmp = TmpDir::new("fp-struct");
    let out = run_emit(tmp.path(), &format!("{c}\n{d}\n"), "", "");
    let err = stderr(&out);
    assert_eq!(out.status.code(), Some(0), "stderr={err}");
    assert!(err.contains("경고") && err.contains("000001"), "구조 이동 중복을 보고하지 않았다: {err}");
}

/// 결함 `grade` 표기 변형은 조용히 생성에서 빠지지 않고 오류다. A·B·C·M 만 허용한다.
#[test]
fn fault_grade_spelling_variants_are_rejected() {
    for g in [r#""a""#, r#""A ""#, r#""""#, "1", "null", "true"] {
        let f = format!(
            r#"{{"grade":{g},"kind":"danglingArticle","law":"000001","art":1000,"dst":"000001","dst_art":9999,"msg":"없는 조","quote":"제1조"}}"#
        );
        let tmp = TmpDir::new("grade-variant");
        let out = run_emit(tmp.path(), &format!("{}\n", good_law()), "", &format!("{f}\n"));
        assert_eq!(out.status.code(), Some(1), "grade {g} 를 받아들였다: {}", stderr(&out));
    }
    for g in ["A", "B", "C", "M"] {
        let f = format!(
            r#"{{"grade":"{g}","kind":"danglingArticle","law":"000001","art":1000,"dst":"000001","dst_art":9999,"msg":"없는 조","quote":"제1조"}}"#
        );
        let tmp = TmpDir::new("grade-ok");
        let out = run_emit(tmp.path(), &format!("{}\n", good_law()), "", &format!("{f}\n"));
        assert_eq!(out.status.code(), Some(0), "grade {g} 를 거부했다: {}", stderr(&out));
    }
}

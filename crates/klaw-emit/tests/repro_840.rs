//! klaw-verify#20 (#840) 재현: `klaw-emit` 구조 산출물의 `live` 가 시행 전(`future`)
//! 조까지 살아 있는 조로 내보내, 인용 정리의 "시행 중인 조문" 주장과 어긋났다.
//! `live` 는 시행 중(!deleted && !future)이어야 하고, 시행 전 조를 가리키는
//! 인용·결함 정리는 거짓 명제를 만들지 않게 경고와 함께 증명 범위에서 빠져야 한다.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TmpDir(PathBuf);

impl TmpDir {
    fn new(tag: &str) -> Self {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let p = std::env::temp_dir().join(format!(
            "klaw_emit_840_{}_{}_{}",
            tag,
            std::process::id(),
            n
        ));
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

fn law_with(id: &str, name: &str, context: &str, articles: &str) -> String {
    format!(
        r#"{{"id":"{id}","name":"{name}","kind":"법률","sha256":"1111222233334444","effective":"20260101","context":{context},"articles":[{articles}],"annexes":[]}}"#
    )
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

fn read_tree(dir: &Path, sub: &str) -> String {
    let mut out = String::new();
    let root = dir.join("out/lean/KLawC").join(sub);
    if let Ok(rd) = fs::read_dir(&root) {
        let mut paths: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        paths.sort();
        for p in paths {
            out.push_str(&fs::read_to_string(&p).unwrap());
        }
    }
    out
}

const CUR: &str = r#"{"code":1000,"deleted":false,"paras":[{"no":1,"deleted":false,"items":[]}]}"#;
const FUT: &str =
    r#"{"code":2000,"deleted":false,"future":true,"paras":[{"no":1,"deleted":false,"items":[]}]}"#;
const DEL: &str = r#"{"code":3000,"deleted":true,"paras":[]}"#;

#[test]
fn future_article_is_not_live_but_current_is() {
    let tmp = TmpDir::new("live");
    let laws = format!(
        "{}\n",
        law_with("000001", "시험법", "false", &format!("{CUR},{FUT},{DEL}"))
    );
    let o = run_emit(tmp.path(), &laws, "", "");
    assert!(o.status.success(), "{}", stderr(&o));
    let laws_out = read_tree(tmp.path(), "Laws");
    assert!(
        laws_out.contains("(Art.mk (nat_lit 1000) true"),
        "현행 조는 live=true 여야 한다: {laws_out}"
    );
    assert!(
        laws_out.contains("(Art.mk (nat_lit 2000) false"),
        "시행 전 조는 live=false 여야 한다: {laws_out}"
    );
    assert!(
        laws_out.contains("(Art.mk (nat_lit 3000) false"),
        "삭제 조는 live=false 여야 한다: {laws_out}"
    );
}

#[test]
fn future_false_and_absent_stay_live_and_string_future_is_rejected() {
    // 양성 대조: future:false·누락은 현행이다.
    let tmp = TmpDir::new("future-false");
    let art = r#"{"code":1000,"deleted":false,"future":false,"paras":[]}"#;
    let laws = format!("{}\n", law_with("000001", "시험법", "false", art));
    let o = run_emit(tmp.path(), &laws, "", "");
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(read_tree(tmp.path(), "Laws").contains("(Art.mk (nat_lit 1000) true"));

    // 음성 대조: 문자열 "true" 를 참으로 접지 않는다 (생성 법령·문맥 법령 모두).
    for (tag, ctx) in [("future-str", "false"), ("future-str-ctx", "true")] {
        let tmp = TmpDir::new(tag);
        let art = r#"{"code":1000,"deleted":false,"future":"true","paras":[]}"#;
        let cur = law_with("000001", "시험법", "false", CUR);
        let bad = law_with("000002", "문맥법", ctx, art);
        let laws = format!("{cur}\n{bad}\n");
        let o = run_emit(tmp.path(), &laws, "", "");
        assert!(
            !o.status.success(),
            "future 문자열은 오류여야 한다 (context={ctx})"
        );
        assert!(stderr(&o).contains("future"), "{}", stderr(&o));
    }
}

#[test]
fn current_copy_wins_primary_over_future_copy() {
    // 같은 번호 사본: 현행(항 1개)과 시행 전(항 2개)이면 대표(트리)는 현행이어야 한다.
    let tmp = TmpDir::new("primary");
    let fut2 = r#"{"code":1000,"deleted":false,"future":true,"paras":[{"no":1,"deleted":false,"items":[]},{"no":2,"deleted":false,"items":[]}]}"#;
    let laws = format!(
        "{}\n",
        law_with("000001", "시험법", "false", &format!("{fut2},{CUR}"))
    );
    let o = run_emit(tmp.path(), &laws, "", "");
    assert!(o.status.success(), "{}", stderr(&o));
    let out = read_tree(tmp.path(), "Laws");
    let live_pos = out.find("(Art.mk (nat_lit 1000) true").expect(&out);
    let fut_pos = out.find("(Art.mk (nat_lit 1000) false").expect(&out);
    assert!(
        live_pos < fut_pos,
        "대표 사본이 먼저(트리) 와야 한다: {out}"
    );
}

#[test]
fn ok_ref_to_future_article_is_excluded_from_proof_with_warning() {
    let tmp = TmpDir::new("ref-future");
    let src = law_with("000001", "원본법", "false", CUR);
    let dst = law_with("000002", "대상법", "false", &format!("{CUR},{FUT}"));
    let laws = format!("{src}\n{dst}\n");
    // 현행 대상 인용 1건(양성) + 시행 전 대상 인용 1건(증명 범위 제외).
    let refs = concat!(
        r#"{"status":"ok","src":"000001","src_art":1000,"dst":"000002","dst_name":"대상법","dst_art":1000,"dst_para":1,"dst_item":0}"#,
        "\n",
        r#"{"status":"ok","src":"000001","src_art":1000,"dst":"000002","dst_name":"대상법","dst_art":2000,"dst_para":1,"dst_item":0}"#,
        "\n"
    );
    let o = run_emit(tmp.path(), &laws, refs, "");
    assert!(o.status.success(), "{}", stderr(&o));
    let refs_out = read_tree(tmp.path(), "Refs");
    assert!(
        refs_out.contains("인용 1개"),
        "현행 인용만 증명 그룹에 남아야 한다: {refs_out}"
    );
    assert!(
        stderr(&o).contains("시행 전"),
        "제외는 경고로 드러나야 한다: {}",
        stderr(&o)
    );
}

#[test]
fn fault_theorem_to_future_article_is_not_emitted_as_false_proposition() {
    // 시행 전 조의 삭제 항을 가리키는 deletedPara: live=false 인 조에서는
    // hasPara=true 명제가 거짓이므로 정리로 내지 않고 경고와 함께 주석으로 남긴다.
    let tmp = TmpDir::new("fault-future");
    let fut_del_para = r#"{"code":2000,"deleted":false,"future":true,"paras":[{"no":1,"deleted":true,"items":[]}]}"#;
    let cur_del_para =
        r#"{"code":1000,"deleted":false,"paras":[{"no":1,"deleted":true,"items":[]}]}"#;
    let law = law_with(
        "000001",
        "시험법",
        "false",
        &format!("{cur_del_para},{fut_del_para}"),
    );
    let laws = format!("{law}\n");
    let faults = concat!(
        r#"{"grade":"A","kind":"deletedPara","law":"000001","law_name":"시험법","art":1000,"para":0,"item":0,"dst":"000001","dst_name":"시험법","dst_art":1000,"dst_para":1,"dst_item":0,"quote":"제1조제1항","msg":"삭제되었다"}"#,
        "\n",
        r#"{"grade":"A","kind":"deletedPara","law":"000001","law_name":"시험법","art":1000,"para":0,"item":0,"dst":"000001","dst_name":"시험법","dst_art":2000,"dst_para":1,"dst_item":0,"quote":"제2조제1항","msg":"삭제되었다"}"#,
        "\n"
    );
    let o = run_emit(tmp.path(), &laws, "", faults);
    assert!(o.status.success(), "{}", stderr(&o));
    let refs_out = read_tree(tmp.path(), "Refs");
    assert_eq!(
        refs_out.matches("_fault_").count(),
        1,
        "현행 대상 결함 정리만 남아야 한다: {refs_out}"
    );
    assert!(
        stderr(&o).contains("시행 전"),
        "제외는 경고로 드러나야 한다: {}",
        stderr(&o)
    );
}

#[test]
fn conflicting_duplicate_structure_in_future_article_is_still_rejected() {
    // 시행 전 조라도 같은 번호 항의 호 구조 충돌은 구조 오류로 거부한다 (침묵 통과 금지).
    let tmp = TmpDir::new("future-dup-conflict");
    let art = r#"{"code":2000,"deleted":false,"future":true,"paras":[{"no":1,"deleted":false,"items":[{"no":1,"subs":[]}]},{"no":1,"deleted":false,"items":[{"no":2,"subs":[]}]}]}"#;
    let laws = format!(
        "{}\n",
        law_with("000001", "시험법", "false", &format!("{CUR},{art}"))
    );
    let o = run_emit(tmp.path(), &laws, "", "");
    assert!(!o.status.success(), "구조 충돌은 오류여야 한다");
}

#[test]
fn ok_ref_from_future_article_is_excluded_from_proof_with_warning() {
    let tmp = TmpDir::new("ref-src-future");
    let src = law_with("000001", "원본법", "false", &format!("{CUR},{FUT}"));
    let dst = law_with("000002", "대상법", "false", CUR);
    let laws = format!("{src}\n{dst}\n");
    let refs = concat!(
        r#"{"status":"ok","src":"000001","src_art":2000,"dst":"000002","dst_name":"대상법","dst_art":1000,"dst_para":1,"dst_item":0}"#,
        "\n"
    );
    let o = run_emit(tmp.path(), &laws, refs, "");
    assert!(o.status.success(), "{}", stderr(&o));
    let refs_out = read_tree(tmp.path(), "Refs");
    assert!(
        !refs_out.contains("checkRefChunk_sound"),
        "시행 전 원본 인용은 증명 그룹에 없어야 한다: {refs_out}"
    );
    assert!(stderr(&o).contains("시행 전"), "{}", stderr(&o));
}

#[test]
fn records_differing_only_by_future_are_not_silently_deduped() {
    // future 만 다른 중복 레코드는 지문이 갈려 경고가 나야 한다.
    let tmp = TmpDir::new("fp-future");
    let a = law_with("000001", "시험법", "false", CUR);
    let b = law_with(
        "000001",
        "시험법",
        "false",
        r#"{"code":1000,"deleted":false,"future":true,"paras":[{"no":1,"deleted":false,"items":[]}]}"#,
    );
    let laws = format!("{a}\n{b}\n");
    let o = run_emit(tmp.path(), &laws, "", "");
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stderr(&o).contains("내용이 다르다"), "{}", stderr(&o));
    // 양성 대조: 완전히 같은 레코드는 경고가 없다.
    let tmp = TmpDir::new("fp-same");
    let laws = format!("{a}\n{a}\n");
    let o = run_emit(tmp.path(), &laws, "", "");
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(!stderr(&o).contains("내용이 다르다"), "{}", stderr(&o));
}

// 같은 코드에 현행 사본과 시행 전 사본이 함께 있는 혼합 사본(#840 nb-1).
const MIX_LIVE: &str = r#"{"code":1000,"deleted":false,"paras":[{"no":1,"deleted":false,"items":[]}]}"#;
const MIX_FUT: &str = r#"{"code":1000,"deleted":false,"future":true,"paras":[{"no":1,"deleted":false,"items":[]},{"no":2,"deleted":false,"items":[]}]}"#;

#[test]
fn mixed_copies_live_satisfied_ref_is_kept_and_future_only_para_ref_is_excluded() {
    // 양성 대조: 혼합 사본이라도 현행 사본이 만족하는 인용은 그대로 증명한다.
    // 음성 대조: 현행 사본은 못 만족하고 시행 전 사본에만 있는 제2항을 가리키는 인용은 뺀다.
    let tmp = TmpDir::new("mixed-ref");
    let src = law_with("000001", "원본법", "false", CUR);
    let dst = law_with("000002", "대상법", "false", &format!("{MIX_LIVE},{MIX_FUT}"));
    let laws = format!("{src}\n{dst}\n");
    let refs = concat!(
        r#"{"status":"ok","src":"000001","src_art":1000,"dst":"000002","dst_name":"대상법","dst_art":1000,"dst_para":1,"dst_item":0}"#,
        "\n",
        r#"{"status":"ok","src":"000001","src_art":1000,"dst":"000002","dst_name":"대상법","dst_art":1000,"dst_para":2,"dst_item":0}"#,
        "\n"
    );
    let o = run_emit(tmp.path(), &laws, refs, "");
    assert!(o.status.success(), "{}", stderr(&o));
    let refs_out = read_tree(tmp.path(), "Refs");
    assert!(
        refs_out.contains("인용 1개"),
        "현행 사본이 만족하는 제1항 인용만 남아야 한다: {refs_out}"
    );
    assert!(
        refs_out.contains("(cR5 (nat_lit 1000) (nat_lit 1000) (nat_lit 1) (nat_lit 0) (nat_lit 0) nilR5)"),
        "제1항 인용이 증명 그룹에 있어야 한다: {refs_out}"
    );
    assert!(
        !refs_out.contains("(nat_lit 2) (nat_lit 0) (nat_lit 0) nilR5"),
        "시행 전 사본에만 있는 제2항 인용은 빠져야 한다: {refs_out}"
    );
    assert!(
        stderr(&o).contains("인용 1건"),
        "제외는 경고로 드러나야 한다: {}",
        stderr(&o)
    );
}

#[test]
fn mixed_copies_future_only_para_fault_is_excluded_and_live_deleted_para_fault_is_kept() {
    // 혼합 사본에서 시행 전 사본에만 있는 제2항을 가리키는 deletedPara 는 제외(음성),
    // 현행 사본에 삭제로 있는 제1항을 가리키는 deletedPara 는 참 명제라 그대로 낸다(양성).
    let tmp = TmpDir::new("mixed-fault");
    let live = r#"{"code":1000,"deleted":false,"paras":[{"no":1,"deleted":true,"items":[]}]}"#;
    let fut = r#"{"code":1000,"deleted":false,"future":true,"paras":[{"no":1,"deleted":false,"items":[]},{"no":2,"deleted":false,"items":[]}]}"#;
    let law = law_with("000002", "대상법", "false", &format!("{live},{fut}"));
    let laws = format!("{law}\n");
    let fault = |p: u32| {
        format!(
            r#"{{"grade":"A","kind":"deletedPara","law":"000002","law_name":"대상법","art":1000,"para":0,"item":0,"dst":"000002","dst_name":"대상법","dst_art":1000,"dst_para":{p},"dst_item":0,"quote":"제1조제{p}항","msg":"삭제되었다"}}"#
        )
    };
    let faults = format!("{}\n{}\n", fault(1), fault(2));
    let o = run_emit(tmp.path(), &laws, "", &faults);
    assert!(o.status.success(), "{}", stderr(&o));
    let refs_out = read_tree(tmp.path(), "Refs");
    assert_eq!(
        refs_out.matches("_fault_").count(),
        1,
        "현행 사본 제1항 결함 정리만 남아야 한다: {refs_out}"
    );
    assert!(
        refs_out.contains("hasPara 1000 1 = true"),
        "남은 정리는 현행 제1항 결함이어야 한다: {refs_out}"
    );
    assert!(
        stderr(&o).contains("결함 정리 1건"),
        "제외는 경고로 드러나야 한다: {}",
        stderr(&o)
    );
}

#[test]
fn mixed_copies_dangling_and_item_faults_to_future_only_units_are_excluded() {
    // 현행 사본(항1·호1)과 시행 전 사본(항1·호1·호2)이 섞인 코드에서
    // 시행 전 사본에만 있는 제2호를 가리키는 항·호 결함을 제외하고,
    // 현행 사본이 만족하는 인용과 시행 전 사본의 호를 가리키는 인용을 가른다.
    let tmp = TmpDir::new("mixed-item");
    let live = r#"{"code":1000,"deleted":false,"paras":[{"no":1,"deleted":false,"items":[{"no":1,"subs":[{"no":1}]}]}]}"#;
    let fut = r#"{"code":1000,"deleted":false,"future":true,"paras":[{"no":1,"deleted":false,"items":[{"no":1,"subs":[{"no":1,"deleted":true},{"no":2}]},{"no":2,"subs":[{"no":1}]}]}]}"#;
    let dst = law_with("000002", "대상법", "false", &format!("{live},{fut}"));
    let src = law_with("000001", "원본법", "false", CUR);
    let laws = format!("{src}\n{dst}\n");
    let faults = concat!(
        r#"{"grade":"A","kind":"danglingItem","law":"000002","law_name":"대상법","art":1000,"para":0,"item":0,"dst":"000002","dst_name":"대상법","dst_art":1000,"dst_para":1,"dst_item":2,"quote":"제1조제1항제2호","msg":"없다"}"#,
        "\n",
        r#"{"grade":"A","kind":"deletedMok","law":"000002","law_name":"대상법","art":1000,"para":0,"item":0,"dst":"000002","dst_name":"대상법","dst_art":1000,"dst_para":1,"dst_item":1,"dst_mok":2,"quote":"제1조제1항제1호나목","msg":"삭제되었다"}"#,
        "\n",
        r#"{"grade":"A","kind":"deletedMok","law":"000002","law_name":"대상법","art":1000,"para":0,"item":0,"dst":"000002","dst_name":"대상법","dst_art":1000,"dst_para":1,"dst_item":1,"dst_mok":1,"quote":"제1조제1항제1호가목","msg":"삭제되었다"}"#,
        "\n"
    );
    let refs = concat!(
        r#"{"status":"ok","src":"000001","src_art":1000,"dst":"000002","dst_name":"대상법","dst_art":1000,"dst_para":1,"dst_item":1,"dst_mok":1}"#,
        "\n",
        r#"{"status":"ok","src":"000001","src_art":1000,"dst":"000002","dst_name":"대상법","dst_art":1000,"dst_para":1,"dst_item":1,"dst_mok":2}"#,
        "\n",
        r#"{"status":"ok","src":"000001","src_art":1000,"dst":"000002","dst_name":"대상법","dst_art":1000,"dst_para":1,"dst_item":2}"#,
        "\n"
    );
    let o = run_emit(tmp.path(), &laws, refs, faults);
    assert!(o.status.success(), "{}", stderr(&o));
    let refs_out = read_tree(tmp.path(), "Refs");
    assert_eq!(
        refs_out.matches("_fault_").count(),
        0,
        "시행 전 사본에만 있는 호·목 결함과 현행 호가 가진 목을 가리키는 거짓 결함은 정리로 나오면 안 된다: {refs_out}"
    );
    assert!(
        refs_out.contains("인용 1개")
            && refs_out
                .contains("(cR5 (nat_lit 1000) (nat_lit 1000) (nat_lit 1) (nat_lit 1) (nat_lit 1) nilR5)"),
        "현행 사본이 만족하는 제1항 제1호 가목 인용만 남아야 한다: {refs_out}"
    );
    assert!(
        !refs_out.contains("(nat_lit 1) (nat_lit 1) (nat_lit 2) nilR5"),
        "시행 전 사본의 나목 인용은 빠져야 한다: {refs_out}"
    );
    assert!(
        !refs_out.contains("(nat_lit 1) (nat_lit 2) (nat_lit 0) nilR5"),
        "시행 전 사본의 제2호 인용은 빠져야 한다: {refs_out}"
    );
    // #840 nb-2: 제외 사유를 사유별로 가른다 — 이 결함 3건 중 2건(시행 전 사본에만 있는 호·목)은
    // 시행 전 사유, 1건(현행 사본에 살아 있는 가목을 삭제됐다고 하는 거짓 명제)은 거짓 명제 사유다.
    let err = stderr(&o);
    assert!(
        err.contains("시행 전 조를 대상으로 하는 결함 정리 2건") && err.contains("인용 2건"),
        "시행 전 사유 제외는 경고로 드러나야 한다: {err}"
    );
    assert!(
        err.contains("현행 사본에서 명제가 거짓이 되는 결함 정리 1건"),
        "거짓 명제 사유 제외는 시행 전과 다른 문구로 드러나야 한다: {err}"
    );
}

#[test]
fn live_only_dangling_para_fault_stays_in_proof_scope() {
    // 양성 대조: 시행 전 사본이 없는 보통 코드는 대상 항이 없어도 참 명제(가리키는 항이 없다)를 그대로 낸다.
    let tmp = TmpDir::new("live-dangling");
    let law = law_with("000001", "시험법", "false", CUR);
    let laws = format!("{law}\n");
    let faults = r#"{"grade":"A","kind":"danglingPara","law":"000001","law_name":"시험법","art":1000,"para":0,"item":0,"dst":"000001","dst_name":"시험법","dst_art":1000,"dst_para":2,"dst_item":0,"quote":"제1조제2항","msg":"없는 항"}"#;
    let o = run_emit(tmp.path(), &laws, "", &format!("{faults}\n"));
    assert!(o.status.success(), "{}", stderr(&o));
    let refs_out = read_tree(tmp.path(), "Refs");
    assert_eq!(
        refs_out.matches("_fault_").count(),
        1,
        "보통 코드의 참 결함 정리는 남아야 한다: {refs_out}"
    );
    assert!(refs_out.contains("hasPara 1000 2 = false"), "{refs_out}");
    assert!(!stderr(&o).contains("제외했다"), "{}", stderr(&o));
}

#[test]
fn mixed_copies_live_deleted_para_ref_is_excluded() {
    // 혼합 사본의 현행 사본이 제1항을 삭제한 상태면 현행 사본은 그 항을 만족하지 못한다:
    // 시행 전 사본이 제1·2항을 살려 가지고 있어 인용은 증명 범위에서 빠져야 한다.
    let tmp = TmpDir::new("mixed-delpara-ref");
    let live = r#"{"code":1000,"deleted":false,"paras":[{"no":1,"deleted":true,"items":[]}]}"#;
    let fut = r#"{"code":1000,"deleted":false,"future":true,"paras":[{"no":1,"deleted":false,"items":[]},{"no":2,"deleted":false,"items":[]}]}"#;
    let src = law_with("000001", "원본법", "false", CUR);
    let dst = law_with("000002", "대상법", "false", &format!("{live},{fut}"));
    let laws = format!("{src}\n{dst}\n");
    let refs = concat!(
        r#"{"status":"ok","src":"000001","src_art":1000,"dst":"000002","dst_name":"대상법","dst_art":1000,"dst_para":1,"dst_item":0}"#,
        "\n",
        r#"{"status":"ok","src":"000001","src_art":1000,"dst":"000002","dst_name":"대상법","dst_art":1000,"dst_para":0,"dst_item":0}"#,
        "\n"
    );
    let o = run_emit(tmp.path(), &laws, refs, "");
    assert!(o.status.success(), "{}", stderr(&o));
    let refs_out = read_tree(tmp.path(), "Refs");
    assert!(
        refs_out.contains("인용 1개"),
        "현행 사본이 만족하는 조 단위(항 0) 인용만 남아야 한다: {refs_out}"
    );
    assert!(
        !refs_out.contains("(nat_lit 1) (nat_lit 0) (nat_lit 0) nilR5"),
        "현행 사본이 삭제한 제1항 인용은 빠져야 한다: {refs_out}"
    );
    assert!(refs_out.contains("인용 1건") || stderr(&o).contains("인용 1건"), "{}", stderr(&o));
}

#[test]
fn dedup_warning_summary_shows_future_difference() {
    // nb-2: future 만 다른 중복 레코드 경고에서 양쪽 요약이 시행 전 조 수·코드로 갈려야 한다.
    let tmp = TmpDir::new("sig-future");
    let a = law_with("000001", "시험법", "false", CUR);
    let b = law_with(
        "000001",
        "시험법",
        "false",
        r#"{"code":1000,"deleted":false,"future":true,"paras":[{"no":1,"deleted":false,"items":[]}]}"#,
    );
    let laws = format!("{a}\n{b}\n");
    let o = run_emit(tmp.path(), &laws, "", "");
    assert!(o.status.success(), "{}", stderr(&o));
    let err = stderr(&o);
    assert!(err.contains("내용이 다르다"), "{err}");
    assert!(
        err.contains("시행전=1(1000)") && err.contains("시행전=0"),
        "요약이 시행 전 조 차이를 드러내야 한다: {err}"
    );
    // 시행 전 조가 8개를 넘으면 앞 8개만 적고 말줄임을 붙인다.
    let tmp = TmpDir::new("sig-many");
    let futs: Vec<String> = (0..10)
        .map(|i| {
            format!(
                r#"{{"code":{},"deleted":false,"future":true,"paras":[]}}"#,
                2000 + i
            )
        })
        .collect();
    let many = law_with("000001", "시험법", "false", &futs.join(","));
    let laws = format!("{a}\n{many}\n");
    let o = run_emit(tmp.path(), &laws, "", "");
    assert!(o.status.success(), "{}", stderr(&o));
    let err = stderr(&o);
    assert!(
        err.contains("시행전=10(2000,2001,2002,2003,2004,2005,2006,2007…)"),
        "시행 전 조 목록은 앞 8개만 적는다: {err}"
    );
}

// #840 nb-1 후속: 삭제된 사본(deleted:true)은 future 여부와 무관하게 시행 전 사본이 아니다.
// 삭제 사본만 있는 조를 가리키는 ok 인용은 시행 전 타이밍 제외 대상이 아니라 실제로 어긋난
// 인용이므로 경고 없이 증명 그룹에 남아 커널에서 크게 실패한다(침묵 통과 아님).
#[test]
fn deleted_only_and_deleted_future_refs_stay_in_proof_scope_without_future_warning() {
    let tmp = TmpDir::new("del-ref");
    let del_fut = r#"{"code":4000,"deleted":true,"future":true,"paras":[]}"#;
    let src = law_with("000001", "원본법", "false", CUR);
    let dst = law_with("000002", "대상법", "false", &format!("{DEL},{del_fut}"));
    let laws = format!("{src}\n{dst}\n");
    let refs = concat!(
        r#"{"status":"ok","src":"000001","src_art":1000,"dst":"000002","dst_name":"대상법","dst_art":3000,"dst_para":1,"dst_item":0}"#,
        "\n",
        r#"{"status":"ok","src":"000001","src_art":1000,"dst":"000002","dst_name":"대상법","dst_art":4000,"dst_para":1,"dst_item":0}"#,
        "\n"
    );
    let o = run_emit(tmp.path(), &laws, refs, "");
    assert!(o.status.success(), "{}", stderr(&o));
    let refs_out = read_tree(tmp.path(), "Refs");
    assert!(
        refs_out.contains("(cR5 (nat_lit 1000) (nat_lit 3000) (nat_lit 1) (nat_lit 0) (nat_lit 0)"),
        "삭제 전용 조를 가리키는 ok 인용은 제외되지 않고 증명 그룹에 남아야 한다: {refs_out}"
    );
    assert!(
        refs_out.contains("(cR5 (nat_lit 1000) (nat_lit 4000) (nat_lit 1) (nat_lit 0) (nat_lit 0)"),
        "삭제+시행 전 조를 가리키는 ok 인용도 시행 전 제외 대상이 아니다: {refs_out}"
    );
    assert!(
        refs_out.contains("인용 2개"),
        "두 인용이 모두 증명 그룹에 있어야 한다: {refs_out}"
    );
    assert!(
        !stderr(&o).contains("시행 전"),
        "삭제 사본을 시행 전 조로 경고하면 안 된다: {}",
        stderr(&o)
    );
}

#[test]
fn deleted_future_copy_with_live_copy_keeps_ref_and_future_only_undeleted_excludes_it() {
    // INV-10 대조 쌍(#840 nb-1): 같은 코드의 현행 사본 + 삭제+시행 전 사본이면 인용은 유지(양성),
    // 현행 삭제 사본 + 삭제되지 않은 시행 전 사본뿐이면 시행 전 제외(음성).
    let tmp = TmpDir::new("del-fut-pair");
    let del_fut_same = r#"{"code":1000,"deleted":true,"future":true,"paras":[]}"#;
    let src = law_with("000001", "원본법", "false", CUR);
    let dst = law_with("000002", "대상법", "false", &format!("{CUR},{del_fut_same}"));
    let laws = format!("{src}\n{dst}\n");
    let refs = r#"{"status":"ok","src":"000001","src_art":1000,"dst":"000002","dst_name":"대상법","dst_art":1000,"dst_para":1,"dst_item":0}"#;
    let o = run_emit(tmp.path(), &laws, &format!("{refs}\n"), "");
    assert!(o.status.success(), "{}", stderr(&o));
    let refs_out = read_tree(tmp.path(), "Refs");
    assert!(
        refs_out.contains("인용 1개")
            && refs_out
                .contains("(cR5 (nat_lit 1000) (nat_lit 1000) (nat_lit 1) (nat_lit 0) (nat_lit 0) nilR5)"),
        "현행 사본이 만족하는 인용은 삭제+시행 전 사본이 섞여도 유지돼야 한다: {refs_out}"
    );
    assert!(!stderr(&o).contains("시행 전"), "{}", stderr(&o));

    // 음성 대조: 현행 삭제 사본 + 시행 전(삭제 아님) 사본뿐이면 시행 전 조로 제외한다.
    let tmp = TmpDir::new("del-fut-only");
    let del_cur = r#"{"code":3000,"deleted":true,"paras":[]}"#;
    let dst = law_with("000002", "대상법", "false", &format!("{del_cur},{FUT}"));
    let laws = format!("{src}\n{dst}\n");
    let refs = r#"{"status":"ok","src":"000001","src_art":1000,"dst":"000002","dst_name":"대상법","dst_art":2000,"dst_para":1,"dst_item":0}"#;
    let o = run_emit(tmp.path(), &laws, &format!("{refs}\n"), "");
    assert!(o.status.success(), "{}", stderr(&o));
    let refs_out = read_tree(tmp.path(), "Refs");
    assert!(
        !refs_out.contains("(nat_lit 2000) (nat_lit 1) (nat_lit 0) (nat_lit 0) nilR5"),
        "시행 전 조만 있는 코드를 가리키는 인용은 빠져야 한다: {refs_out}"
    );
    assert!(stderr(&o).contains("시행 전"), "{}", stderr(&o));
}

#[test]
fn deleted_future_source_ref_stays_in_proof_scope_without_future_warning() {
    // 원본 쪽도 같다: 삭제+시행 전 사본만 있는 조를 원본으로 하는 ok 인용은 시행 전 제외 대상이 아니다.
    let tmp = TmpDir::new("del-src-ref");
    let del_fut = r#"{"code":4000,"deleted":true,"future":true,"paras":[]}"#;
    let src = law_with("000001", "원본법", "false", &format!("{CUR},{del_fut}"));
    let dst = law_with("000002", "대상법", "false", CUR);
    let laws = format!("{src}\n{dst}\n");
    let refs = r#"{"status":"ok","src":"000001","src_art":4000,"dst":"000002","dst_name":"대상법","dst_art":1000,"dst_para":1,"dst_item":0}"#;
    let o = run_emit(tmp.path(), &laws, &format!("{refs}\n"), "");
    assert!(o.status.success(), "{}", stderr(&o));
    let refs_out = read_tree(tmp.path(), "Refs");
    assert!(
        refs_out.contains("(cR5 (nat_lit 4000) (nat_lit 1000) (nat_lit 1) (nat_lit 0) (nat_lit 0) nilR5)"),
        "삭제+시행 전 원본 조의 ok 인용은 시행 전 제외 대상이 아니다: {refs_out}"
    );
    assert!(!stderr(&o).contains("시행 전"), "{}", stderr(&o));
}

#[test]
fn dedup_warning_summary_counts_deleted_future_as_scheduled_deletion_not_future() {
    // #840 nb-1: law_sig 는 art_temporal 과 같은 시간 판정을 쓴다. 삭제+시행 전 사본은 시행 전 조가
    // 아니라 삭제예정 조로 세고, future 여부만 다른 중복 레코드의 요약은 여전히 갈린다(#840 nb-2).
    let tmp = TmpDir::new("sig-del-future");
    let a = law_with("000001", "시험법", "false", DEL);
    let b = law_with(
        "000001",
        "시험법",
        "false",
        r#"{"code":4000,"deleted":true,"future":true,"paras":[]}"#,
    );
    let laws = format!("{a}\n{b}\n");
    let o = run_emit(tmp.path(), &laws, "", "");
    assert!(o.status.success(), "{}", stderr(&o));
    let err = stderr(&o);
    assert!(err.contains("내용이 다르다"), "{err}");
    assert!(
        !err.contains("시행전=1"),
        "삭제+시행 전 사본을 시행 전 조로 세면 안 된다: {err}"
    );
    assert!(
        err.contains("시행전=0 삭제예정=1(4000) / 버린 레코드"),
        "삭제예정 조 차이가 요약에 드러나야 한다: {err}"
    );
    assert!(
        err.contains("버린 레코드: name=\"시험법\" sha256=1111222233334444 effective=20260101 조문=1 시행전=0"),
        "버린 레코드 요약에는 삭제예정 칸이 없다: {err}"
    );
    // 삭제예정 조가 8개를 넘으면 앞 8개만 적고 말줄임을 붙인다.
    let tmp = TmpDir::new("sig-del-future-many");
    let dels: Vec<String> = (0..10)
        .map(|i| {
            format!(
                r#"{{"code":{},"deleted":true,"future":true,"paras":[]}}"#,
                2000 + i
            )
        })
        .collect();
    let many = law_with("000001", "시험법", "false", &dels.join(","));
    let laws = format!("{a}\n{many}\n");
    let o = run_emit(tmp.path(), &laws, "", "");
    assert!(o.status.success(), "{}", stderr(&o));
    let err = stderr(&o);
    assert!(
        err.contains("시행전=0 삭제예정=10(2000,2001,2002,2003,2004,2005,2006,2007…)"),
        "삭제예정 조 목록도 앞 8개만 적는다: {err}"
    );
}
#[test]
fn false_fault_theorems_without_future_are_emitted_loudly_not_excluded() {
    // #840 후속 BLK-1 (INV-03 공허 통과 금지): 시행 전 사본이 없는 순수 현행 법령의 거짓 A등급
    // 결함 정리는 제외하지 않고 그대로 theorem 으로 방출해 커널 검증에서 크게 실패하게 둔다.
    // 제외는 그 조 코드에 시행 전 사본이 있을 때만 한다.
    let tmp = TmpDir::new("false-fault-live");
    let art = r#"{"code":1000,"deleted":false,"paras":[{"no":1,"deleted":false,"items":[{"no":1,"subs":[{"no":1}]}]}]}"#;
    let law = law_with("000001", "시험법", "false", art);
    let laws = format!("{law}\n");
    let f = |kind: &str, extra: &str| {
        format!(
            r#"{{"grade":"A","kind":"{kind}","law":"000001","law_name":"시험법","art":1000,"para":0,"item":0,"dst":"000001","dst_name":"시험법","dst_art":1000{extra},"quote":"제1조","msg":"시험"}}"#
        )
    };
    let p1 = r#","dst_para":1,"dst_item":0"#;
    let i1 = r#","dst_para":1,"dst_item":1"#;
    let m1 = r#","dst_para":1,"dst_item":1,"dst_mok":1"#;
    let faults: Vec<String> = vec![
        f("danglingArticle", ""),
        f("addendumDangling", ""),
        f("deletedArticle", ""),
        f("danglingPara", p1),
        f("deletedPara", p1),
        f("danglingItem", i1),
        f("deletedItem", i1),
        f("danglingMok", m1),
        f("deletedMok", m1),
    ];
    let o = run_emit(tmp.path(), &laws, "", &format!("{}\n", faults.join("\n")));
    assert!(o.status.success(), "{}", stderr(&o));
    let refs_out = read_tree(tmp.path(), "Refs");
    assert_eq!(
        refs_out.matches("theorem L000001_fault_").count(),
        9,
        "순수 현행 법령의 거짓 A등급 결함 9종은 모두 정리로 방출돼야 한다: {refs_out}"
    );
    assert!(
        refs_out.contains("L000001.has 1000 = false"),
        "거짓 명제라도 그대로 방출해야 한다: {refs_out}"
    );
    let err = stderr(&o);
    assert!(
        !err.contains("제외했다") && !err.contains("시행 전"),
        "시행 전 사본 없는 거짓 결함은 제외·경고 대상이 아니다: {err}"
    );

    // 삭제 사본뿐인 조(시행 전 사본 아님)를 대상으로 한 deletedPara 도 제외하지 않는다.
    let tmp = TmpDir::new("false-fault-del");
    let law = law_with("000001", "시험법", "false", DEL);
    let laws = format!("{law}\n");
    let faults = r#"{"grade":"A","kind":"deletedPara","law":"000001","law_name":"시험법","art":1000,"para":0,"item":0,"dst":"000001","dst_name":"시험법","dst_art":3000,"dst_para":1,"dst_item":0,"quote":"제3조제1항","msg":"삭제되었다"}"#;
    let o = run_emit(tmp.path(), &laws, "", &format!("{faults}\n"));
    assert!(o.status.success(), "{}", stderr(&o));
    let refs_out = read_tree(tmp.path(), "Refs");
    assert_eq!(
        refs_out.matches("theorem L000001_fault_").count(),
        1,
        "삭제 사본뿐인 조의 결함 정리는 시행 전 제외 대상이 아니다: {refs_out}"
    );
    let err = stderr(&o);
    assert!(!err.contains("제외했다") && !err.contains("시행 전"), "{err}");

    // 대조(INV-10): 시행 전 사본이 있는 코드에서만 제외하고 사유별 문구를 가른다.
    let tmp = TmpDir::new("false-fault-mixed");
    let livep1 = r#"{"code":1000,"deleted":false,"paras":[{"no":1,"deleted":false,"items":[{"no":1,"subs":[{"no":1}]}]}]}"#;
    let futp12 = r#"{"code":1000,"deleted":false,"future":true,"paras":[{"no":1,"deleted":false,"items":[{"no":1,"subs":[{"no":1,"deleted":true},{"no":2}]},{"no":2,"subs":[{"no":1}]}]}]}"#;
    let law = law_with("000001", "시험법", "false", &format!("{livep1},{futp12}"));
    let laws = format!("{law}\n");
    let faults = concat!(
        r#"{"grade":"A","kind":"deletedPara","law":"000001","law_name":"시험법","art":1000,"para":0,"item":0,"dst":"000001","dst_name":"시험법","dst_art":1000,"dst_para":2,"dst_item":0,"quote":"제1조제2항","msg":"삭제되었다"}"#,
        "\n",
        r#"{"grade":"A","kind":"deletedMok","law":"000001","law_name":"시험법","art":1000,"para":0,"item":0,"dst":"000001","dst_name":"시험법","dst_art":1000,"dst_para":1,"dst_item":1,"dst_mok":1,"quote":"제1조제1항제1호가목","msg":"삭제되었다"}"#,
        "\n"
    );
    let o = run_emit(tmp.path(), &laws, "", faults);
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(read_tree(tmp.path(), "Refs").matches("_fault_").count(), 0);
    let err = stderr(&o);
    assert!(
        err.contains("시행 전 조를 대상으로 하는 결함 정리 1건"),
        "대상이 현행 사본에 없고 시행 전 사본에만 있으면 시행 전 사유다: {err}"
    );
    assert!(
        err.contains("현행 사본에서 명제가 거짓이 되는 결함 정리 1건"),
        "시행 전 사본이 있는 코드의 거짓 명제는 거짓 명제 사유로 따로 센다: {err}"
    );
}


#[test]
fn deleted_future_copy_with_nonempty_residual_paras_never_enters_future_shapes() {
    // #840 후속 NB-2 (M6b 사살, INV-10): 삭제+시행 전 사본(deleted:true, future:true)에 잔여 항·호
    // 구조가 남아 있더라도 art_shapes 의 future 사본 목록에 들어가면 안 된다. 같은 코드의 현행 사본에
    // 없는 잔여 제9항을 가리키는 status:ok 인용은 시행 전 제외 대상이 아니라 어긋난 인용이므로 경고
    // 없이 증명 그룹에 남아 커널 검증에서 실패해야 한다.
    let tmp = TmpDir::new("del-fut-nonempty-shapes");
    let del_fut_p9 = r#"{"code":1000,"deleted":true,"future":true,"paras":[{"no":9,"deleted":false,"items":[{"no":1,"subs":[]}]}]}"#;
    let src = law_with("000001", "원본법", "false", CUR);
    let dst = law_with("000002", "대상법", "false", &format!("{CUR},{del_fut_p9}"));
    let laws = format!("{src}\n{dst}\n");
    let refs = concat!(
        r#"{"status":"ok","src":"000001","src_art":1000,"dst":"000002","dst_name":"대상법","dst_art":1000,"dst_para":1,"dst_item":0}"#,
        "\n",
        r#"{"status":"ok","src":"000001","src_art":1000,"dst":"000002","dst_name":"대상법","dst_art":1000,"dst_para":9,"dst_item":1}"#,
        "\n"
    );
    let o = run_emit(tmp.path(), &laws, refs, "");
    assert!(o.status.success(), "{}", stderr(&o));
    let refs_out = read_tree(tmp.path(), "Refs");
    assert!(
        refs_out.contains("인용 2개")
            && refs_out.contains("(cR5 (nat_lit 1000) (nat_lit 1000) (nat_lit 9) (nat_lit 1) (nat_lit 0)"),
        "삭제+시행 전 사본의 잔여 항을 가리키는 ok 인용이 future shape 로 빠져나가면 안 된다: {refs_out}"
    );
    assert!(
        !stderr(&o).contains("시행 전"),
        "삭제+시행 전 사본의 잔여 항 인용을 시행 전 제외로 경고하면 안 된다: {}",
        stderr(&o)
    );

    // 대조(INV-10): 같은 제9항 사본이 삭제되지 않은 시행 전 사본(deleted:false, future:true)이면 제외한다.
    let tmp = TmpDir::new("undel-fut-nonempty-shapes");
    let undel_fut_p9 = r#"{"code":1000,"deleted":false,"future":true,"paras":[{"no":9,"deleted":false,"items":[{"no":1,"subs":[]}]}]}"#;
    let dst = law_with("000002", "대상법", "false", &format!("{CUR},{undel_fut_p9}"));
    let laws = format!("{src}\n{dst}\n");
    let o = run_emit(tmp.path(), &laws, refs, "");
    assert!(o.status.success(), "{}", stderr(&o));
    let refs_out = read_tree(tmp.path(), "Refs");
    assert!(
        refs_out.contains("인용 1개")
            && !refs_out.contains("(nat_lit 9) (nat_lit 1) (nat_lit 0)"),
        "삭제되지 않은 시행 전 사본에만 있는 제9항 인용은 제외돼야 한다: {refs_out}"
    );
    assert!(stderr(&o).contains("인용 1건"), "{}", stderr(&o));
}

#[test]
fn mixed_copy_false_faults_unexplained_by_future_copies_are_emitted_loudly() {
    // #840 후속 NB-3 (INV-03·INV-10): 시행 전 사본이 함께 있는 혼합 조 코드라도, 현행 사본과 시행 전
    // 사본 어디에서도 성립하지 않는 거짓 A등급 결함 정리(양쪽 모두에 살아 있는 항·호·목을 없다거나
    // 삭제됐다고 하는 결함)는 제외하지 않고 그대로 theorem 으로 방출해 커널에서 크게 실패하게 둔다.
    // 반면 시행 전 사본을 현행으로 볼 때 성립하는 결함(현행엔 살아 있으나 시행 전 사본에서 삭제된 목을
    // 가리키는 deletedMok 등)만 거짓 명제 사유로 제외한다.
    let tmp = TmpDir::new("mixed-unexplained-false-faults");
    let live = r#"{"code":1000,"deleted":false,"paras":[{"no":1,"deleted":false,"items":[{"no":1,"subs":[{"no":1},{"no":2}]}]}]}"#;
    // 시행 전 사본: 제1항제1호 가목은 그대로 살아 있고, 나목만 삭제되며, 제2항이 신설된다.
    let fut = r#"{"code":1000,"deleted":false,"future":true,"paras":[{"no":1,"deleted":false,"items":[{"no":1,"subs":[{"no":1},{"no":2,"deleted":true}]}]},{"no":2,"deleted":false,"items":[]}]}"#;
    let law = law_with("000001", "시험법", "false", &format!("{live},{fut}"));
    let laws = format!("{law}\n");
    let faults = concat!(
        // 1) 음성(방출): 제1항은 현행·시행 전 모두 살아 있으므로 danglingPara(p=1)는 어디서도 성립 안 함 -> 방출
        r#"{"grade":"A","kind":"danglingPara","law":"000001","law_name":"시험법","art":1000,"para":0,"item":0,"dst":"000001","dst_name":"시험법","dst_art":1000,"dst_para":1,"dst_item":0,"quote":"제1조제1항","msg":"거짓"}"#,
        "\n",
        // 2) 음성(방출): 가목(m=1)은 현행·시행 전 모두 살아 있으므로 deletedMok(m=1)는 어디서도 성립 안 함 -> 방출
        r#"{"grade":"A","kind":"deletedMok","law":"000001","law_name":"시험법","art":1000,"para":0,"item":0,"dst":"000001","dst_name":"시험법","dst_art":1000,"dst_para":1,"dst_item":1,"dst_mok":1,"quote":"제1조제1항제1호가목","msg":"거짓"}"#,
        "\n",
        // 3) 양성 대조(거짓 명제 사유 제외): 나목(m=2)은 현행에선 살아 있으나 시행 전 사본에서 삭제됨 -> 제외(거짓 명제 1건)
        r#"{"grade":"A","kind":"deletedMok","law":"000001","law_name":"시험법","art":1000,"para":0,"item":0,"dst":"000001","dst_name":"시험법","dst_art":1000,"dst_para":1,"dst_item":1,"dst_mok":2,"quote":"제1조제1항제1호나목","msg":"시행전삭제"}"#,
        "\n",
        // 4) 양성 대조(시행 전 사유 제외): 제2항은 현행에 없고 시행 전 사본에만 있음 -> 제외(시행 전 1건)
        r#"{"grade":"A","kind":"deletedPara","law":"000001","law_name":"시험법","art":1000,"para":0,"item":0,"dst":"000001","dst_name":"시험법","dst_art":1000,"dst_para":2,"dst_item":0,"quote":"제1조제2항","msg":"시행전전용"}"#,
        "\n"
    );
    let o = run_emit(tmp.path(), &laws, "", faults);
    assert!(o.status.success(), "{}", stderr(&o));
    let refs_out = read_tree(tmp.path(), "Refs");
    assert_eq!(
        refs_out.matches("theorem L000001_fault_").count(),
        2,
        "시행 전 사본으로도 설명되지 않는 혼합 코드의 거짓 결함 2건은 theorem 으로 방출돼야 한다: {refs_out}"
    );
    assert!(
        refs_out.contains("L000001.hasPara 1000 1 = false")
            && refs_out.contains("L000001.hasMok 1000 1 1 1 = false"),
        "양쪽 사본 모두에 살아 있는 제1항·가목 거짓 결함만 방출돼야 한다: {refs_out}"
    );
    assert!(
        !refs_out.contains("L000001.hasMok 1000 1 1 2 = false"),
        "시행 전 사본에서 삭제되는 나목 결함은 제외돼야 한다: {refs_out}"
    );
    let err = stderr(&o);
    assert!(
        err.contains("시행 전 조를 대상으로 하는 결함 정리 1건")
            && err.contains("현행 사본에서 명제가 거짓이 되는 결함 정리 1건"),
        "시행 전 사본으로 설명되는 2건만 사유별로 제외 경고돼야 한다: {err}"
    );
}

#[test]
fn future_omitted_para_or_deleted_parent_is_not_explained_boundary_pinned() {
    // #1229 NB-1 (INV-03·INV-10): '시행 전 사본으로 설명됨'은 방출될 명제 전체(양성 전제 포함)가
    // 시행 전 사본을 현행으로 볼 때 참일 때만이다. 시행 전 사본이 대상 항을 목록에서 생략하거나
    // (P6: deletedPara 의 hasPara 전제가 거짓) 상위 호를 deleted:true 로 삭제하면(P12: deletedMok 의
    // hasItem 전제가 거짓) 시행 전 사본에서도 명제가 거짓이므로 제외하지 않고 그대로 방출해
    // 커널에서 크게 실패하게 둔다. 같은 자리의 '삭제 표시' 대조는 거짓 명제 사유로 제외한다.
    let deleted_para_fault = r#"{"grade":"A","kind":"deletedPara","law":"000001","law_name":"시험법","art":1000,"para":0,"item":0,"dst":"000001","dst_name":"시험법","dst_art":1000,"dst_para":1,"dst_item":0,"quote":"제1조제1항","msg":"삭제되었다"}"#;
    let deleted_mok_fault = r#"{"grade":"A","kind":"deletedMok","law":"000001","law_name":"시험법","art":1000,"para":0,"item":0,"dst":"000001","dst_name":"시험법","dst_art":1000,"dst_para":1,"dst_item":1,"dst_mok":1,"quote":"제1조제1항제1호가목","msg":"삭제되었다"}"#;

    // P6: 시행 전 사본이 제1항을 목록에서 생략 -> deletedPara 는 설명 불가로 방출.
    let tmp = TmpDir::new("nb1-future-omits-para");
    let live = r#"{"code":1000,"deleted":false,"paras":[{"no":1,"deleted":false,"items":[]}]}"#;
    let fut = r#"{"code":1000,"deleted":false,"future":true,"paras":[{"no":2,"deleted":false,"items":[]}]}"#;
    let law = law_with("000001", "시험법", "false", &format!("{live},{fut}"));
    let o = run_emit(tmp.path(), &format!("{law}\n"), "", &format!("{deleted_para_fault}\n"));
    assert!(o.status.success(), "{}", stderr(&o));
    let refs_out = read_tree(tmp.path(), "Refs");
    assert_eq!(
        refs_out.matches("theorem L000001_fault_").count(),
        1,
        "시행 전 사본이 제1항을 생략한 경우 deletedPara 는 제외되지 않고 방출돼야 한다: {refs_out}"
    );
    assert!(
        refs_out.contains("L000001.hasPara 1000 1 = true ∧ L000001.livePara 1000 1 = false"),
        "{refs_out}"
    );
    assert!(
        !stderr(&o).contains("제외했다"),
        "설명 불가 결함은 제외 경고 없이 방출한다: {}",
        stderr(&o)
    );

    // 대조(INV-10): 같은 자리를 시행 전 사본이 deleted:true 로 삭제하면 명제가 성립해 제외한다.
    let tmp = TmpDir::new("nb1-future-deletes-para");
    let fut = r#"{"code":1000,"deleted":false,"future":true,"paras":[{"no":1,"deleted":true,"items":[]}]}"#;
    let law = law_with("000001", "시험법", "false", &format!("{live},{fut}"));
    let o = run_emit(tmp.path(), &format!("{law}\n"), "", &format!("{deleted_para_fault}\n"));
    assert!(o.status.success(), "{}", stderr(&o));
    let refs_out = read_tree(tmp.path(), "Refs");
    assert_eq!(
        refs_out.matches("_fault_").count(),
        0,
        "시행 전 사본이 제1항을 deleted:true 로 삭제하면 제외돼야 한다: {refs_out}"
    );
    assert!(
        stderr(&o).contains("현행 사본에서 명제가 거짓이 되는 결함 정리 1건"),
        "{}",
        stderr(&o)
    );

    // P12: 시행 전 사본이 상위 호(제1호)를 deleted:true 로 삭제 -> deletedMok 은 설명 불가로 방출.
    let tmp = TmpDir::new("nb1-future-deletes-parent-item");
    let live = r#"{"code":1000,"deleted":false,"paras":[{"no":1,"deleted":false,"items":[{"no":1,"subs":[{"no":1}]}]}]}"#;
    let fut = r#"{"code":1000,"deleted":false,"future":true,"paras":[{"no":1,"deleted":false,"items":[{"no":1,"deleted":true,"subs":[{"no":1}]}]}]}"#;
    let law = law_with("000001", "시험법", "false", &format!("{live},{fut}"));
    let o = run_emit(tmp.path(), &format!("{law}\n"), "", &format!("{deleted_mok_fault}\n"));
    assert!(o.status.success(), "{}", stderr(&o));
    let refs_out = read_tree(tmp.path(), "Refs");
    assert_eq!(
        refs_out.matches("theorem L000001_fault_").count(),
        1,
        "시행 전 사본이 상위 호를 삭제한 경우 deletedMok 은 제외되지 않고 방출돼야 한다: {refs_out}"
    );
    assert!(
        refs_out.contains("L000001.hasItem 1000 1 1 = true ∧ L000001.hasMok 1000 1 1 1 = false"),
        "{refs_out}"
    );
    assert!(!stderr(&o).contains("제외했다"), "{}", stderr(&o));

    // 대조(INV-10): 호는 살리고 목만 시행 전 사본에서 deleted:true 로 삭제하면 제외한다.
    let tmp = TmpDir::new("nb1-future-deletes-mok");
    let fut = r#"{"code":1000,"deleted":false,"future":true,"paras":[{"no":1,"deleted":false,"items":[{"no":1,"subs":[{"no":1,"deleted":true}]}]}]}"#;
    let law = law_with("000001", "시험법", "false", &format!("{live},{fut}"));
    let o = run_emit(tmp.path(), &format!("{law}\n"), "", &format!("{deleted_mok_fault}\n"));
    assert!(o.status.success(), "{}", stderr(&o));
    let refs_out = read_tree(tmp.path(), "Refs");
    assert_eq!(
        refs_out.matches("_fault_").count(),
        0,
        "시행 전 사본이 목만 삭제하면 제외돼야 한다: {refs_out}"
    );
    assert!(
        stderr(&o).contains("현행 사본에서 명제가 거짓이 되는 결함 정리 1건"),
        "{}",
        stderr(&o)
    );

    // #1230 NB-2a: 중간 계층 deletedItem(p=1, i=1) 에서 시행 전 사본이 상위 제1항을 deleted:true 로 삭제하면
    // livePara 1 = true 양성 전제가 깨지므로 설명 불가로 방출하고, 제1항은 살리고 제1호만 삭제하면 제외한다.
    let deleted_item_fault = r#"{"grade":"A","kind":"deletedItem","law":"000001","law_name":"시험법","art":1000,"para":0,"item":0,"dst":"000001","dst_name":"시험법","dst_art":1000,"dst_para":1,"dst_item":1,"quote":"제1조제1항제1호","msg":"삭제되었다"}"#;
    let live_item = r#"{"code":1000,"deleted":false,"paras":[{"no":1,"deleted":false,"items":[{"no":1}]}]}"#;
    let fut_del_parent_para = r#"{"code":1000,"deleted":false,"future":true,"paras":[{"no":1,"deleted":true,"items":[{"no":1}]}]}"#;
    let tmp = TmpDir::new("nb2-future-deletes-parent-para");
    let law = law_with("000001", "시험법", "false", &format!("{live_item},{fut_del_parent_para}"));
    let o = run_emit(tmp.path(), &format!("{law}\n"), "", &format!("{deleted_item_fault}\n"));
    assert!(o.status.success(), "{}", stderr(&o));
    let refs_out = read_tree(tmp.path(), "Refs");
    assert_eq!(refs_out.matches("theorem L000001_fault_").count(), 1, "{refs_out}");
    assert!(refs_out.contains("L000001.livePara 1000 1 = true ∧ L000001.hasItem 1000 1 1 = false"), "{refs_out}");
    assert!(!stderr(&o).contains("제외했다"), "{}", stderr(&o));

    let fut_del_item_only = r#"{"code":1000,"deleted":false,"future":true,"paras":[{"no":1,"deleted":false,"items":[{"no":1,"deleted":true}]}]}"#;
    let tmp = TmpDir::new("nb2-future-deletes-item");
    let law = law_with("000001", "시험법", "false", &format!("{live_item},{fut_del_item_only}"));
    let o = run_emit(tmp.path(), &format!("{law}\n"), "", &format!("{deleted_item_fault}\n"));
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(read_tree(tmp.path(), "Refs").matches("_fault_").count(), 0);
    assert!(stderr(&o).contains("현행 사본에서 명제가 거짓이 되는 결함 정리 1건"), "{}", stderr(&o));

    // #1230 NB-2b: 무항(p=0) deletedMok(p=0, i=1, m=1) 에서 시행 전 사본이 상위 제1호를 deleted:true 로 삭제하면
    // hasItemAny 양성 전제가 깨지므로 설명 불가로 방출하고, 제1호는 살리고 가목만 삭제하면 제외한다.
    let deleted_mok_p0_fault = r#"{"grade":"A","kind":"deletedMok","law":"000001","law_name":"시험법","art":1000,"para":0,"item":0,"dst":"000001","dst_name":"시험법","dst_art":1000,"dst_para":0,"dst_item":1,"dst_mok":1,"quote":"제1조제1호가목","msg":"삭제되었다"}"#;
    let live_p0 = r#"{"code":1000,"deleted":false,"paras":[{"no":0,"deleted":false,"items":[{"no":1,"subs":[{"no":1}]}]}]}"#;
    let fut_p0_del_item = r#"{"code":1000,"deleted":false,"future":true,"paras":[{"no":0,"deleted":false,"items":[{"no":1,"deleted":true,"subs":[{"no":1}]}]}]}"#;
    let tmp = TmpDir::new("nb2-p0-future-deletes-parent-item");
    let law = law_with("000001", "시험법", "false", &format!("{live_p0},{fut_p0_del_item}"));
    let o = run_emit(tmp.path(), &format!("{law}\n"), "", &format!("{deleted_mok_p0_fault}\n"));
    assert!(o.status.success(), "{}", stderr(&o));
    let refs_out = read_tree(tmp.path(), "Refs");
    assert_eq!(refs_out.matches("theorem L000001_fault_").count(), 1, "{refs_out}");
    assert!(!stderr(&o).contains("제외했다"), "{}", stderr(&o));

    let fut_p0_del_mok = r#"{"code":1000,"deleted":false,"future":true,"paras":[{"no":0,"deleted":false,"items":[{"no":1,"subs":[{"no":1,"deleted":true}]}]}]}"#;
    let tmp = TmpDir::new("nb2-p0-future-deletes-mok");
    let law = law_with("000001", "시험법", "false", &format!("{live_p0},{fut_p0_del_mok}"));
    let o = run_emit(tmp.path(), &format!("{law}\n"), "", &format!("{deleted_mok_p0_fault}\n"));
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(read_tree(tmp.path(), "Refs").matches("_fault_").count(), 0);
    assert!(stderr(&o).contains("현행 사본에서 명제가 거짓이 되는 결함 정리 1건"), "{}", stderr(&o));
}

#[test]
fn multi_future_copies_evaluate_explanation_per_copy_without_pooled_masking() {
    let deleted_para_fault = r#"{"grade":"A","kind":"deletedPara","law":"000001","law_name":"시험법","art":1000,"para":0,"item":0,"dst":"000001","dst_name":"시험법","dst_art":1000,"dst_para":1,"dst_item":0,"quote":"제1조제1항","msg":"삭제되었다"}"#;
    let live_p1 = r#"{"code":1000,"deleted":false,"paras":[{"no":1,"deleted":false,"items":[]}]}"#;
    let fut1_del = r#"{"code":1000,"deleted":false,"future":true,"paras":[{"no":1,"deleted":true,"items":[]}]}"#;
    let fut2_live = r#"{"code":1000,"deleted":false,"future":true,"paras":[{"no":1,"deleted":false,"items":[]}]}"#;

    let tmp = TmpDir::new("nb1-multi-future-per-copy-explained");
    let law = law_with("000001", "시험법", "false", &format!("{live_p1},{fut1_del},{fut2_live}"));
    let o = run_emit(tmp.path(), &format!("{law}\n"), "", &format!("{deleted_para_fault}\n"));
    assert!(o.status.success(), "{}", stderr(&o));
    let refs_out = read_tree(tmp.path(), "Refs");
    assert_eq!(refs_out.matches("_fault_").count(), 0, "{refs_out}");
    assert!(stderr(&o).contains("현행 사본에서 명제가 거짓이 되는 결함 정리 1건"), "{}", stderr(&o));

    let deleted_item_fault = r#"{"grade":"A","kind":"deletedItem","law":"000001","law_name":"시험법","art":1000,"para":0,"item":0,"dst":"000001","dst_name":"시험법","dst_art":1000,"dst_para":1,"dst_item":1,"quote":"제1조제1항제1호","msg":"삭제되었다"}"#;
    let live_item = r#"{"code":1000,"deleted":false,"paras":[{"no":1,"deleted":false,"items":[{"no":1}]}]}"#;
    let fut_a = r#"{"code":1000,"deleted":false,"future":true,"paras":[{"no":1,"deleted":false,"items":[{"no":1}]}]}"#;
    let fut_b = r#"{"code":1000,"deleted":false,"future":true,"paras":[{"no":1,"deleted":true,"items":[{"no":1}]}]}"#;
    let tmp = TmpDir::new("nb1-multi-future-neither-explains");
    let law = law_with("000001", "시험법", "false", &format!("{live_item},{fut_a},{fut_b}"));
    let o = run_emit(tmp.path(), &format!("{law}\n"), "", &format!("{deleted_item_fault}\n"));
    assert!(o.status.success(), "{}", stderr(&o));
    let refs_out = read_tree(tmp.path(), "Refs");
    assert_eq!(refs_out.matches("theorem L000001_fault_").count(), 1, "{refs_out}");
    assert!(!stderr(&o).contains("제외했다"), "{}", stderr(&o));
}

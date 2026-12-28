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

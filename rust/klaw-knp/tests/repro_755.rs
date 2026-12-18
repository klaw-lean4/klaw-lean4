//! 이슈 #755 재현 시험(공개 API 만 쓴다). 수정 전 `develop` 소스에서도 그대로 돌려 실패를 재는 데 쓴다.

use klaw_knp::np::{flat, gram_only, np_key, Ir, K};
use klaw_knp::store::{namespaces, Store};
use rusqlite::{params, Connection};
use std::path::{Path, PathBuf};

fn tmpdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("klaw_knp_repro755_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn d(pairs: Vec<(&str, Ir)>) -> Ir {
    Ir::D(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn make_kv_table(db: &Path) {
    let conn = Connection::open(db).unwrap();
    conn.execute_batch(
        "CREATE TABLE kv (
             ns TEXT NOT NULL,
             k TEXT NOT NULL,
             v TEXT NOT NULL,
             PRIMARY KEY (ns, k)
         ) WITHOUT ROWID;",
    )
    .unwrap();
}

#[test]
fn flat_keeps_modifier_cells_on_conj() {
    let conj = d(vec![
        ("conj", Ir::S("및".into())),
        (
            "items",
            Ir::L(vec![d(vec![("head", Ir::S("승인".into()))]), d(vec![("head", Ir::S("지명".into()))])]),
        ),
        ("gen", Ir::L(vec![d(vec![("head", Ir::S("위원장".into()))])])),
    ]);
    let f = flat(&conj);
    assert!(np_key(&f).contains("gen="), "flat 이 접속 dict 의 gen 칸을 버렸습니다: {}", np_key(&f));
}

#[test]
fn gram_only_keeps_gen_and_det_readings() {
    let us = vec![
        (K::N, "위원장".to_string()),
        (K::Gen, "의".to_string()),
        (K::N, "승인".to_string()),
        (K::Cj, "및".to_string()),
        (K::N, "지명".to_string()),
    ];
    let res = gram_only(&us);
    let keys: Vec<String> = res.readings.iter().map(np_key).collect();
    assert!(res.ok);
    // 접속 dict 위에 붙은 수식은 접속 키(“,items=” 앞)에 남아야 한다.
    let top_level_gen = keys.iter().any(|k| k.split(",items=").next().unwrap_or("").contains("gen="));
    assert!(top_level_gen, "접속 dict 의 gen 칸이 사라졌습니다: {keys:?}");
    assert!(
        keys.iter().all(|k| k.contains("위원장")),
        "어느 읽기에서 위원장이 사라졌습니다: {keys:?}"
    );

    let us2 = vec![
        (K::Det, "그".to_string()),
        (K::N, "승인".to_string()),
        (K::Cj, "및".to_string()),
        (K::N, "지명".to_string()),
    ];
    let res2 = gram_only(&us2);
    let keys2: Vec<String> = res2.readings.iter().map(np_key).collect();
    let top_level_det = keys2.iter().any(|k| k.split(",items=").next().unwrap_or("").contains("det="));
    assert!(top_level_det, "접속 dict 의 det 칸이 사라졌습니다: {keys2:?}");
    assert!(
        keys2.iter().all(|k| k.contains("그")),
        "어느 읽기에서 `그` 가 사라졌습니다: {keys2:?}"
    );
}

#[test]
fn cache_values_unrelated_to_body_or_units_are_rejected() {
    let dir = tmpdir("mismatch");
    let db = dir.join("knp.sqlite");
    let model = "test-model-repro755";
    let (ns_m, ns_g) = namespaces(model);
    make_kv_table(&db);
    {
        let conn = Connection::open(&db).unwrap();
        let k_m = serde_json::to_string(&("국세청장의 승인", 0usize, "Qref")).unwrap();
        conn.execute(
            "INSERT INTO kv (ns, k, v) VALUES (?1, ?2, ?3)",
            params![ns_m, k_m, r#"{"u":[["N","위원장"]]}"#],
        )
        .unwrap();
        let k_g = serde_json::to_string(&vec![["N", "승인"]]).unwrap();
        conn.execute(
            "INSERT INTO kv (ns, k, v) VALUES (?1, ?2, ?3)",
            params![ns_g, k_g, r#"{"ok":true,"readings":[{"head":"위원장"}],"heads":[["위원장"]],"truncated":false}"#],
        )
        .unwrap();
    }
    let mut st = Store::open(&db, model).unwrap();
    assert!(
        st.get_morph("국세청장의 승인", 0, "Qref").is_none(),
        "본문과 무관한 형태소 캐시가 그대로 통과했습니다"
    );
    assert!(
        st.get_gram(&[(K::N, "승인".to_string())]).is_none(),
        "단위와 무관한 문법 캐시가 그대로 통과했습니다"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn model_fingerprint_covers_deep_files_and_empty_dirs() {
    let dir = tmpdir("deep");
    let base = dir.join("model");
    let mut deep = base.clone();
    for i in 0..12 {
        deep = deep.join(format!("d{i}"));
    }
    std::fs::create_dir_all(&deep).unwrap();
    std::fs::create_dir_all(base.join("one")).unwrap();
    let f = deep.join("dict.bin");
    std::fs::write(&f, b"AAAA").unwrap();
    let fixed = std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000));
    std::fs::File::options().write(true).open(&f).unwrap().set_times(fixed).unwrap();
    let (m1, _) = namespaces(base.to_str().unwrap());

    std::fs::write(&f, b"BBBB").unwrap();
    std::fs::File::options().write(true).open(&f).unwrap().set_times(fixed).unwrap();
    let (m2, _) = namespaces(base.to_str().unwrap());
    assert_ne!(m1, m2, "깊은 폴더 파일 내용이 지문에 반영되지 않았습니다");

    std::fs::rename(base.join("one"), base.join("two")).unwrap();
    let (m3, _) = namespaces(base.to_str().unwrap());
    assert_ne!(m2, m3, "빈 폴더 이름이 지문에 남지 않았습니다");
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn model_fingerprint_follows_dir_symlink_targets() {
    let dir = tmpdir("link");
    let target = dir.join("target");
    std::fs::create_dir_all(&target).unwrap();
    let f = target.join("dict.bin");
    std::fs::write(&f, b"AAAA").unwrap();
    let fixed = std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000));
    std::fs::File::options().write(true).open(&f).unwrap().set_times(fixed).unwrap();

    let base = dir.join("model");
    std::fs::create_dir_all(&base).unwrap();
    std::os::unix::fs::symlink(&target, base.join("link")).unwrap();
    let (m1, _) = namespaces(base.to_str().unwrap());

    std::fs::write(&f, b"BBBB").unwrap();
    std::fs::File::options().write(true).open(&f).unwrap().set_times(fixed).unwrap();
    let (m2, _) = namespaces(base.to_str().unwrap());
    assert_ne!(m1, m2, "링크 디렉터리 대상의 파일 내용이 지문에 반영되지 않았습니다");
    let _ = std::fs::remove_dir_all(&dir);
}

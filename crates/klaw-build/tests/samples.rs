//! `tests/samples/` 견본의 정적 불변성 검사 (#788).
//!
//! - 폴더마다 XML 이 있고 `tests/samples/README.md` 표에 등재된다.
//! - `법령ID`·`자치법규일련번호`·`행정규칙ID` 는 견본 전체에서 유일하다.
//! - `법령키` 속성은 견본 전체에서 유일하고, `조문키` 는 파일 안에서 유일하다.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

fn samples_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/samples")
}

fn xml_files(dir: &Path) -> Vec<PathBuf> {
    fn walk(p: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
        for e in fs::read_dir(p)? {
            let e = e?;
            let path = e.path();
            if e.file_type()?.is_dir() {
                walk(&path, out)?;
            } else if path.extension().and_then(|s| s.to_str()) == Some("xml") {
                out.push(path);
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, &mut out).unwrap_or_else(|e| panic!("견본 목록 실패 ({}): {e}", dir.display()));
    out.sort();
    out
}

fn tag_values(text: &str, tag: &str) -> Vec<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find(&open) {
        let after = &rest[i + open.len()..];
        let Some(j) = after.find(&close) else { break };
        out.push(after[..j].trim().to_string());
        rest = &after[j + close.len()..];
    }
    out
}

fn attr_values(text: &str, attr: &str) -> Vec<String> {
    let needle = format!("{attr}=\"");
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find(&needle) {
        let after = &rest[i + needle.len()..];
        let Some(j) = after.find('"') else { break };
        out.push(after[..j].to_string());
        rest = &after[j + 1..];
    }
    out
}

/// XML 선언과 주석을 건너뛰고 첫 요소 이름을 꺼낸다.
fn root_element(text: &str) -> String {
    let mut s = text;
    loop {
        let trimmed = s.trim_start();
        if let Some(rest) = trimmed.strip_prefix("<?") {
            match rest.find("?>") {
                Some(i) => s = &rest[i + 2..],
                None => break,
            }
        } else if let Some(rest) = trimmed.strip_prefix("<!--") {
            match rest.find("-->") {
                Some(i) => s = &rest[i + 3..],
                None => break,
            }
        } else {
            s = trimmed;
            break;
        }
    }
    if let Some(rest) = s.strip_prefix('<') {
        let end = rest
            .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
            .unwrap_or(rest.len());
        return rest[..end].to_string();
    }
    String::new()
}

#[test]
fn samples_have_unique_ids_and_are_registered_in_readme() {
    let dir = samples_dir();
    let readme = fs::read_to_string(dir.join("README.md")).expect("tests/samples/README.md");
    let mut folders = BTreeSet::new();
    let mut ids: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut law_keys: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut files_checked = 0usize;

    for entry in fs::read_dir(&dir).unwrap() {
        let entry = entry.unwrap();
        let folder = entry.path();
        if !folder.is_dir() {
            continue;
        }
        let name = folder.file_name().unwrap().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        folders.insert(name.clone());
        let files = xml_files(&folder);
        assert!(!files.is_empty(), "견본 폴더 {name} 에 XML 이 없음");
        for file in files {
            files_checked += 1;
            let rel = file
                .strip_prefix(&dir)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let text = fs::read_to_string(&file).unwrap_or_else(|e| panic!("{rel} 읽기 실패: {e}"));
            let id_tag = match root_element(&text).as_str() {
                "법령" => Some("법령ID"),
                "LawService" => Some("자치법규일련번호"),
                "AdmRulService" => Some("행정규칙ID"),
                "DetcService" => None,
                other => panic!("{rel}: 알 수 없는 견본 루트 <{other}>"),
            };
            if let Some(tag) = id_tag {
                let found = tag_values(&text, tag);
                assert_eq!(
                    found.len(),
                    1,
                    "{rel}: <{tag}> 가 정확히 하나가 아님: {found:?}"
                );
                ids.entry(found[0].clone()).or_default().push(rel.clone());
            }
            for k in attr_values(&text, "법령키") {
                law_keys.entry(k).or_default().push(rel.clone());
            }
            let mut seen = BTreeSet::new();
            for k in attr_values(&text, "조문키") {
                assert!(seen.insert(k.clone()), "{rel}: 파일 안에서 조문키 {k} 중복");
            }
        }
    }

    assert!(files_checked > 0, "견본 XML 이 없음");
    assert!(folders.len() > 0);
    for name in &folders {
        assert!(
            readme.contains(&format!("| `{name}` |")),
            "tests/samples/README.md 표에 `{name}` 폴더가 없음"
        );
    }
    let dup_ids: Vec<_> = ids.iter().filter(|(_, v)| v.len() > 1).collect();
    assert!(dup_ids.is_empty(), "견본 전체에서 ID 가 겹침: {dup_ids:?}");
    let dup_keys: Vec<_> = law_keys.iter().filter(|(_, v)| v.len() > 1).collect();
    assert!(
        dup_keys.is_empty(),
        "견본 전체에서 법령키가 겹침: {dup_keys:?}"
    );
}

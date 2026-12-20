//! `tests/samples/` 견본의 정적 불변성 검사 (#788).
//!
//! - 폴더마다 XML 이 있고 `tests/samples/README.md` 표에 등재된다. 숨김 폴더도
//!   예외가 아니다: 등재되지 않은 견본이 침묵 통과하면 안 된다 (#873 리뷰, INV-03).
//! - `법령ID`·`자치법규일련번호`·`행정규칙ID` 는 견본 전체에서 유일하다.
//! - `법령키` 속성은 견본 전체에서 유일하고, `조문키` 는 파일 안에서 유일하다.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

fn samples_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/samples")
}

fn xml_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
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
    walk(dir, &mut out).map_err(|e| format!("견본 목록 실패 ({}): {e}", dir.display()))?;
    out.sort();
    Ok(out)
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

/// 견본 디렉터리 하나를 검사하고 검사한 XML 파일 수를 돌려준다.
/// 숨김 폴더(`.`로 시작)도 등재·유일성 검사를 그대로 받는다.
fn validate_samples(dir: &Path) -> Result<usize, String> {
    let readme = fs::read_to_string(dir.join("README.md"))
        .map_err(|e| format!("tests/samples/README.md 읽기 실패: {e}"))?;
    let mut folders = BTreeSet::new();
    let mut ids: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut law_keys: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut files_checked = 0usize;

    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|e| format!("견본 디렉터리 읽기 실패 ({}): {e}", dir.display()))?
        .map(|e| e.map(|e| e.path()))
        .collect::<std::io::Result<_>>()
        .map_err(|e| format!("견본 디렉터리 읽기 실패 ({}): {e}", dir.display()))?;
    entries.sort();
    for folder in entries {
        if !folder.is_dir() {
            continue;
        }
        let name = folder
            .file_name()
            .ok_or_else(|| format!("견본 폴더 이름 없음: {}", folder.display()))?
            .to_string_lossy()
            .into_owned();
        folders.insert(name.clone());
        let files = xml_files(&folder)?;
        if files.is_empty() {
            return Err(format!("견본 폴더 {name} 에 XML 이 없음"));
        }
        for file in files {
            files_checked += 1;
            let rel = file
                .strip_prefix(dir)
                .unwrap_or(&file)
                .to_string_lossy()
                .replace('\\', "/");
            let text =
                fs::read_to_string(&file).map_err(|e| format!("{rel} 읽기 실패: {e}"))?;
            let id_tag = match root_element(&text).as_str() {
                "법령" => Some("법령ID"),
                "LawService" => Some("자치법규일련번호"),
                "AdmRulService" => Some("행정규칙ID"),
                "DetcService" => None,
                other => return Err(format!("{rel}: 알 수 없는 견본 루트 <{other}>")),
            };
            if let Some(tag) = id_tag {
                let found = tag_values(&text, tag);
                if found.len() != 1 {
                    return Err(format!(
                        "{rel}: <{tag}> 가 정확히 하나가 아님: {found:?}"
                    ));
                }
                ids.entry(found[0].clone()).or_default().push(rel.clone());
            }
            for k in attr_values(&text, "법령키") {
                law_keys.entry(k).or_default().push(rel.clone());
            }
            let mut seen = BTreeSet::new();
            for k in attr_values(&text, "조문키") {
                if !seen.insert(k.clone()) {
                    return Err(format!("{rel}: 파일 안에서 조문키 {k} 중복"));
                }
            }
        }
    }

    if files_checked == 0 {
        return Err("견본 XML 이 없음".to_string());
    }
    if folders.is_empty() {
        return Err("견본 폴더가 없음".to_string());
    }
    for name in &folders {
        if !readme.contains(&format!("| `{name}` |")) {
            return Err(format!(
                "tests/samples/README.md 표에 `{name}` 폴더가 없음"
            ));
        }
    }
    let dup_ids: Vec<_> = ids.iter().filter(|(_, v)| v.len() > 1).collect();
    if !dup_ids.is_empty() {
        return Err(format!("견본 전체에서 ID 가 겹침: {dup_ids:?}"));
    }
    let dup_keys: Vec<_> = law_keys.iter().filter(|(_, v)| v.len() > 1).collect();
    if !dup_keys.is_empty() {
        return Err(format!("견본 전체에서 법령키가 겹침: {dup_keys:?}"));
    }
    Ok(files_checked)
}

#[test]
fn samples_have_unique_ids_and_are_registered_in_readme() {
    let checked = validate_samples(&samples_dir()).unwrap();
    assert!(checked > 0);
}

fn fixture_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "klaw_samples_{tag}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_sample(root: &Path, folder: &str, id: &str) {
    let d = root.join(folder);
    fs::create_dir_all(&d).unwrap();
    fs::write(
        d.join("law.xml"),
        format!("<법령 법령키=\"키{id}\"><법령ID>{id}</법령ID></법령>"),
    )
    .unwrap();
}

#[test]
fn hidden_sample_folder_is_not_exempt_from_registration() {
    // 양성: 등재된 일반 폴더만 있으면 통과한다.
    let dir = fixture_dir("hidden");
    write_sample(&dir, "sample_a", "001");
    fs::write(dir.join("README.md"), "| `sample_a` |\n").unwrap();
    assert_eq!(validate_samples(&dir).unwrap(), 1);

    // 음성: 숨김 폴더 견본이 등재 없이 있으면 침묵 면제하지 않고 실패한다.
    write_sample(&dir, ".hidden", "002");
    let err = validate_samples(&dir).unwrap_err();
    assert!(err.contains(".hidden"), "숨김 폴더 미등재를 잡아야 함: {err}");

    // 양성: 숨김 폴더도 등재하면 같은 검사를 받아 통과한다.
    fs::write(dir.join("README.md"), "| `sample_a` |\n| `.hidden` |\n").unwrap();
    assert_eq!(validate_samples(&dir).unwrap(), 2);

    // 음성: 숨김 폴더 안의 중복 ID 도 유일성 검사에서 잡힌다.
    write_sample(&dir, ".hidden", "001");
    let err = validate_samples(&dir).unwrap_err();
    assert!(err.contains("ID"), "숨김 폴더 중복 ID 를 잡아야 함: {err}");
    let _ = fs::remove_dir_all(&dir);
}

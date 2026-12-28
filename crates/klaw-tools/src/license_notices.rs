//! Rust 크레이트 라이선스 고지 생성 (#921).
//!
//! `THIRD_PARTY_NOTICES.md` 정책은 바이너리·이미지 배포 시 링크한 크레이트의
//! 라이선스 고지를 배포물에 포함하라고 정하지만, 생성 단계가 없었다.
//! 이 명령은 추적 중인 `Cargo.lock` 과 같은 그래프를 `cargo metadata
//! --locked --offline` 으로 읽어, 워크스페이스 멤버에서 dev 의존성을 제외한
//! 도달 가능 패키지 전부의 이름·버전·라이선스·출처를 결정론적 표로 낸다.
//! 라이선스가 비어 있거나 그래프가 비면 침묵 통과하지 않고 실패한다(INV-03).
//!
//! 사용: `klaw-tools license-notices [--root DIR] [--out FILE]`
//! `--out` 이 없으면 표준 출력으로 낸다. 오프라인 메타데이터를 쓰므로
//! 먼저 한 번 빌드해 의존성 캐시를 채운 뒤 실행한다(배포 이미지 빌드가 그렇다).

use serde_json::Value;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;
use std::process::Command;

fn esc(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('|', "\\|")
        .replace(['\n', '\r'], " ")
}

/// `cargo metadata` JSON 에서 고지 표를 만든다. 순수 함수라 시험에서 직접 검증한다.
pub fn render_notices(metadata: &Value) -> Result<String, String> {
    let packages = metadata
        .get("packages")
        .and_then(Value::as_array)
        .ok_or("cargo metadata 에 packages 배열이 없음")?;
    let workspace: BTreeSet<&str> = metadata
        .get("workspace_members")
        .and_then(Value::as_array)
        .ok_or("cargo metadata 에 workspace_members 배열이 없음")?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    if workspace.is_empty() {
        return Err("cargo metadata workspace_members 가 비어 있음".to_string());
    }
    let nodes = metadata
        .get("resolve")
        .and_then(|r| r.get("nodes"))
        .and_then(Value::as_array)
        .ok_or("cargo metadata 에 resolve.nodes 가 없음 (잠금 그래프를 확정할 수 없음)")?;

    // 워크스페이스 멤버에서 dev 가 아닌 간선만 따라 도달 가능한 패키지.
    let mut edges: HashMap<&str, Vec<&str>> = HashMap::new();
    for node in nodes {
        let Some(id) = node.get("id").and_then(Value::as_str) else {
            continue;
        };
        let mut deps = Vec::new();
        if let Some(arr) = node.get("deps").and_then(Value::as_array) {
            for dep in arr {
                let Some(pkg) = dep.get("pkg").and_then(Value::as_str) else {
                    continue;
                };
                let kinds = dep.get("dep_kinds").and_then(Value::as_array);
                let linked = match kinds {
                    // dep_kinds 가 없으면 종류를 확정할 수 없으므로 포함 쪽으로 닫는다.
                    None => true,
                    Some(ks) => ks
                        .iter()
                        .any(|k| !matches!(k.get("kind").and_then(Value::as_str), Some("dev"))),
                };
                if linked {
                    deps.push(pkg);
                }
            }
        }
        edges.insert(id, deps);
    }
    let mut reachable: BTreeSet<&str> = BTreeSet::new();
    let mut queue: VecDeque<&str> = workspace.iter().copied().collect();
    while let Some(id) = queue.pop_front() {
        if !reachable.insert(id) {
            continue;
        }
        if let Some(deps) = edges.get(id) {
            for dep in deps {
                queue.push_back(dep);
            }
        }
    }

    // (이름, 버전, 라이선스, 출처) — 정렬·중복 제거로 결정론을 보장한다.
    let mut rows: BTreeSet<(String, String, String, String)> = BTreeSet::new();
    let mut missing: Vec<String> = Vec::new();
    for pkg in packages {
        let Some(id) = pkg.get("id").and_then(Value::as_str) else {
            continue;
        };
        if workspace.contains(id) || !reachable.contains(id) {
            continue;
        }
        let name = pkg.get("name").and_then(Value::as_str).unwrap_or("?");
        let version = pkg.get("version").and_then(Value::as_str).unwrap_or("?");
        let license = pkg
            .get("license")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(license) = license else {
            missing.push(format!("{name} {version}"));
            continue;
        };
        let source = pkg
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("path")
            .to_string();
        rows.insert((
            name.to_string(),
            version.to_string(),
            license.to_string(),
            source,
        ));
    }
    if !missing.is_empty() {
        missing.sort();
        return Err(format!(
            "라이선스 선언이 없는 패키지가 있어 고지를 만들 수 없음: {}",
            missing.join(", ")
        ));
    }
    if rows.is_empty() {
        return Err("고지 대상 패키지가 0개임 (빈 고지로 침묵 통과하지 않음)".to_string());
    }

    let mut out = String::new();
    out.push_str("# Rust 크레이트 라이선스 고지\n\n");
    out.push_str(
        "`klaw-tools license-notices` 가 `Cargo.lock` 그래프에서 생성했다 (#921). \
         워크스페이스 멤버와 dev 전용 의존성은 제외하고, 배포 바이너리가 링크하는 \
         패키지 전부를 싣는다. 각 패키지의 라이선스 원문은 해당 패키지 배포물에 있다.\n\n",
    );
    out.push_str(&format!("패키지 {}개.\n\n", rows.len()));
    out.push_str("| 패키지 | 버전 | 라이선스 | 출처 |\n|---|---|---|---|\n");
    for (name, version, license, source) in &rows {
        out.push_str(&format!(
            "| {} | {} | {} | {} |\n",
            esc(name),
            esc(version),
            esc(license),
            esc(source)
        ));
    }
    Ok(out)
}

fn usage() {
    eprintln!("usage: klaw-tools license-notices [--root DIR] [--out FILE]");
}

pub fn run(args: &[String]) -> i32 {
    let mut root = PathBuf::from(".");
    let mut out_path: Option<PathBuf> = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--root" | "--out" => {
                let flag = args[i].clone();
                i += 1;
                let Some(v) = args.get(i) else {
                    eprintln!("license-notices: {flag} 에 값이 없음");
                    usage();
                    return 2;
                };
                if flag == "--root" {
                    root = PathBuf::from(v);
                } else {
                    out_path = Some(PathBuf::from(v));
                }
            }
            "-h" | "--help" => {
                usage();
                return 0;
            }
            other => {
                eprintln!("license-notices: 알 수 없는 인자: {other}");
                usage();
                return 2;
            }
        }
        i += 1;
    }

    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let manifest = root.join("Cargo.toml");
    let output = match Command::new(&cargo)
        .args([
            "metadata",
            "--locked",
            "--offline",
            "--format-version",
            "1",
            "--manifest-path",
        ])
        .arg(&manifest)
        .output()
    {
        Ok(o) => o,
        Err(e) => {
            eprintln!("license-notices: cargo metadata 실행 실패: {e}");
            return 1;
        }
    };
    if !output.status.success() {
        eprintln!(
            "license-notices: cargo metadata 실패 (먼저 빌드해 의존성 캐시를 채웠는지 확인): {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        return 1;
    }
    let metadata: Value = match serde_json::from_slice(&output.stdout) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("license-notices: cargo metadata JSON 파싱 실패: {e}");
            return 1;
        }
    };
    let text = match render_notices(&metadata) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("license-notices: {e}");
            return 1;
        }
    };
    match out_path {
        Some(path) => match crate::ir_metrics::write_atomic(&path, &text) {
            Ok(()) => {
                println!("LICENSE NOTICES OK {}", path.display());
                0
            }
            Err(e) => {
                eprintln!("license-notices: {} 쓰기 실패: {e}", path.display());
                1
            }
        },
        None => {
            print!("{text}");
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture() -> Value {
        json!({
            "packages": [
                {"id": "ws-a", "name": "a", "version": "0.1.0", "license": "Apache-2.0", "source": null},
                {"id": "reg-serde", "name": "serde", "version": "1.0.0", "license": "MIT OR Apache-2.0",
                 "source": "registry+https://github.com/rust-lang/crates.io-index"},
                {"id": "git-xml", "name": "klaw-xml", "version": "0.1.1", "license": "Apache-2.0",
                 "source": "git+https://github.com/klaw-lean4/klaw-ingest?tag=v0.1.1#abc"},
                {"id": "dev-only", "name": "criterion", "version": "0.5.0", "license": "MIT OR Apache-2.0",
                 "source": "registry+https://github.com/rust-lang/crates.io-index"}
            ],
            "workspace_members": ["ws-a"],
            "resolve": {"nodes": [
                {"id": "ws-a", "deps": [
                    {"pkg": "reg-serde", "dep_kinds": [{"kind": null}]},
                    {"pkg": "git-xml", "dep_kinds": [{"kind": "build"}]},
                    {"pkg": "dev-only", "dep_kinds": [{"kind": "dev"}]}
                ]},
                {"id": "reg-serde", "deps": []},
                {"id": "git-xml", "deps": []},
                {"id": "dev-only", "deps": []}
            ]}
        })
    }

    #[test]
    fn issue_921_notices_include_linked_exclude_workspace_and_dev() {
        let text = render_notices(&fixture()).unwrap();
        // Positive: 링크되는 레지스트리·git 패키지는 라이선스와 함께 실린다.
        assert!(text.contains("| klaw-xml | 0.1.1 | Apache-2.0 |"), "{text}");
        assert!(
            text.contains("| serde | 1.0.0 | MIT OR Apache-2.0 |"),
            "{text}"
        );
        assert!(text.contains("패키지 2개"), "{text}");
        // Negative 대조: 워크스페이스 멤버와 dev 전용은 빠진다.
        assert!(!text.contains("criterion"), "{text}");
        assert!(!text.contains("| a |"), "{text}");
        // 결정론: 같은 입력은 같은 출력이고 이름순이다.
        assert_eq!(text, render_notices(&fixture()).unwrap());
        assert!(
            text.find("klaw-xml").unwrap() < text.find("serde").unwrap(),
            "{text}"
        );
    }

    #[test]
    fn issue_921_notices_fail_closed_on_missing_license_and_empty_graph() {
        // Negative: 라이선스 없는 패키지가 있으면 이름을 들어 실패한다.
        let mut bad = fixture();
        bad["packages"][1]["license"] = Value::Null;
        let err = render_notices(&bad).unwrap_err();
        assert!(err.contains("serde 1.0.0"), "{err}");
        // Negative: 고지 대상 0개면 빈 표로 통과하지 않는다.
        let mut empty = fixture();
        empty["resolve"]["nodes"][0]["deps"] = json!([]);
        assert!(render_notices(&empty).is_err());
        // Negative: resolve 그래프가 없으면 확정 불가로 실패한다.
        let mut no_resolve = fixture();
        no_resolve.as_object_mut().unwrap().remove("resolve");
        assert!(render_notices(&no_resolve).is_err());
    }
}

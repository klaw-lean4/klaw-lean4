//! klawc 의 Lean 생성 도구 (lean_ident, lean_doc, artlabel, write_if_changed, _prune_stale_lean).

use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::path::Path;

pub fn lean_ident(id: &str) -> String {
    let mut s = String::from("L");
    let mut sanitized = false;
    for c in id.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            s.push(c);
        } else {
            s.push('_');
            sanitized = true;
        }
    }
    if sanitized {
        let digest = Sha256::digest(id.as_bytes());
        s.push_str("_h");
        for b in &digest[..4] {
            s.push_str(&format!("{b:02x}"));
        }
    }
    s
}

pub fn lean_doc(t: &str) -> String {
    t.replace("/-", "/ -").replace("-/", "- /")
}

pub fn artlabel(code: i64) -> String {
    let (n, b) = (code.div_euclid(1000), code.rem_euclid(1000));
    if b != 0 {
        format!("제{n}조의{b}")
    } else {
        format!("제{n}조")
    }
}

/// 내용이 같으면 건드리지 않는다. 다르면 .tmp 에 쓰고 바꿔 단다.
pub fn write_if_changed(path: &Path, text: &str) -> bool {
    if let Ok(old) = fs::read(path) {
        // 파이썬 open(..., encoding="utf-8").read() 는 보편 줄바꿈(\r\n, \r → \n)으로 읽는다
        if let Ok(old) = String::from_utf8(old) {
            let old = if old.contains('\r') { old.replace("\r\n", "\n").replace('\r', "\n") } else { old };
            if old == text {
                return false;
            }
        }
    }
    if let Some(d) = path.parent() {
        fs::create_dir_all(d).expect("디렉터리를 만들지 못함");
    }
    let tmp = format!("{}.tmp", path.display());
    fs::write(&tmp, text).expect("파일을 쓰지 못함");
    fs::rename(&tmp, path).expect("파일을 바꿔 달지 못함");
    true
}

pub fn prune_stale_lean(dir: &Path, keep: &HashSet<String>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.ends_with(".lean") && !keep.contains(&name) {
            let _ = fs::remove_file(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lean_ident_keeps_ascii_and_separates_non_ascii_collisions() {
        assert_eq!(lean_ident("001234"), "L001234");
        assert_eq!(lean_ident("001234_k1a2b3c4d"), "L001234_k1a2b3c4d");
        let a = lean_ident("법률:001234");
        let b = lean_ident("훈령:001234");
        assert_ne!(a, b);
        assert!(a.starts_with("L___001234_h"));
    }
}

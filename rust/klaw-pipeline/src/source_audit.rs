//! `ksem/source_audit.py` 의 Rust 포팅: 스냅샷 각 원문 유형의 body/list XML 범위와 유효성을 집계한다.

use rayon::prelude::*;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct SourceAuditOpts {
    pub snap: PathBuf,
    pub out: PathBuf,
    pub jobs: usize,
    pub semantic_scope: Vec<String>,
}

fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        if let Some(stripped) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(stripped);
        }
    }
    path.to_path_buf()
}

fn detect_encoding_from_xml_decl(bytes: &[u8]) -> Option<&'static encoding_rs::Encoding> {
    let head = &bytes[..bytes.len().min(512)];
    let head_str = String::from_utf8_lossy(head);
    let trimmed = head_str.trim_start();
    if !trimmed.starts_with("<?xml") {
        return None;
    }
    let decl_end = trimmed.find("?>")?;
    let decl = &trimmed[..decl_end];
    let lower = decl.to_ascii_lowercase();
    let enc_idx = lower.find("encoding")?;
    let after_kw = decl[enc_idx + "encoding".len()..].trim_start();
    let after_eq = after_kw.strip_prefix('=')?.trim_start();
    let mut chars = after_eq.chars();
    let quote = chars.next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let rest = chars.as_str();
    let end = rest.find(quote)?;
    let enc_name = rest[..end].trim();
    encoding_rs::Encoding::for_label(enc_name.as_bytes())
}

fn decode_bytes(bytes: &[u8]) -> Result<String, String> {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return std::str::from_utf8(&bytes[3..])
            .map(|s| s.to_string())
            .map_err(|e| format!("UTF-8 decode error: {e}"));
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let (cow, _, had_errors) = encoding_rs::UTF_16LE.decode(&bytes[2..]);
        if had_errors {
            return Err("UTF-16 LE decode error".to_string());
        }
        return Ok(cow.into_owned());
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let (cow, _, had_errors) = encoding_rs::UTF_16BE.decode(&bytes[2..]);
        if had_errors {
            return Err("UTF-16 BE decode error".to_string());
        }
        return Ok(cow.into_owned());
    }
    if let Some(enc) = detect_encoding_from_xml_decl(bytes) {
        let (cow, _, had_errors) = enc.decode(bytes);
        if had_errors {
            return Err(format!("Decode error for encoding {}", enc.name()));
        }
        return Ok(cow.into_owned());
    }
    std::str::from_utf8(bytes)
        .map(|s| s.to_string())
        .map_err(|e| format!("UTF-8 decode error: {e}"))
}

fn normalize_newlines(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains('\r') {
        return text.into();
    }
    text.replace("\r\n", "\n").replace('\r', "\n").into()
}

/// ElementTree `iterparse` 의 `element.text` + `child.tail` 비공백 문자 수와 요소 수를 재귀 집계한다.
/// Comment / PI 로 나뉜 인접 text 노드는 ElementTree 처럼 하나로 합쳐 비공백 여부를 본다.
fn walk_el(el: roxmltree::Node<'_, '_>, elements: &mut usize, text_chars: &mut usize) {
    *elements += 1;
    let mut buf = String::new();
    for child in el.children() {
        if child.is_element() {
            if !klaw_xml::py::strip(&buf).is_empty() {
                *text_chars += buf.chars().count();
            }
            buf.clear();
            walk_el(child, elements, text_chars);
        } else if child.is_text() {
            if let Some(t) = child.text() {
                buf.push_str(t);
            }
        }
    }
    if !klaw_xml::py::strip(&buf).is_empty() {
        *text_chars += buf.chars().count();
    }
}

pub fn scan_xml_file(path: &Path) -> (String, usize, usize, String) {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) => return (String::new(), 0, 0, e.to_string()),
    };
    let text = match decode_bytes(&bytes) {
        Ok(t) => t,
        Err(e) => return (String::new(), 0, 0, e),
    };
    let norm = normalize_newlines(&text);
    let opts = roxmltree::ParsingOptions {
        allow_dtd: true,
        nodes_limit: u32::MAX,
    };
    let doc = match roxmltree::Document::parse_with_options(&norm, opts) {
        Ok(d) => d,
        Err(e) => return (String::new(), 0, 0, e.to_string()),
    };
    let root = doc.root_element();
    let root_tag = match root.tag_name().namespace() {
        Some(ns) if !ns.is_empty() => format!("{{{ns}}}{}", root.tag_name().name()),
        _ => root.tag_name().name().to_string(),
    };
    let mut elements = 0usize;
    let mut text_chars = 0usize;
    walk_el(root, &mut elements, &mut text_chars);
    (root_tag, elements, text_chars, String::new())
}

fn collect_xml_files(dir: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.is_file()
                && p.file_name().and_then(|n| n.to_str()).map_or(false, |n| {
                    if cfg!(windows) {
                        Path::new(n)
                            .extension()
                            .and_then(|e| e.to_str())
                            .map_or(false, |e| e.eq_ignore_ascii_case("xml"))
                    } else {
                        n.ends_with(".xml")
                    }
                })
            {
                out.push(p);
            }
        }
    }
    let mut files = Vec::new();
    if dir.is_dir() {
        walk(dir, &mut files);
    }
    files.sort();
    files
}

fn line_count(path: &Path) -> usize {
    if !path.is_file() {
        return 0;
    }
    let Ok(bytes) = fs::read(path) else {
        return 0;
    };
    if bytes.is_empty() {
        return 0;
    }
    let s = String::from_utf8_lossy(&bytes);
    let norm = normalize_newlines(&s);
    let trimmed = norm.strip_suffix('\n').unwrap_or(&norm);
    trimmed.split('\n').count()
}

fn build_xml_section(dir: &Path, pool: &rayon::ThreadPool) -> (usize, usize, Value) {
    let files = collect_xml_files(dir);
    let results: Vec<(String, usize, usize, String)> =
        pool.install(|| files.par_iter().map(|p| scan_xml_file(p)).collect());

    let mut valid = 0usize;
    let mut invalid = 0usize;
    let mut elements = 0usize;
    let mut text_characters = 0usize;
    let mut roots: BTreeMap<String, usize> = BTreeMap::new();
    let mut error_examples: Vec<Value> = Vec::new();

    for (path, (root_tag, el_count, char_count, err)) in files.iter().zip(results) {
        elements += el_count;
        text_characters += char_count;
        if !err.is_empty() {
            invalid += 1;
            if error_examples.len() < 20 {
                let fname = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                error_examples.push(json!({"file": fname, "error": err}));
            }
        } else {
            valid += 1;
            *roots.entry(root_tag).or_insert(0) += 1;
        }
    }

    let mut root_tags_obj = Map::new();
    for (k, v) in roots {
        root_tags_obj.insert(k, json!(v));
    }

    let mut section = Map::new();
    section.insert("files".into(), json!(files.len()));
    section.insert("xml_valid".into(), json!(valid));
    section.insert("xml_invalid".into(), json!(invalid));
    section.insert("root_tags".into(), Value::Object(root_tags_obj));
    section.insert("elements".into(), json!(elements));
    section.insert("text_characters".into(), json!(text_characters));
    section.insert("error_examples".into(), Value::Array(error_examples));
    (files.len(), invalid, Value::Object(section))
}

pub fn scan_sources(
    snap: &Path,
    jobs: usize,
    semantic_scope: &[String],
) -> Result<Value, String> {
    if !snap.is_dir() {
        return Err(format!("스냅샷 디렉터리가 없습니다: {}", snap.display()));
    }
    if jobs < 1 {
        return Err("jobs는 1 이상이어야 합니다".to_string());
    }

    let snap_abs = strip_verbatim_prefix(
        &fs::canonicalize(snap)
            .map_err(|e| format!("스냅샷 경로 정규화 실패 ({}): {e}", snap.display()))?,
    );

    let mut category_names: Vec<String> = Vec::new();
    let rd = fs::read_dir(&snap_abs)
        .map_err(|e| format!("스냅샷 디렉터리를 읽지 못했습니다 ({}): {e}", snap_abs.display()))?;
    for entry in rd.flatten() {
        let p = entry.path();
        if !p.is_dir() {
            continue;
        }
        if p.join("catalog.jsonl").is_file() || p.join("body").is_dir() || p.join("list").is_dir() {
            if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                category_names.push(name.to_string());
            }
        }
    }
    category_names.sort();

    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .max(1);
    let max_workers = jobs.min(cpus);
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(max_workers)
        .build()
        .map_err(|e| format!("스레드 풀을 만들지 못했습니다: {e}"))?;

    let mut categories_map = Map::new();
    let mut invalid_files = 0usize;

    for name in &category_names {
        let cat_dir = snap_abs.join(name);
        let (body_files, body_invalid, body_section) =
            build_xml_section(&cat_dir.join("body"), &pool);
        let (list_files, list_invalid, list_section) =
            build_xml_section(&cat_dir.join("list"), &pool);
        invalid_files += body_invalid + list_invalid;

        let catalog_records = line_count(&cat_dir.join("catalog.jsonl"));
        let manifest_records = line_count(&cat_dir.join("manifest.jsonl"));
        let unavailable_records = line_count(&cat_dir.join("unavailable.jsonl"));
        let body_missing = if name == "licbyl" {
            Value::Null
        } else {
            let rem = catalog_records as i64 - body_files as i64 - unavailable_records as i64;
            json!(rem.max(0))
        };
        let mode = if body_files > 0 {
            "body"
        } else if list_files > 0 {
            "list-only"
        } else {
            "no-xml"
        };

        let mut cat_obj = Map::new();
        cat_obj.insert("catalog_records".into(), json!(catalog_records));
        cat_obj.insert("manifest_records".into(), json!(manifest_records));
        cat_obj.insert("unavailable_records".into(), json!(unavailable_records));
        cat_obj.insert("body".into(), body_section);
        cat_obj.insert("list".into(), list_section);
        cat_obj.insert("body_missing_records".into(), body_missing);
        cat_obj.insert("mode".into(), json!(mode));
        categories_map.insert(name.clone(), Value::Object(cat_obj));
    }

    let mut top = Map::new();
    top.insert(
        "snapshot".into(),
        json!(snap_abs.to_string_lossy().into_owned()),
    );
    top.insert("jobs".into(), json!(max_workers));
    top.insert("semantic_scope".into(), json!(semantic_scope));
    top.insert("category_count".into(), json!(categories_map.len()));
    top.insert("invalid_xml_files".into(), json!(invalid_files));
    top.insert("categories".into(), Value::Object(categories_map));
    Ok(Value::Object(top))
}

pub fn run_source_audit(opts: &SourceAuditOpts) -> Result<i32, String> {
    let result = scan_sources(&opts.snap, opts.jobs, &opts.semantic_scope)?;
    fs::create_dir_all(&opts.out)
        .map_err(|e| format!("출력 디렉터리 생성 실패 ({}): {e}", opts.out.display()))?;
    let out_path = opts.out.join("source_audit.json");
    crate::json_fmt::write_json_indent(&out_path, &result, 2, true)?;

    let mut stdout = std::io::stdout().lock();
    if let Some(cats) = result.get("categories").and_then(|v| v.as_object()) {
        for (name, metrics) in cats {
            let body = &metrics["body"];
            let listing = &metrics["list"];
            let catalog_n = metrics["catalog_records"].as_u64().unwrap_or(0);
            let b_valid = body["xml_valid"].as_u64().unwrap_or(0);
            let b_files = body["files"].as_u64().unwrap_or(0);
            let b_inv = body["xml_invalid"].as_u64().unwrap_or(0);
            let l_valid = listing["xml_valid"].as_u64().unwrap_or(0);
            let l_files = listing["files"].as_u64().unwrap_or(0);
            let l_inv = listing["xml_invalid"].as_u64().unwrap_or(0);
            let _ = writeln!(
                stdout,
                "[source-audit] {name}: catalog={catalog_n}, body XML={b_valid}/{b_files}, list XML={l_valid}/{l_files}, invalid={}",
                b_inv + l_inv
            );
            for coll in [body, listing] {
                if let Some(errs) = coll.get("error_examples").and_then(|v| v.as_array()) {
                    for err in errs {
                        let f = err["file"].as_str().unwrap_or("");
                        let e = err["error"].as_str().unwrap_or("");
                        let _ = writeln!(stdout, "[source-audit] XML 오류 {name}/{f}: {e}");
                    }
                }
            }
        }
    }
    let cat_n = result["category_count"].as_u64().unwrap_or(0);
    let inv_n = result["invalid_xml_files"].as_u64().unwrap_or(0);
    let _ = writeln!(
        stdout,
        "[source-audit] 유형 {cat_n}개, 유효하지 않은 XML {inv_n}개"
    );
    let _ = stdout.flush();

    Ok(if inv_n > 0 { 1 } else { 0 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let p = std::env::temp_dir().join(format!("klaw_sa_{tag}_{}_{ts}", std::process::id()));
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_file(path: &Path, content: &[u8]) {
        if let Some(p) = path.parent() {
            fs::create_dir_all(p).unwrap();
        }
        let mut f = File::create(path).unwrap();
        f.write_all(content).unwrap();
    }

    #[test]
    fn recursive_elements_and_text_tail_match_iterparse() {
        let dir = TempDir::new("xml");
        let xml = b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<law>\n  <meta>header</meta>\n  <art>before<para>in</para>after<![CDATA[cd]]></art>\n</law>   \n";
        let path = dir.0.join("a.xml");
        write_file(&path, xml);
        let (root_tag, elements, chars, err) = scan_xml_file(&path);
        assert_eq!(err, "");
        assert_eq!(root_tag, "law");
        // elements: law, meta, art, para = 4
        assert_eq!(elements, 4);
        // non-whitespace text + child tails + CDATA: "header"(6) + "before"(6) + "in"(2) + "after"(5) + "cd"(2) = 21
        assert_eq!(chars, 21);
    }

    #[test]
    fn scan_sources_categories_object_and_modes() {
        let dir = TempDir::new("snap");
        let snap = dir.0.join("2026-01-01");
        let out = dir.0.join("out");

        // law category: 2 catalog, 1 body valid XML, 0 unavailable -> missing = 1
        write_file(&snap.join("law/catalog.jsonl"), b"{\"id\":1}\n{\"id\":2}\n");
        write_file(&snap.join("law/manifest.jsonl"), b"{\"m\":1}\n");
        write_file(&snap.join("law/body/001.xml"), "<법령><제목>가</제목></법령>".as_bytes());

        // licbyl category: body_missing_records must be null, invalid XML counted
        write_file(&snap.join("licbyl/catalog.jsonl"), b"{\"id\":9}\n");
        write_file(&snap.join("licbyl/body/bad.xml"), b"<unclosed>");

        // empty category with list only
        write_file(&snap.join("ordin/list/p1.xml"), b"<root/>");

        let opts = SourceAuditOpts {
            snap: snap.clone(),
            out: out.clone(),
            jobs: 2,
            semantic_scope: vec!["law+admrul".into()],
        };
        let rc = run_source_audit(&opts).unwrap();
        assert_eq!(rc, 1);

        let written: Value = serde_json::from_str(&fs::read_to_string(out.join("source_audit.json")).unwrap()).unwrap();
        assert_eq!(written["category_count"], json!(3));
        assert_eq!(written["invalid_xml_files"], json!(1));
        assert!(written["categories"].is_object());
        assert_eq!(written["categories"]["law"]["catalog_records"], json!(2));
        assert_eq!(written["categories"]["law"]["manifest_records"], json!(1));
        assert_eq!(written["categories"]["law"]["body_missing_records"], json!(1));
        assert_eq!(written["categories"]["law"]["mode"], json!("body"));
        assert_eq!(written["categories"]["licbyl"]["body_missing_records"], Value::Null);
        assert_eq!(written["categories"]["licbyl"]["body"]["xml_invalid"], json!(1));
        assert_eq!(written["categories"]["ordin"]["mode"], json!("list-only"));
    }
}

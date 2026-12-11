use serde_json::{json, Value};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

static TMP_SEQ: AtomicUsize = AtomicUsize::new(0);

pub fn escape_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

pub fn write_value(out: &mut String, v: &Value, indent: Option<usize>, depth: usize) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::String(s) => escape_json_str(out, s),
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::Array(arr) => {
            if arr.is_empty() {
                out.push_str("[]");
                return;
            }
            match indent {
                None => {
                    out.push('[');
                    for (i, elem) in arr.iter().enumerate() {
                        if i > 0 {
                            out.push_str(", ");
                        }
                        write_value(out, elem, None, depth + 1);
                    }
                    out.push(']');
                }
                Some(ind) => {
                    out.push_str("[\n");
                    let inner_spaces = " ".repeat(ind * (depth + 1));
                    let outer_spaces = " ".repeat(ind * depth);
                    for (i, elem) in arr.iter().enumerate() {
                        if i > 0 {
                            out.push_str(",\n");
                        }
                        out.push_str(&inner_spaces);
                        write_value(out, elem, Some(ind), depth + 1);
                    }
                    out.push('\n');
                    out.push_str(&outer_spaces);
                    out.push(']');
                }
            }
        }
        Value::Object(map) => {
            if map.is_empty() {
                out.push_str("{}");
                return;
            }
            match indent {
                None => {
                    out.push('{');
                    for (i, (k, val)) in map.iter().enumerate() {
                        if i > 0 {
                            out.push_str(", ");
                        }
                        escape_json_str(out, k);
                        out.push_str(": ");
                        write_value(out, val, None, depth + 1);
                    }
                    out.push('}');
                }
                Some(ind) => {
                    out.push_str("{\n");
                    let inner_spaces = " ".repeat(ind * (depth + 1));
                    let outer_spaces = " ".repeat(ind * depth);
                    for (i, (k, val)) in map.iter().enumerate() {
                        if i > 0 {
                            out.push_str(",\n");
                        }
                        out.push_str(&inner_spaces);
                        escape_json_str(out, k);
                        out.push_str(": ");
                        write_value(out, val, Some(ind), depth + 1);
                    }
                    out.push('\n');
                    out.push_str(&outer_spaces);
                    out.push('}');
                }
            }
        }
    }
}

pub fn dumps_compact(v: &Value) -> String {
    let mut out = String::new();
    write_value(&mut out, v, None, 0);
    out
}

pub fn dumps_indent(v: &Value, indent: usize) -> String {
    let mut out = String::new();
    write_value(&mut out, v, Some(indent), 0);
    out
}

fn temp_sibling(path: &Path) -> std::path::PathBuf {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let fname = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("out");
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    parent.join(format!(".{fname}.{}.{seq}.tmp", std::process::id()))
}

pub fn write_atomic_bytes(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
    }
    let tmp_path = temp_sibling(path);
    let write_res = (|| -> Result<(), String> {
        let file = File::create(&tmp_path).map_err(|e| format!("{}: {e}", tmp_path.display()))?;
        let mut writer = BufWriter::new(file);
        writer
            .write_all(data)
            .map_err(|e| format!("{}: {e}", tmp_path.display()))?;
        writer
            .flush()
            .map_err(|e| format!("{}: {e}", tmp_path.display()))?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("rename {} -> {}: {e}", tmp_path.display(), path.display()));
    }
    Ok(())
}

pub fn write_json_compact(path: &Path, v: &Value, trailing_nl: bool) -> Result<(), String> {
    let mut data = dumps_compact(v);
    if trailing_nl {
        data.push('\n');
    }
    write_atomic_bytes(path, data.as_bytes())
}

pub fn write_json_indent(
    path: &Path,
    v: &Value,
    indent: usize,
    trailing_nl: bool,
) -> Result<(), String> {
    let mut data = dumps_indent(v, indent);
    if trailing_nl {
        data.push('\n');
    }
    write_atomic_bytes(path, data.as_bytes())
}

pub fn write_jsonl(path: &Path, rows: &[Value]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
    }
    let tmp_path = temp_sibling(path);
    let write_res = (|| -> Result<(), String> {
        let file = File::create(&tmp_path).map_err(|e| format!("{}: {e}", tmp_path.display()))?;
        let mut writer = BufWriter::with_capacity(1 << 16, file);
        let mut line = String::new();
        for row in rows {
            line.clear();
            write_value(&mut line, row, None, 0);
            line.push('\n');
            writer
                .write_all(line.as_bytes())
                .map_err(|e| format!("{}: {e}", tmp_path.display()))?;
        }
        writer
            .flush()
            .map_err(|e| format!("{}: {e}", tmp_path.display()))?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("rename {} -> {}: {e}", tmp_path.display(), path.display()));
    }
    Ok(())
}

pub fn round4_or_zero(num: usize, den: usize) -> Value {
    if den == 0 {
        return json!(0);
    }
    let val = ((num as f64 / den as f64) * 10000.0).round() / 10000.0;
    serde_json::Number::from_f64(val)
        .map(Value::Number)
        .unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_separators() {
        assert_eq!(dumps_compact(&json!([])), "[]");
        assert_eq!(dumps_compact(&json!({})), "{}");
        assert_eq!(dumps_indent(&json!([]), 2), "[]");
        assert_eq!(dumps_indent(&json!({}), 2), "{}");
        assert_eq!(
            dumps_compact(&json!({"a": 1, "b": [2, 3]})),
            "{\"a\": 1, \"b\": [2, 3]}"
        );
    }

    #[test]
    fn indent_levels() {
        let v = json!({"key": [1, {"x": true}]});
        assert_eq!(
            dumps_indent(&v, 1),
            "{\n \"key\": [\n  1,\n  {\n   \"x\": true\n  }\n ]\n}"
        );
        assert_eq!(
            dumps_indent(&v, 2),
            "{\n  \"key\": [\n    1,\n    {\n      \"x\": true\n    }\n  ]\n}"
        );
    }

    #[test]
    fn string_escaping_and_utf8() {
        let s = "한글/abc\"\\ \u{0008}\u{000C}\n\r\t\u{0001}";
        let mut out = String::new();
        escape_json_str(&mut out, s);
        assert_eq!(out, "\"한글/abc\\\"\\\\ \\b\\f\\n\\r\\t\\u0001\"");
    }

    #[test]
    fn arbitrary_precision_and_round4() {
        let big: Value = serde_json::from_str("10000000000000000000000000").unwrap();
        assert_eq!(dumps_compact(&big), "10000000000000000000000000");

        let r0 = round4_or_zero(5, 0);
        assert_eq!(dumps_compact(&r0), "0");
        let r1 = round4_or_zero(10, 10);
        assert_eq!(dumps_compact(&r1), "1.0");
        let rf = round4_or_zero(9512, 10000);
        assert_eq!(dumps_compact(&rf), "0.9512");
    }

    #[test]
    fn atomic_writes_and_jsonl() {
        let dir = std::env::temp_dir().join(format!("klaw_json_fmt_{}", std::process::id()));
        let p1 = dir.join("a.json");
        write_json_indent(&p1, &json!({"k": "v"}), 1, false).unwrap();
        assert_eq!(fs::read_to_string(&p1).unwrap(), "{\n \"k\": \"v\"\n}");

        let p2 = dir.join("b.jsonl");
        write_jsonl(&p2, &[json!({"a": 1}), json!({"b": "가"})]).unwrap();
        assert_eq!(
            fs::read_to_string(&p2).unwrap(),
            "{\"a\": 1}\n{\"b\": \"가\"}\n"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}

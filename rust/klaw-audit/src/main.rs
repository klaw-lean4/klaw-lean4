//! `ksem/source_audit.py` 의 Rust 구현 (#180, #366).
//!
//! `klaw-audit --snap DIR --out DIR [--jobs N] [--semantic-scope S]...` 는
//! Python 없이 Rust 스캐너만으로 `source_audit.json` 을 생성한다.
//!
//! `klaw-audit scan FILE...` 은 파일마다 스캐너 판정만 JSONL 로 낸다.

mod json;
mod scan;

use json::J;
use rayon::prelude::*;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// 파일 하나의 결과: 파이썬 `_scan_xml` 의 (root_tag, elements, text_characters, error).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct FileRes {
    root: String,
    elements: u64,
    chars: u64,
    error: String,
}

fn decode_xml_text(data: &[u8]) -> Result<std::borrow::Cow<'_, str>, String> {
    if data.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return std::str::from_utf8(&data[3..])
            .map(std::borrow::Cow::Borrowed)
            .map_err(|e| format!("utf8: {e}"));
    }
    if data.starts_with(&[0xFE, 0xFF]) || data.starts_with(&[0xFF, 0xFE]) {
        let be = data[0] == 0xFE;
        let body = &data[2..];
        if body.len() % 2 != 0 {
            return Err("utf16: odd byte length".into());
        }
        let u16s = body
            .chunks_exact(2)
            .map(|c| if be { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) });
        let mut out = String::with_capacity(body.len());
        for r in char::decode_utf16(u16s) {
            out.push(r.map_err(|e| format!("utf16: {e}"))?);
        }
        return Ok(std::borrow::Cow::Owned(out));
    }
    std::str::from_utf8(data)
        .map(std::borrow::Cow::Borrowed)
        .map_err(|e| format!("utf8: {e}"))
}

fn count_roxml_dom(node: roxmltree::Node<'_, '_>, elements: &mut u64, chars: &mut u64) {
    *elements += 1;
    let mut seg_len = 0u64;
    let mut nonspace = false;
    for ch in node.children() {
        if ch.is_text() {
            if let Some(t) = ch.text() {
                for c in t.chars() {
                    seg_len += 1;
                    if !scan::py_isspace(c) {
                        nonspace = true;
                    }
                }
            }
        } else if ch.is_element() {
            if nonspace {
                *chars += seg_len;
            }
            seg_len = 0;
            nonspace = false;
            count_roxml_dom(ch, elements, chars);
        }
    }
    if nonspace {
        *chars += seg_len;
    }
}

fn audit_xml_bytes(data: &[u8]) -> FileRes {
    match scan::scan_bytes(data) {
        scan::Verdict::Valid { root, elements, chars } => {
            FileRes { root, elements, chars, error: String::new() }
        }
        scan::Verdict::Defer(reason) => {
            let text = match decode_xml_text(data) {
                Ok(t) => t,
                Err(e) => return FileRes { error: format!("xml-invalid: {reason} ({e})"), ..Default::default() },
            };
            let opts = roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() };
            match roxmltree::Document::parse_with_options(&text, opts) {
                Ok(doc) => {
                    let root_el = doc.root_element();
                    let root = match root_el.tag_name().namespace() {
                        Some(ns) if !ns.is_empty() => format!("{{{ns}}}{}", root_el.tag_name().name()),
                        _ => root_el.tag_name().name().to_string(),
                    };
                    let mut elements = 0u64;
                    let mut chars = 0u64;
                    count_roxml_dom(root_el, &mut elements, &mut chars);
                    FileRes { root, elements, chars, error: String::new() }
                }
                Err(e) => FileRes { error: format!("xml-invalid: {reason} ({e})"), ..Default::default() },
            }
        }
    }
}

fn die(msg: &str) -> ! {
    eprintln!("klaw-audit: {msg}");
    std::process::exit(2);
}

fn cpu_count() -> usize {
    // 파이썬 3.12 os.cpu_count() = sysconf(_SC_NPROCESSORS_ONLN)
    let n = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) };
    if n < 1 {
        1
    } else {
        n as usize
    }
}

fn is_file(p: &Path) -> bool {
    std::fs::metadata(p).map(|m| m.is_file()).unwrap_or(false)
}
fn is_dir(p: &Path) -> bool {
    std::fs::metadata(p).map(|m| m.is_dir()).unwrap_or(false)
}

/// 파이썬 `sorted(p for p in d.rglob("*.xml") if p.is_file())` (3.12).
/// Path.walk(follow_symlinks=False) 처럼 심볼릭 링크 디렉터리 안으로는 들어가지 않는다.
/// 정렬은 경로 조각 목록의 사전순(파이썬 `_parts_normcase`).
fn xml_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let name = e.file_name();
            let real_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
            if real_dir {
                stack.push(e.path());
            }
            if name.as_bytes().ends_with(b".xml") {
                let p = e.path();
                if is_file(&p) {
                    out.push(p);
                }
            }
        }
    }
    out.sort_by(|a, b| {
        let ka: Vec<&[u8]> = a.as_os_str().as_bytes().split(|&c| c == b'/').collect();
        let kb: Vec<&[u8]> = b.as_os_str().as_bytes().split(|&c| c == b'/').collect();
        ka.cmp(&kb)
    });
    out
}

/// 파이썬 `_line_count`: 보편 줄바꿈(\r, \r\n, \n)으로 줄을 센다.
fn line_count(p: &Path) -> u64 {
    if !is_file(p) {
        return 0;
    }
    let Ok(f) = std::fs::File::open(p) else { die(&format!("cannot open {}", p.display())) };
    let mut r = BufReader::with_capacity(1 << 20, f);
    let mut n = 0u64;
    let mut pending = false; // 마지막 줄바꿈 뒤에 글자가 있음
    let mut prev_cr = false;
    loop {
        let buf = match r.fill_buf() {
            Ok(b) => b,
            Err(e) => die(&format!("read {}: {e}", p.display())),
        };
        if buf.is_empty() {
            break;
        }
        for &b in buf {
            if b == b'\n' {
                if !prev_cr {
                    n += 1;
                }
                pending = false;
                prev_cr = false;
            } else if b == b'\r' {
                n += 1;
                pending = false;
                prev_cr = true;
            } else {
                pending = true;
                prev_cr = false;
            }
        }
        let l = buf.len();
        r.consume(l);
    }
    n + pending as u64
}

/// 파일들에 미리 읽기(posix_fadvise WILLNEED)를 건다. 결과에는 영향이 없다(커널 페이지 캐시만 채움).
fn advise(paths: &[&Path]) {
    use std::os::unix::io::AsRawFd;
    for p in paths {
        if let Ok(f) = std::fs::File::open(p) {
            unsafe {
                libc::posix_fadvise(f.as_raw_fd(), 0, 0, libc::POSIX_FADV_WILLNEED);
            }
        }
    }
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

fn path_str(p: &Path) -> String {
    match p.to_str() {
        Some(s) => s.to_string(),
        None => die(&format!("UTF-8 이 아닌 경로: {}", p.display())),
    }
}

/// 파일 스캔 집계.
fn summarize(paths: &[PathBuf], res: &[FileRes]) -> J {
    let mut roots: BTreeMap<String, u64> = BTreeMap::new();
    let (mut valid, mut invalid, mut elements, mut chars) = (0u64, 0u64, 0u64, 0u64);
    let mut errors = Vec::new();
    for (p, r) in paths.iter().zip(res) {
        elements += r.elements;
        chars += r.chars;
        if !r.error.is_empty() {
            invalid += 1;
            if errors.len() < 20 {
                errors.push(J::obj(vec![
                    ("file", J::Str(file_name(p))),
                    ("error", J::Str(r.error.clone())),
                ]));
            }
        } else {
            valid += 1;
            *roots.entry(r.root.clone()).or_insert(0) += 1;
        }
    }
    J::obj(vec![
        ("files", J::Int(paths.len() as i64)),
        ("xml_valid", J::Int(valid as i64)),
        ("xml_invalid", J::Int(invalid as i64)),
        (
            "root_tags",
            J::Obj(roots.into_iter().map(|(k, v)| (k, J::Int(v as i64))).collect()),
        ),
        ("elements", J::Int(elements as i64)),
        ("text_characters", J::Int(chars as i64)),
        ("error_examples", J::Arr(errors)),
    ])
}

fn cmd_scan(files: &[String]) {
    let out = std::io::stdout();
    let mut out = out.lock();
    for f in files {
        let line = match std::fs::read(f) {
            Err(e) => J::obj(vec![("file", J::Str(f.clone())), ("defer", J::Str(format!("io: {e}")))]),
            Ok(data) => match scan::scan_bytes(&data) {
                scan::Verdict::Valid { root, elements, chars } => J::obj(vec![
                    ("file", J::Str(f.clone())),
                    ("root", J::Str(root)),
                    ("elements", J::Int(elements as i64)),
                    ("chars", J::Int(chars as i64)),
                ]),
                scan::Verdict::Defer(why) => {
                    J::obj(vec![("file", J::Str(f.clone())), ("defer", J::Str(why.to_string()))])
                }
            },
        };
        writeln!(out, "{}", line.compact()).unwrap();
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(|s| s.as_str()) == Some("scan") {
        cmd_scan(&args[1..]);
        return;
    }
    let mut snap: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut jobs: i64 = cpu_count() as i64;
    let mut scope: Vec<String> = Vec::new();
    let mut prefetch: usize = 512;
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        let (k, inline) = match a.split_once('=') {
            Some((k, v)) if k.starts_with("--") => (k.to_string(), Some(v.to_string())),
            _ => (a.clone(), None),
        };
        let mut val = || inline.clone().or_else(|| it.next()).unwrap_or_else(|| die(&format!("{k} 값이 없습니다")));
        match k.as_str() {
            "--snap" => snap = Some(PathBuf::from(val())),
            "--out" => out = Some(PathBuf::from(val())),
            "--jobs" => jobs = val().trim().parse().unwrap_or_else(|_| die("--jobs 는 정수")),
            "--semantic-scope" => scope.push(val()),
            "--python" | "--ksem" => { let _ = val(); }
            "--prefetch" => prefetch = val().trim().parse().unwrap_or_else(|_| die("--prefetch 는 정수")),
            _ => die(&format!("알 수 없는 인자: {a}")),
        }
    }
    let snap = snap.unwrap_or_else(|| die("--snap 이 필요합니다"));
    let out = out.unwrap_or_else(|| die("--out 이 필요합니다"));

    let snapshot = match std::fs::canonicalize(&snap) {
        Ok(p) if p.is_dir() => p,
        _ => {
            eprintln!("FileNotFoundError: 스냅샷 디렉터리가 없습니다: {}", snap.display());
            std::process::exit(1);
        }
    };
    if jobs < 1 {
        eprintln!("ValueError: jobs는 1 이상이어야 합니다");
        std::process::exit(1);
    }
    let max_workers = (jobs as usize).min(cpu_count());
    rayon::ThreadPoolBuilder::new().num_threads(max_workers).build_global().unwrap();

    // 유형 디렉터리
    let mut categories: Vec<PathBuf> = std::fs::read_dir(&snapshot)
        .unwrap_or_else(|e| die(&format!("{e}")))
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            is_dir(p) && (is_file(&p.join("catalog.jsonl")) || is_dir(&p.join("body")) || is_dir(&p.join("list")))
        })
        .collect();
    categories.sort_by(|a, b| a.file_name().unwrap().as_bytes().cmp(b.file_name().unwrap().as_bytes()));

    // 모든 파일을 모아 한 번에 병렬로 읽는다. 파일 내용은 작업자 안에서만 쥐었다 놓는다.
    let lists: Vec<(Vec<PathBuf>, Vec<PathBuf>)> =
        categories.iter().map(|c| (xml_files(&c.join("body")), xml_files(&c.join("list")))).collect();
    let all: Vec<&Path> = lists
        .iter()
        .flat_map(|(b, l)| b.iter().chain(l.iter()))
        .map(|p| p.as_path())
        .collect();
    // 창 단위로 읽는다. 다음 창의 파일들은 별도 스레드가 posix_fadvise(WILLNEED)로 미리 읽기를 걸어 둔다.
    // 이 단계는 차가운 캐시에서 디스크 대기가 대부분이라, 작업자 수(CPU)와 따로 읽기 큐 깊이를 늘린다.
    let window = if prefetch > 0 { prefetch } else { all.len().max(1) };
    let mut verdicts: Vec<FileRes> = Vec::with_capacity(all.len());
    let chunks: Vec<&[&Path]> = all.chunks(window).collect();
    let mut pending: Option<std::thread::JoinHandle<()>> = None;
    if prefetch > 0 && !chunks.is_empty() {
        advise(chunks[0]);
    }
    for (ci, chunk) in chunks.iter().enumerate() {
        if let Some(h) = pending.take() {
            h.join().unwrap();
        }
        if prefetch > 0 {
            if let Some(next) = chunks.get(ci + 1) {
                let next: Vec<PathBuf> = next.iter().map(|p| p.to_path_buf()).collect();
                pending = Some(std::thread::spawn(move || {
                    let refs: Vec<&Path> = next.iter().map(|p| p.as_path()).collect();
                    advise(&refs);
                }));
            }
        }
        let part: Vec<FileRes> = chunk
            .par_iter()
            .with_min_len(8)
            .map(|p| match std::fs::read(p) {
                Err(e) => FileRes { error: format!("io: {e}"), ..Default::default() },
                Ok(data) => audit_xml_bytes(&data),
            })
            .collect();
        verdicts.extend(part);
    }
    if let Some(h) = pending.take() {
        h.join().unwrap();
    }
    let results = verdicts;
    let deferred = results.iter().filter(|r| !r.error.is_empty()).count();
    eprintln!("[klaw-audit] files={} invalid={}", all.len(), deferred);

    let mut cats: Vec<(String, J)> = Vec::new();
    let mut invalid_total = 0i64;
    let mut off = 0usize;
    for (c, (bf, lf)) in categories.iter().zip(&lists) {
        let name = c.file_name().unwrap().to_string_lossy().into_owned();
        let body = summarize(bf, &results[off..off + bf.len()]);
        off += bf.len();
        let listing = summarize(lf, &results[off..off + lf.len()]);
        off += lf.len();
        let catalog = line_count(&c.join("catalog.jsonl"));
        let unavailable = line_count(&c.join("unavailable.jsonl"));
        let body_missing = if name == "licbyl" {
            J::Null
        } else {
            J::Int((catalog as i64 - bf.len() as i64 - unavailable as i64).max(0))
        };
        invalid_total += body.get_int("xml_invalid") + listing.get_int("xml_invalid");
        let mode = if !bf.is_empty() {
            "body"
        } else if !lf.is_empty() {
            "list-only"
        } else {
            "no-xml"
        };
        cats.push((
            name,
            J::obj(vec![
                ("catalog_records", J::Int(catalog as i64)),
                ("manifest_records", J::Int(line_count(&c.join("manifest.jsonl")) as i64)),
                ("unavailable_records", J::Int(unavailable as i64)),
                ("body", body),
                ("list", listing),
                ("body_missing_records", body_missing),
                ("mode", J::Str(mode.to_string())),
            ]),
        ));
    }
    let ncat = cats.len();
    let result = J::obj(vec![
        ("snapshot", J::Str(path_str(&snapshot))),
        ("jobs", J::Int(max_workers as i64)),
        ("semantic_scope", J::Arr(scope.iter().map(|s| J::Str(s.clone())).collect())),
        ("category_count", J::Int(ncat as i64)),
        ("invalid_xml_files", J::Int(invalid_total)),
        ("categories", J::Obj(cats)),
    ]);

    std::fs::create_dir_all(&out).unwrap_or_else(|e| die(&format!("{e}")));
    let output = out.join("source_audit.json");
    let tmp = out.join("source_audit.json.tmp");
    let mut text = result.pretty();
    text.push('\n');
    std::fs::write(&tmp, text.as_bytes()).unwrap_or_else(|e| die(&format!("{e}")));
    std::fs::rename(&tmp, &output).unwrap_or_else(|e| die(&format!("{e}")));

    let stdout = std::io::stdout();
    let mut so = stdout.lock();
    if let J::Obj(cs) = &result.get("categories") {
        for (name, m) in cs {
            let body = m.get("body");
            let listing = m.get("list");
            writeln!(
                so,
                "[source-audit] {}: catalog={}, body XML={}/{}, list XML={}/{}, invalid={}",
                name,
                m.get_int("catalog_records"),
                body.get_int("xml_valid"),
                body.get_int("files"),
                listing.get_int("xml_valid"),
                listing.get_int("files"),
                body.get_int("xml_invalid") + listing.get_int("xml_invalid")
            )
            .unwrap();
            for coll in [body, listing] {
                if let J::Arr(errs) = coll.get("error_examples") {
                    for e in errs {
                        let (J::Str(f), J::Str(er)) = (e.get("file"), e.get("error")) else { unreachable!() };
                        writeln!(so, "[source-audit] XML 오류 {name}/{f}: {er}").unwrap();
                    }
                }
            }
            so.flush().unwrap();
        }
    }
    writeln!(so, "[source-audit] 유형 {ncat}개, 유효하지 않은 XML {invalid_total}개").unwrap();
    so.flush().unwrap();
    drop(so);
    std::process::exit(if invalid_total != 0 { 1 } else { 0 });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_accepts_valid_pi_doctype_namespace_and_rejects_broken_xml() {
        // 1) PI + DOCTYPE + namespace 가 있는 적법한 XML 은 Defer 되더라도 표준 파서 폴백으로 Valid 판정되어야 한다 (#497).
        let valid_pi_ns = r#"<?xml version="1.0" encoding="UTF-8"?>
<?xml-stylesheet type="text/xsl" href="law.xsl"?>
<!DOCTYPE 법령>
<ns:법령 xmlns:ns="https://law.go.kr/ns">
  <ns:기본정보><ns:법령명>시험법</ns:법령명></ns:기본정보>
</ns:법령>"#.as_bytes();
        assert!(matches!(scan::scan_bytes(valid_pi_ns), scan::Verdict::Defer(_)));
        let r = audit_xml_bytes(valid_pi_ns);
        assert!(r.error.is_empty(), "유효 XML 이 실패 처리됨: {:?}", r);
        assert_eq!(r.root, "{https://law.go.kr/ns}법령");
        assert_eq!(r.elements, 3);
        assert_eq!(r.chars, 3);

        // 2) 일반 부분집합 XML 과 폴백 집계(elements, chars) 동치 확인
        let simple = "<법령><조문>제1조<!--주석--> 본문</조문></법령>".as_bytes();
        let fast = audit_xml_bytes(simple);
        let with_pi = "<?mso-application progid=\"Word.Document\"?><법령><조문>제1조<!--주석--> 본문</조문></법령>".as_bytes();
        let fb = audit_xml_bytes(with_pi);
        assert!(fast.error.is_empty() && fb.error.is_empty());
        assert_eq!((fast.root, fast.elements, fast.chars), (fb.root, fb.elements, fb.chars));

        // 3) 실제 손상된 XML(닫는 태그 불일치·비허용 C0 제어문자)은 xml-invalid 를 반환해야 한다.
        let broken_tag = "<?pi x?><법령><조문>본문</법령>".as_bytes();
        let r_broken = audit_xml_bytes(broken_tag);
        assert!(r_broken.error.starts_with("xml-invalid:"), "{r_broken:?}");

        let bad_c0 = b"<doc>a\x02b</doc>";
        let r_c0 = audit_xml_bytes(bad_c0);
        assert!(r_c0.error.starts_with("xml-invalid:"), "{r_c0:?}");

        // 4) UTF-16 BOM(LE) + 한글 PI 문서도 재할당 없이 정확히 디코딩·집계되어야 한다.
        let mut utf16_le = vec![0xFFu8, 0xFEu8];
        for u in "<?pi x?><법령><조문>한글 본문</조문></법령>".encode_utf16() {
            utf16_le.extend_from_slice(&u.to_le_bytes());
        }
        let r_u16 = audit_xml_bytes(&utf16_le);
        assert!(r_u16.error.is_empty(), "{r_u16:?}");
        assert_eq!((r_u16.root.as_str(), r_u16.elements, r_u16.chars), ("법령", 2, 5));
    }
}

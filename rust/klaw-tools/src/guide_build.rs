//! 해설 문서(docs/guide) 언어별 PDF 빌더 (`scripts/guide_build.py` Rust 포팅, #366).
//!
//! - `klaw-tools guide-build [--root DIR] [--lang ko|en] [--out DIR] [--md-only] [--main-font ...]`

use crate::guide_check::{git, load_chapters, source_hash, Chapter, LANGS};
use regex::{Captures, Regex};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

const REPO_URL: &str = "https://github.com/klaw-lean4/klaw-lean4/blob/develop/";

struct LangText {
    title: &'static str,
    subtitle: &'static str,
    toc: &'static str,
    updated: &'static str,
    basis: &'static str,
    sources: &'static str,
    appendix: &'static str,
    chap_pre: &'static str,
    chap_suf: &'static str,
    built: &'static str,
}

fn lang_text(lang: &str) -> LangText {
    if lang == "ko" {
        LangText {
            title: "klaw-lean4 해설서",
            subtitle: "법·논리·Lean을 처음 보는 사람을 위한 대한민국 법령 컴파일러 안내",
            toc: "차례",
            updated: "갱신",
            basis: "기준 커밋",
            sources: "설명하는 소스",
            appendix: "부록: 문서 갱신 기록",
            chap_pre: "제",
            chap_suf: "장",
            built: "만든 날",
        }
    } else {
        LangText {
            title: "The klaw-lean4 Guide",
            subtitle: "A deterministic compiler for Korean statutes, explained for readers new to law, logic, and Lean",
            toc: "Contents",
            updated: "Updated",
            basis: "Basis commit",
            sources: "Sources described",
            appendix: "Appendix: Document Change Log",
            chap_pre: "Chapter ",
            chap_suf: "",
            built: "Built",
        }
    }
}

struct Fonts {
    main: String,
    bold: String,
    mono: String,
    hanmono: String,
    hanscale: String,
    sym: String,
}

fn default_fonts() -> Fonts {
    let (main, bold, mono, hanmono, hanscale, sym) = if cfg!(target_os = "windows") {
        (
            "Malgun Gothic",
            "Malgun Gothic Bold",
            "Consolas",
            "GulimChe",
            "0.968",
            "Segoe UI Symbol",
        )
    } else if cfg!(target_os = "macos") {
        (
            "Apple SD Gothic Neo",
            "Apple SD Gothic Neo Bold",
            "Menlo",
            "Apple SD Gothic Neo",
            "0.88",
            "Apple Symbols",
        )
    } else {
        (
            "Noto Sans CJK KR",
            "Noto Sans CJK KR Bold",
            "DejaVu Sans Mono",
            "Noto Sans Mono CJK KR",
            "0.88",
            "DejaVu Sans",
        )
    };
    let env_or = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.to_string());
    Fonts {
        main: env_or("GUIDE_MAIN_FONT", main),
        bold: env_or("GUIDE_BOLD_FONT", bold),
        mono: env_or("GUIDE_MONO_FONT", mono),
        hanmono: env_or("GUIDE_HANMONO_FONT", hanmono),
        hanscale: env_or("GUIDE_HANMONO_SCALE", hanscale),
        sym: env_or("GUIDE_SYM_FONT", sym),
    }
}

fn absolutize(path: &Path) -> std::io::Result<PathBuf> {
    std::path::absolute(path)
}

static TMP_PDF_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn temp_pdf_path(out_dir: &Path, lang: &str) -> PathBuf {
    let seq = TMP_PDF_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    out_dir.join(format!(
        ".tmp-{}-{seq}-{nanos}-klaw-guide-{lang}.pdf",
        std::process::id()
    ))
}

/// 예측 불가능한 고유 임시 PDF 경로를 O_CREAT|O_EXCL 로 배타 생성해 dangling symlink 추적을 차단한다 (#630).
fn prepare_temp_pdf(out_dir: &Path, lang: &str) -> Result<PathBuf, String> {
    for _ in 0..16 {
        let p = temp_pdf_path(out_dir, lang);
        match fs::OpenOptions::new().write(true).create_new(true).open(&p) {
            Ok(_) => return Ok(p),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("임시 PDF 생성 실패 ({}): {e}", p.display())),
        }
    }
    Err("고유 임시 PDF 경로를 확보하지 못함".into())
}

pub(crate) fn verify_pdf_output(pdf: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(pdf)
        .map_err(|e| format!("PDF 출력이 생성되지 않음 ({}): {e}", pdf.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!("PDF 출력이 심볼릭 링크임: {}", pdf.display()));
    }
    if !meta.file_type().is_file() || meta.len() < 5 {
        return Err(format!("PDF 출력이 너무 작거나 비어 있음: {}", pdf.display()));
    }
    let mut header = [0u8; 5];
    let mut file = fs::File::open(pdf)
        .map_err(|e| format!("PDF 출력을 열지 못함 ({}): {e}", pdf.display()))?;
    use std::io::Read;
    file.read_exact(&mut header)
        .map_err(|e| format!("PDF 출력 헤더를 읽지 못함 ({}): {e}", pdf.display()))?;
    if &header != b"%PDF-" {
        return Err(format!("PDF 출력 헤더가 올바르지 않음: {}", pdf.display()));
    }
    Ok(())
}

fn which_exists(bin: &str) -> bool {
    Command::new("which")
        .arg(bin)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn normalize_rel(base: &str, target: &str) -> String {
    let joined = Path::new(base).join(target);
    let mut stack: Vec<String> = Vec::new();
    for comp in joined.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if stack.last().map(|s| s != "..").unwrap_or(false) {
                    stack.pop();
                } else {
                    stack.push("..".into());
                }
            }
            Component::Normal(s) => stack.push(s.to_string_lossy().into_owned()),
            _ => {}
        }
    }
    stack.join("/")
}

fn rewrite_links(body: &str, ids: &HashSet<String>, lang: &str) -> String {
    let re = Regex::new(r"(!?)\[([^\]]+)\]\(([^)\s]+)\)").unwrap();
    let scheme_re = Regex::new(r"^[a-z]+://|^#|^mailto:").unwrap();
    let file_re = Regex::new(r"^(\d{2})-([a-z0-9-]+)\.md$").unwrap();
    let base = format!("docs/guide/{lang}");

    re.replace_all(body, |caps: &Captures| {
        if &caps[1] == "!" {
            return caps[0].to_string();
        }
        let text = &caps[2];
        let target = &caps[3];
        if scheme_re.is_match(target) {
            return caps[0].to_string();
        }
        let (path, frag) = match target.split_once('#') {
            Some((p, f)) => (p, Some(f)),
            None => (target, None),
        };
        let basename = Path::new(path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if let Some(fc) = file_re.captures(basename) {
            if ids.contains(&fc[2]) && (!path.contains('/') || path.starts_with("../")) {
                return format!("[{text}](#chap-{})", &fc[2]);
            }
        }
        let norm = normalize_rel(&base, path);
        if norm.starts_with("..") {
            return caps[0].to_string();
        }
        let frag_part = frag.map(|f| format!("#{f}")).unwrap_or_default();
        format!("[{text}]({REPO_URL}{norm}{frag_part})")
    })
    .into_owned()
}

fn chapter_md(c: &Chapter, lang: &str, ids: &HashSet<String>) -> String {
    let t = lang_text(lang);
    let body = rewrite_links(&c.body, ids, lang);
    let mut lines: Vec<String> = body.lines().map(String::from).collect();
    for i in 0..lines.len() {
        if lines[i].starts_with("# ") {
            let unnum = if c.order == 0 || c.order >= 90 {
                " .unnumbered"
            } else {
                ""
            };
            lines[i] = format!("{} {{#chap-{}{unnum}}}", lines[i], c.id);
            let srcs = c
                .sources
                .iter()
                .map(|s| format!("`{s}`"))
                .collect::<Vec<_>>()
                .join(", ");
            let stamp = format!(
                "> {} {} · {} `{}`  \n> {}: {srcs}",
                t.updated, c.updated, t.basis, c.basis_commit, t.sources
            );
            lines.insert(i + 1, String::new());
            lines.insert(i + 2, stamp);
            lines.insert(i + 3, String::new());
            break;
        }
    }
    lines.join("\n")
}

fn changelog_md(root: &Path, lang: &str) -> String {
    let p = root.join("docs/guide/CHANGELOG.md");
    let Ok(text) = fs::read_to_string(&p) else {
        return String::new();
    };
    let mut out = Vec::new();
    for ln in text.lines() {
        if ln.starts_with("# ") {
            continue;
        }
        if ln.starts_with('#') {
            out.push(format!("#{ln}"));
        } else {
            out.push(ln.to_string());
        }
    }
    format!(
        "# {} {{#chap-changelog .unnumbered}}\n\n{}\n",
        lang_text(lang).appendix,
        out.join("\n").trim()
    )
}

fn assemble(root: &Path, lang: &str, chapters: &[Chapter]) -> String {
    let ids: HashSet<String> = chapters.iter().map(|c| c.id.clone()).collect();
    let mut sorted: Vec<&Chapter> = chapters.iter().collect();
    sorted.sort_by_key(|c| c.order);
    let mut parts: Vec<String> = sorted
        .into_iter()
        .map(|c| chapter_md(c, lang, &ids))
        .collect();
    parts.push(changelog_md(root, lang));
    parts.join("\n\n")
}

fn today_iso() -> String {
    Command::new("date")
        .arg("+%Y-%m-%d")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "1970-01-01".into())
}

fn write_stubs(td: &Path) -> Vec<&'static str> {
    let mut out = Vec::new();
    let found = Command::new("kpsewhich")
        .arg("caption.sty")
        .output()
        .ok()
        .map(|o| !String::from_utf8_lossy(&o.stdout).trim().is_empty())
        .unwrap_or(false);
    if !found {
        let _ = fs::write(
            td.join("caption.sty"),
            "\\ProvidesPackage{caption}[2000/01/01 guide stub]\n\\newcommand{\\captionsetup}[2][]{}\n",
        );
        out.push("caption");
    }
    out
}

fn write_manifest_entry(
    out_dir: &Path,
    lang: &str,
    src_hash: &str,
    chapters_len: usize,
    built: &str,
    basis: &str,
) -> Result<(), String> {
    let man_path = out_dir.join("manifest.json");
    let mut man: Map<String, Value> = fs::read_to_string(&man_path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    man.insert(
        lang.to_string(),
        json!({
            "pdf": format!("klaw-guide-{lang}.pdf"),
            "source_sha256": src_hash,
            "chapters": chapters_len,
            "built": built,
            "head": basis,
        }),
    );
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(&Value::Object(man)).unwrap()
    );
    fs::write(&man_path, text).map_err(|e| format!("manifest.json 쓰기 실패: {e}"))
}

fn build_one(root: &Path, lang: &str, fonts: &Fonts, out_dir: &Path, md_only: bool) -> i32 {
    // pandoc 실행 도중 원문이 바뀌어도 빌드한 입력 기준 해시만 manifest 에 기록되도록 읽기 전에 스냅샷한다 (#630).
    let src_hash = match source_hash(root, lang) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("FAIL: {e}");
            return 1;
        }
    };
    let (chapters, errors) = load_chapters(root);
    let lang_errors: Vec<&String> = errors
        .iter()
        .filter(|e| e.starts_with(&format!("docs/guide/{lang}/")) || e.starts_with(&format!("{lang}/")))
        .collect();
    if !lang_errors.is_empty() {
        for e in lang_errors {
            eprintln!("FAIL: {e}");
        }
        return 1;
    }
    let chs = chapters.get(lang).cloned().unwrap_or_default();
    let basis = git(root, &["rev-parse", "--short=12", "HEAD"]).unwrap_or_else(|| "unknown".into());
    let built = today_iso();
    let md = assemble(root, lang, &chs);
    let unchanged = match source_hash(root, lang) {
        Ok(h) => h == src_hash,
        Err(e) => {
            eprintln!("FAIL: {e}");
            return 1;
        }
    };
    if !unchanged {
        eprintln!("빌드 입력을 읽는 동안 docs/guide/{lang}/ 원문이 변경되었습니다.");
        return 1;
    }
    if let Err(e) = fs::create_dir_all(out_dir) {
        eprintln!("출력 디렉터리 생성 실패: {e}");
        return 1;
    }
    if md_only {
        let p = out_dir.join(format!("klaw-guide-{lang}.md"));
        if let Err(e) = fs::write(&p, &md) {
            eprintln!("마크다운 쓰기 실패: {e}");
            return 1;
        }
        println!("wrote {}", p.display());
        return 0;
    }
    if !which_exists("pandoc") {
        eprintln!("pandoc 을 찾을 수 없습니다.");
        return 1;
    }
    if !which_exists("xelatex") {
        eprintln!("xelatex 을 찾을 수 없습니다 (TeX Live, MiKTeX 또는 TinyTeX 필요).");
        return 1;
    }

    let t = lang_text(lang);
    let hyphen = if lang == "ko" {
        "\\lefthyphenmin=62\\relax\\sloppy"
    } else {
        "\\relax"
    };
    let pre_tex = format!(
        "\\newcommand{{\\guidemain}}{{{}}}\n\
         \\newcommand{{\\guidebold}}{{{}}}\n\
         \\newcommand{{\\guidemono}}{{{}}}\n\
         \\newcommand{{\\guidehanmonofont}}{{{}}}\n\
         \\newcommand{{\\guidehanscale}}{{{}}}\n\
         \\newcommand{{\\guidesym}}{{{}}}\n\
         \\newcommand{{\\guidechapprefix}}{{{}}}\n\
         \\newcommand{{\\guidechapsuffix}}{{{}}}\n\
         \\newcommand{{\\guidehyphenation}}{{{hyphen}}}\n",
        fonts.main,
        fonts.bold,
        fonts.mono,
        fonts.hanmono,
        fonts.hanscale,
        fonts.sym,
        t.chap_pre,
        t.chap_suf
    );
    let meta = json!({
        "title": t.title,
        "subtitle": t.subtitle,
        "date": format!("{} {built} · {} {basis}", t.built, t.basis),
        "toc-title": t.toc,
        "documentclass": "report",
        "papersize": "a4",
        "fontsize": "10.5pt",
        "geometry": ["margin=22mm", "headheight=14pt"],
        "colorlinks": true,
        "linkcolor": "blue!50!black",
        "urlcolor": "blue!50!black",
    });

    let td = std::env::temp_dir().join(format!("klaw_guide_{}_{lang}", std::process::id()));
    let _ = fs::remove_dir_all(&td);
    if let Err(e) = fs::create_dir_all(&td) {
        eprintln!("임시 디렉터리 생성 실패: {e}");
        return 1;
    }

    let src = td.join("book.md");
    let pre = td.join("pre.tex");
    let metafile = td.join("meta.json");
    if let Err(e) = fs::write(&src, &md)
        .and_then(|()| fs::write(&pre, &pre_tex))
        .and_then(|()| fs::write(&metafile, serde_json::to_string(&meta).unwrap()))
    {
        eprintln!("임시 빌드 파일 쓰기 실패: {e}");
        let _ = fs::remove_dir_all(&td);
        return 1;
    }

    let pdf = out_dir.join(format!("klaw-guide-{lang}.pdf"));
    let tmp_pdf = match prepare_temp_pdf(out_dir, lang) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            let _ = fs::remove_dir_all(&td);
            return 1;
        }
    };
    let guide_tools = root.join("docs/guide/tools");
    let stubs = write_stubs(&td);
    let mut cmd = Command::new("pandoc");
    cmd.current_dir(&td)
        .arg(&src)
        .arg("-o")
        .arg(&tmp_pdf)
        .args(["-f", "markdown-tex_math_dollars-raw_tex-implicit_figures-smart"])
        .arg("--metadata-file")
        .arg(&metafile)
        .args([
            "--pdf-engine=xelatex",
            "--toc",
            "--toc-depth=2",
            "--number-sections",
            "--top-level-division=chapter",
            "-V",
            "secnumdepth=0",
        ])
        .arg("-H")
        .arg(&pre)
        .arg("-H")
        .arg(guide_tools.join("header.tex"))
        .arg("--lua-filter")
        .arg(guide_tools.join("codeblock.lua"));
    if !stubs.is_empty() {
        let cur = std::env::var("TEXINPUTS").unwrap_or_default();
        cmd.env("TEXINPUTS", format!("{}:{cur}", td.display()));
        println!("대신 쓰는 최소 패키지: {}", stubs.join(", "));
    }
    println!("pandoc → {}", pdf.display());
    let status = cmd.status();
    let _ = fs::remove_dir_all(&td);
    match status {
        Ok(s) if s.success() => {}
        Ok(s) => {
            let _ = fs::remove_file(&tmp_pdf);
            return s.code().unwrap_or(1);
        }
        Err(e) => {
            eprintln!("pandoc 실행 실패: {e}");
            let _ = fs::remove_file(&tmp_pdf);
            return 1;
        }
    }
    if let Err(e) = verify_pdf_output(&tmp_pdf) {
        eprintln!("{e}");
        let _ = fs::remove_file(&tmp_pdf);
        return 1;
    }
    if let Err(e) = fs::rename(&tmp_pdf, &pdf) {
        eprintln!("PDF 출력 이동 실패: {e}");
        let _ = fs::remove_file(&tmp_pdf);
        return 1;
    }

    if let Err(e) = write_manifest_entry(out_dir, lang, &src_hash, chs.len(), &built, &basis) {
        eprintln!("{e}");
        return 1;
    }
    0
}

pub fn run(args: &[String]) -> i32 {
    let mut root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut langs: Vec<String> = Vec::new();
    let mut out_dir: Option<PathBuf> = None;
    let mut md_only = false;
    let mut fonts = default_fonts();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--root" => {
                i += 1;
                if let Some(s) = args.get(i) {
                    root = PathBuf::from(s);
                }
            }
            "--lang" => {
                i += 1;
                if let Some(s) = args.get(i) {
                    langs.push(s.clone());
                }
            }
            "--out" => {
                i += 1;
                if let Some(s) = args.get(i) {
                    out_dir = Some(PathBuf::from(s));
                }
            }
            "--md-only" => md_only = true,
            "--main-font" => {
                i += 1;
                if let Some(s) = args.get(i) {
                    fonts.main = s.clone();
                }
            }
            "--bold-font" => {
                i += 1;
                if let Some(s) = args.get(i) {
                    fonts.bold = s.clone();
                }
            }
            "--mono-font" => {
                i += 1;
                if let Some(s) = args.get(i) {
                    fonts.mono = s.clone();
                }
            }
            "--hanmono-font" => {
                i += 1;
                if let Some(s) = args.get(i) {
                    fonts.hanmono = s.clone();
                }
            }
            "--sym-font" => {
                i += 1;
                if let Some(s) = args.get(i) {
                    fonts.sym = s.clone();
                }
            }
            "-h" | "--help" => {
                eprintln!(
                    "usage: klaw-tools guide-build [--root DIR] [--lang ko|en] [--out DIR] [--md-only] [--*-font NAME]"
                );
                return 0;
            }
            other => {
                eprintln!("알 수 없는 인자: {other}");
                return 2;
            }
        }
        i += 1;
    }

    let root = match absolutize(&root) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("루트 경로 정규화 실패: {e}");
            return 1;
        }
    };
    let out = match absolutize(&out_dir.unwrap_or_else(|| root.join("docs/guide/pdf"))) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("출력 경로 정규화 실패: {e}");
            return 1;
        }
    };
    let target_langs: Vec<&str> = if langs.is_empty() {
        LANGS.to_vec()
    } else {
        langs.iter().map(String::as_str).collect()
    };
    let mut rc = 0;
    for lang in target_langs {
        if lang != "ko" && lang != "en" {
            eprintln!("지원하지 않는 언어: {lang}");
            return 2;
        }
        rc |= build_one(&root, lang, &fonts, &out, md_only);
    }
    rc
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absolutize_makes_relative_out_path_absolute() {
        let cwd = std::env::current_dir().unwrap();
        let out = absolutize(Path::new(".")).unwrap();
        assert!(out.is_absolute());
        assert_eq!(out, cwd);
        let nested = absolutize(Path::new("relative/out")).unwrap();
        assert_eq!(nested, cwd.join("relative/out"));
    }

    #[test]
    fn verify_pdf_output_rejects_missing_and_empty_files() {
        let dir = std::env::temp_dir().join(format!("klaw_guide_pdf_verify_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let pdf = dir.join("klaw-guide-en.pdf");
        assert!(verify_pdf_output(&pdf).is_err());
        fs::write(&pdf, "").unwrap();
        assert!(verify_pdf_output(&pdf).is_err());
        fs::write(&pdf, "not a pdf\n").unwrap();
        assert!(verify_pdf_output(&pdf).is_err());
        fs::write(&pdf, "1234").unwrap();
        assert!(verify_pdf_output(&pdf).is_err());
        fs::write(&pdf, "%PDF-fake\n").unwrap();
        assert!(verify_pdf_output(&pdf).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn temp_pdf_path_keeps_pdf_extension_for_pandoc() {
        let tmp1 = temp_pdf_path(Path::new("/tmp/out"), "ko");
        let tmp2 = temp_pdf_path(Path::new("/tmp/out"), "ko");
        assert_ne!(tmp1, tmp2, "임시 PDF 경로는 호출마다 고유해야 함");
        assert_eq!(tmp1.extension().and_then(|s| s.to_str()), Some("pdf"));
        assert!(tmp1
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|name| name.starts_with('.')));
    }

    #[cfg(unix)]
    #[test]
    fn verify_pdf_output_rejects_symlinks_and_prepare_temp_pdf_creates_regular_file() {
        use std::os::unix::fs::symlink;
        let dir = std::env::temp_dir().join(format!("klaw_guide_symlink_630_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let target = dir.join("real.pdf");
        fs::write(&target, b"%PDF-1.7\nok\n").unwrap();
        let link = dir.join("link.pdf");
        symlink(&target, &link).unwrap();
        assert!(verify_pdf_output(&link).is_err(), "심볼릭 링크 PDF 는 거부되어야 함");

        let dangling = dir.join("dangling.pdf");
        symlink(dir.join("outside.pdf"), &dangling).unwrap();
        assert!(verify_pdf_output(&dangling).is_err());

        let tmp = prepare_temp_pdf(&dir, "ko").unwrap();
        let meta = fs::symlink_metadata(&tmp).unwrap();
        assert!(!meta.file_type().is_symlink() && meta.file_type().is_file());

        // manifest 에는 빌드 전 스냅샷 해시가 기록되어 빌드 중 원문 수정 시 stale 로 탐지된다 (#630)
        write_manifest_entry(&dir, "ko", "before_hash", 1, "2026-12-17", "deadbeef").unwrap();
        let man: Value = serde_json::from_str(&fs::read_to_string(dir.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(man["ko"]["source_sha256"].as_str(), Some("before_hash"));

        let _ = fs::remove_dir_all(&dir);
    }
}

//! 해설 문서(docs/guide) 언어별 PDF 빌더 (`scripts/guide_build.py` Rust 포팅, #366).
//!
//! - `klaw-tools guide-build [--root DIR] [--lang ko|en] [--out DIR] [--md-only] [--main-font ...]`
//!
//! #722 에서 링크·제목·CHANGELOG 변환을 마크다운 구조를 아는 스캐너로 바꾸고, 인자 해석·도구
//! 확인·manifest 쓰기에서 침묵 통과를 닫았다. 고른 길과 버린 길은 PR 본문 참고.

use crate::guide_check::{git, load_chapters, source_hash, Chapter, LANGS};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

const REPO_URL: &str = "https://github.com/klaw-lean4/klaw-lean4/blob/develop/";
/// 사용법 오류(값 없는 옵션·지원하지 않는 언어·쓸 수 없는 글꼴 값)의 종료 코드.
const EXIT_USAGE: i32 = 2;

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

/// 명령줄 글꼴 인자(#903). 환경 변수보다 먼저 적용해 인자가 있으면 환경 변수는 읽지 않는다.
#[derive(Default)]
struct FontOverrides {
    main: Option<String>,
    bold: Option<String>,
    mono: Option<String>,
    hanmono: Option<String>,
    sym: Option<String>,
}

/// 플랫폼 기본 글꼴. 환경 변수를 읽지 않는다(#903 `--md-only` 는 글꼴을 쓰지 않으므로 검증하지 않는다).
fn platform_defaults() -> Fonts {
    if cfg!(target_os = "windows") {
        Fonts {
            main: "Malgun Gothic".into(),
            bold: "Malgun Gothic Bold".into(),
            mono: "Consolas".into(),
            hanmono: "GulimChe".into(),
            hanscale: "0.968".into(),
            sym: "Segoe UI Symbol".into(),
        }
    } else if cfg!(target_os = "macos") {
        Fonts {
            main: "Apple SD Gothic Neo".into(),
            bold: "Apple SD Gothic Neo Bold".into(),
            mono: "Menlo".into(),
            hanmono: "Apple SD Gothic Neo".into(),
            hanscale: "0.88".into(),
            sym: "Apple Symbols".into(),
        }
    } else {
        Fonts {
            main: "Noto Sans CJK KR".into(),
            bold: "Noto Sans CJK KR Bold".into(),
            mono: "DejaVu Sans Mono".into(),
            hanmono: "Noto Sans Mono CJK KR".into(),
            hanscale: "0.88".into(),
            sym: "DejaVu Sans".into(),
        }
    }
}

/// 최종 글꼴을 정한다(#903): 명령줄 인자 → 환경 변수 → 플랫폼 기본값 순서.
/// 인자가 있는 글꼴은 빈·비UTF-8 환경 변수가 있어도 오류가 나지 않는다.
fn resolve_fonts<F: Fn(&str) -> Result<Option<String>, String>>(
    ov: &FontOverrides,
    env_lookup: F,
) -> Result<Fonts, String> {
    let d = platform_defaults();
    let pick = |cli: &Option<String>, key: &str, default: &str| -> Result<String, String> {
        if let Some(v) = cli {
            return Ok(v.clone());
        }
        match env_lookup(key)? {
            Some(raw) => font_value(&raw, key),
            None => Ok(default.to_string()),
        }
    };
    let hanscale = match env_lookup("GUIDE_HANMONO_SCALE")? {
        Some(raw) => scale_value(&raw, "GUIDE_HANMONO_SCALE")?,
        None => d.hanscale.clone(),
    };
    Ok(Fonts {
        main: pick(&ov.main, "GUIDE_MAIN_FONT", &d.main)?,
        bold: pick(&ov.bold, "GUIDE_BOLD_FONT", &d.bold)?,
        mono: pick(&ov.mono, "GUIDE_MONO_FONT", &d.mono)?,
        hanmono: pick(&ov.hanmono, "GUIDE_HANMONO_FONT", &d.hanmono)?,
        hanscale,
        sym: pick(&ov.sym, "GUIDE_SYM_FONT", &d.sym)?,
    })
}

/// 글꼴 이름은 TeX 머리말 `\newcommand` 인자로 그대로 들어간다.
/// 중괄호·역슬래시·주석·매크로 문자와 제어문자가 있으면 머리말이 깨지거나 다른 명령이 실행되므로 거부한다 (#722).
fn font_value(raw: &str, source: &str) -> Result<String, String> {
    let v = raw.trim();
    if v.is_empty() {
        return Err(format!("{source} 값이 비어 있습니다"));
    }
    if let Some(c) = v
        .chars()
        .find(|c| matches!(c, '{' | '}' | '\\' | '%' | '#' | '$' | '&' | '_' | '^' | '~') || c.is_control())
    {
        return Err(format!("{source} 값에 TeX 머리말에서 쓸 수 없는 글자 {c:?} 가 있습니다: {v:?}"));
    }
    Ok(v.to_string())
}

/// 한글 고정폭 배율은 `\newcommand{\guidehanscale}{…}` 로 들어가는 수다 (#722).
fn scale_value(raw: &str, source: &str) -> Result<String, String> {
    let v = raw.trim();
    match v.parse::<f64>() {
        Ok(n) if n.is_finite() && n > 0.0 => Ok(v.to_string()),
        _ => Err(format!("{source} 는 0보다 큰 수여야 합니다: {raw:?}")),
    }
}

fn absolutize(path: &Path) -> std::io::Result<PathBuf> {
    std::path::absolute(path)
}

static TMP_PDF_SEQ: AtomicU64 = AtomicU64::new(0);

fn epoch_nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

fn temp_pdf_path(out_dir: &Path, lang: &str) -> PathBuf {
    let seq = TMP_PDF_SEQ.fetch_add(1, Ordering::Relaxed);
    out_dir.join(format!(
        ".tmp-{}-{seq}-{}-klaw-guide-{lang}.pdf",
        std::process::id(),
        epoch_nanos()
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

/// PATH 목록 구분자. TeX 의 `TEXINPUTS` 와 pandoc 의 `--resource-path` 가 같은 규칙을 쓴다 (#722).
fn path_list_sep() -> char {
    if cfg!(windows) {
        ';'
    } else {
        ':'
    }
}

fn is_executable(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Windows 에는 `which` 가 없고 `where` 는 외부 명령이다. 외부 명령 없이 PATH 를 직접 훑는다 (#722).
fn executable_candidates(name: &str) -> Vec<String> {
    let mut out = vec![name.to_string()];
    if cfg!(windows) {
        let exts = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        for ext in exts.split(';').filter(|e| !e.is_empty()) {
            out.push(format!("{name}{ext}"));
        }
    }
    out
}

fn find_in_path(name: &str, path_var: Option<&OsStr>) -> Option<PathBuf> {
    let path_var = path_var?;
    for dir in std::env::split_paths(path_var) {
        for cand in executable_candidates(name) {
            let p = if dir.as_os_str().is_empty() {
                PathBuf::from(&cand)
            } else {
                dir.join(&cand)
            };
            if is_executable(&p) {
                // PATH 에 상대 경로(`.`)가 있으면 pandoc 은 임시 작업 디렉터리 기준으로 찾게 된다.
                // 호출부가 current_dir 을 바꾸므로 여기서 절대 경로로 만들어 준다 (#722).
                if let Ok(abs) = absolutize(&p) {
                    return Some(abs);
                }
            }
        }
    }
    None
}

fn which_exists(name: &str) -> bool {
    find_in_path(name, std::env::var_os("PATH").as_deref()).is_some()
}

/// 만든 날은 `date` 외부 명령 대신 로컬 시간에서 구한다 (#722).
fn today_iso() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

// ---------------------------------------------------------------------------
// 마크다운 스캐너 (펜스·인라인 코드 보호, 제목/꺾쇠 링크, 스킴 판정)
// ---------------------------------------------------------------------------

fn fence_open_delim(line: &str) -> Option<(char, usize)> {
    let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
    if leading_spaces > 3 {
        return None;
    }
    let rest = &line[leading_spaces..];
    let ch = rest.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let count = rest.chars().take_while(|&c| c == ch).count();
    if count < 3 {
        return None;
    }
    // CommonMark: 백틱 코드 펜스의 info string 에는 백틱이 올 수 없다.
    if ch == '`' && rest[count..].contains('`') {
        return None;
    }
    Some((ch, count))
}

fn is_fence_close(line: &str, fch: char, fcnt: usize) -> bool {
    let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
    if leading_spaces > 3 {
        return false;
    }
    let trimmed = line[leading_spaces..].trim_end();
    let count = trimmed.chars().take_while(|&c| c == fch).count();
    count >= fcnt && count == trimmed.len()
}

/// ATX 제목이면 (단계, `#` 뒤 나머지) 를 돌려준다. `#hashtag`·`#######` 는 제목이 아니다 (#722).
fn atx_heading(line: &str) -> Option<(usize, &str)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let level = rest.bytes().take_while(|&b| b == b'#').count();
    if level == 0 || level > 6 {
        return None;
    }
    let after = &rest[level..];
    if !(after.is_empty() || after.starts_with(' ') || after.starts_with('\t')) {
        return None;
    }
    Some((level, after))
}

fn has_uri_scheme(target: &str) -> bool {
    let Some((scheme, _)) = target.split_once(':') else {
        return false;
    };
    let mut chars = scheme.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

fn find_closing_backticks(s: &str, mut i: usize, tick_len: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            if i - start == tick_len {
                return Some(i);
            }
        } else {
            i += 1;
        }
    }
    None
}

/// `bytes[i]` 가 역슬래시이고 다음 바이트가 ASCII 문장 부호일 때만 이스케이프 두 바이트로 본다 (#722).
fn is_escaped_punct(bytes: &[u8], i: usize) -> bool {
    bytes.get(i) == Some(&b'\\') && bytes.get(i + 1).is_some_and(|b| b.is_ascii_punctuation())
}

/// `[label](target "title")` / `![alt](<target> 'title')` 를 선형 스캔한다.
/// 반환: `(끝 바이트 인덱스, label, target, title_with_leading_ws)`.
fn parse_inline_link(s: &str, bracket_open: usize) -> Option<(usize, &str, String, &str)> {
    let bytes = s.as_bytes();
    if bytes.get(bracket_open) != Some(&b'[') {
        return None;
    }
    let mut i = bracket_open + 1;
    let mut depth = 1usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                // CommonMark: 역슬래시는 ASCII 문장 부호만 이스케이프한다.
                // 그 밖의 문자에서 2바이트를 건너뛰면 다중 바이트 문자 중간을 가리켜 패닉이 난다 (#722).
                i += if is_escaped_punct(bytes, i) { 2 } else { 1 };
            }
            b'`' => {
                let tick_start = i;
                while i < bytes.len() && bytes[i] == b'`' {
                    i += 1;
                }
                let tick_len = i - tick_start;
                if let Some(close) = find_closing_backticks(s, i, tick_len) {
                    i = close;
                }
            }
            b'[' => {
                depth += 1;
                i += 1;
            }
            b']' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    if depth != 0 || i >= bytes.len() || bytes.get(i + 1) != Some(&b'(') {
        return None;
    }
    let label = &s[bracket_open + 1..i];
    let mut j = i + 2;
    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
        j += 1;
    }
    if j >= bytes.len() {
        return None;
    }
    let target = if bytes[j] == b'<' {
        j += 1;
        let mut t = String::new();
        let mut closed = false;
        while j < bytes.len() {
            match bytes[j] {
                b'\\' if is_escaped_punct(bytes, j) => {
                    t.push(bytes[j + 1] as char);
                    j += 2;
                }
                b'>' => {
                    j += 1;
                    closed = true;
                    break;
                }
                b'\n' | b'\r' | b'<' => return None,
                _ => {
                    let ch = s[j..].chars().next()?;
                    t.push(ch);
                    j += ch.len_utf8();
                }
            }
        }
        if !closed {
            return None;
        }
        t
    } else {
        let start = j;
        let mut paren_depth = 0usize;
        while j < bytes.len() {
            match bytes[j] {
                b'\\' if is_escaped_punct(bytes, j) => j += 2,
                b'(' => {
                    paren_depth += 1;
                    j += 1;
                }
                b')' => {
                    if paren_depth == 0 {
                        break;
                    }
                    paren_depth -= 1;
                    j += 1;
                }
                b if b.is_ascii_whitespace() => break,
                _ => j += 1,
            }
        }
        if j == start {
            return None;
        }
        s[start..j].to_string()
    };

    let title_start = j;
    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
        j += 1;
    }
    if j >= bytes.len() {
        return None;
    }
    let title_end = if bytes[j] == b')' {
        title_start
    } else if matches!(bytes[j], b'"' | b'\'' | b'(') {
        let close_delim = if bytes[j] == b'(' { b')' } else { bytes[j] };
        j += 1;
        let mut closed = false;
        while j < bytes.len() {
            if bytes[j] == b'\\' && is_escaped_punct(bytes, j) {
                j += 2;
            } else if bytes[j] == close_delim {
                j += 1;
                closed = true;
                break;
            } else if bytes[j] == b'\n' || bytes[j] == b'\r' {
                return None;
            } else {
                j += 1;
            }
        }
        if !closed {
            return None;
        }
        let te = j;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if bytes.get(j) != Some(&b')') {
            return None;
        }
        te
    } else {
        return None;
    };
    let title = &s[title_start..title_end];
    Some((j + 1, label, target, title))
}

fn encode_spaces(s: &str) -> String {
    s.replace(' ', "%20")
}

/// 저장소 기준 상대 경로를 정규화한다. 루트 밖으로 나가는 `..` 는 `None` (#722).
/// `/` 로 시작하는 경로는 저장소 루트 기준으로 본다.
fn normalize_rel(base: &str, target: &str) -> Option<String> {
    let trailing = target.ends_with('/');
    let mut parts: Vec<String> = if target.starts_with('/') {
        Vec::new()
    } else {
        base.split('/')
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect()
    };
    for seg in target.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s.to_string()),
        }
    }
    if parts.is_empty() {
        return None;
    }
    let mut out = parts.join("/");
    if trailing {
        out.push('/');
    }
    Some(out)
}

/// 장 파일(`docs/guide/{lang}/NN-id.md`)이고 그 장이 이 책에 있으면 장 id 를 돌려준다 (#722).
fn chapter_target(norm: &str, lang: &str, ids: &HashSet<String>) -> Option<String> {
    let (dir, file) = norm.rsplit_once('/')?;
    if dir != format!("docs/guide/{lang}") {
        return None;
    }
    let stem = file.strip_suffix(".md")?;
    let (num, id) = stem.split_once('-')?;
    if num.len() != 2 || !num.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if ids.contains(id) {
        Some(id.to_string())
    } else {
        None
    }
}

/// 링크 대상을 바꾼다. `None` 이면 원문 그대로 둔다.
fn rewrite_target(
    is_image: bool,
    target: &str,
    base: &str,
    ids: &HashSet<String>,
    lang: &str,
) -> Option<String> {
    let t = target.trim();
    if t.is_empty() || t.starts_with('#') || t.starts_with("//") || has_uri_scheme(t) {
        return None;
    }
    // 이미지는 pandoc 의 `--resource-path` 가 찾으므로 원문 경로를 그대로 둔다 (#722).
    if is_image {
        return None;
    }
    let split_pos = t.find(['?', '#']).unwrap_or(t.len());
    let (path_part, suffix) = t.split_at(split_pos);
    let norm = normalize_rel(base, path_part)?;
    if let Some(id) = chapter_target(&norm, lang, ids) {
        if suffix.is_empty() {
            return Some(format!("#chap-{id}"));
        }
        // 절 조각은 책 안에서 그대로 쓸 수 있는 주소이므로 장 앵커 대신 조각을 남긴다.
        if let Some(frag) = suffix.strip_prefix('#') {
            return Some(if frag.is_empty() {
                format!("#chap-{id}")
            } else {
                format!("#{frag}")
            });
        }
    }
    Some(format!(
        "{REPO_URL}{}{}",
        encode_spaces(&norm),
        encode_spaces(suffix)
    ))
}

/// 한 줄 안의 인라인 링크·이미지를 재작성한다. 인라인 코드 조각은 건드리지 않는다 (#722).
fn rewrite_links_line(line: &str, base: &str, ids: &HashSet<String>, lang: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            let tick_len = i - start;
            if let Some(close) = find_closing_backticks(line, i, tick_len) {
                out.push_str(&line[start..close]);
                i = close;
            } else {
                out.push_str(&line[start..i]);
            }
            continue;
        }
        let is_image = bytes[i] == b'!' && bytes.get(i + 1) == Some(&b'[');
        if is_image || bytes[i] == b'[' {
            let bracket_pos = if is_image { i + 1 } else { i };
            if let Some((end, label, target, title)) = parse_inline_link(line, bracket_pos) {
                let rewritten_label = rewrite_links_line(label, base, ids, lang);
                let prefix = if is_image { "!" } else { "" };
                if let Some(new_url) = rewrite_target(is_image, &target, base, ids, lang) {
                    out.push_str(&format!("{prefix}[{rewritten_label}]({new_url}{title})"));
                } else {
                    let orig_tail = &line[bracket_pos + 1 + label.len()..end];
                    out.push_str(&format!("{prefix}[{rewritten_label}{orig_tail}"));
                }
                i = end;
                continue;
            }
        }
        let ch = line[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// 펜스 안 줄은 건드리지 않고 줄마다 인라인 링크를 재작성한다 (#722).
fn rewrite_links(text: &str, base: &str, ids: &HashSet<String>, lang: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    for line in text.split('\n') {
        if let Some((fch, fcnt)) = fence {
            if is_fence_close(line, fch, fcnt) {
                fence = None;
            }
            out.push(line.to_string());
            continue;
        }
        if let Some(d) = fence_open_delim(line) {
            fence = Some(d);
            out.push(line.to_string());
            continue;
        }
        out.push(rewrite_links_line(line, base, ids, lang));
    }
    out.join("\n")
}

/// 제목 줄 끝의 pandoc 속성 블록 `{...}` 를 (앞부분, 안쪽) 으로 가른다.
fn split_attr_block(text: &str) -> Option<(&str, &str)> {
    let t = text.trim_end();
    if !t.ends_with('}') {
        return None;
    }
    let bytes = t.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = bytes.len() - 1;
    while i > 0 {
        i -= 1;
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'}' => return None,
            b'{' => {
                if i == 0 || bytes[i - 1].is_ascii_whitespace() {
                    return Some((&t[..i], &t[i + 1..t.len() - 1]));
                }
                return None;
            }
            _ => {}
        }
    }
    None
}

fn tokenize_attrs(attrs: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for c in attrs.chars() {
        match quote {
            Some(q) => {
                cur.push(c);
                if c == q {
                    quote = None;
                }
            }
            None => {
                if c.is_whitespace() {
                    if !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                    }
                } else {
                    if c == '"' || c == '\'' {
                        quote = Some(c);
                    }
                    cur.push(c);
                }
            }
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// 제목에 장 앵커를 붙인다. 이미 있는 속성 블록은 하나로 합치고 기존 id 는 우리 앵커로 바꾼다 (#722).
fn apply_anchor(line: &str, anchor: &str, unnumbered: bool) -> String {
    let (head, attrs) = match split_attr_block(line) {
        Some((h, a)) => (h.trim_end().to_string(), a),
        None => (line.trim_end().to_string(), ""),
    };
    let mut tokens: Vec<String> = vec![format!("#{anchor}")];
    for tok in tokenize_attrs(attrs) {
        if tok.starts_with('#') {
            continue;
        }
        if tok == ".unnumbered" {
            continue;
        }
        tokens.push(tok);
    }
    if unnumbered {
        tokens.push(".unnumbered".into());
    }
    format!("{head} {{{}}}", tokens.join(" "))
}

/// 내용에 든 백틱 수보다 긴 구분자를 골라 코드 구간을 안전하게 만든다 (#722).
fn code_span(s: &str) -> String {
    let longest = s
        .split(|c| c != '`')
        .map(|run| run.len())
        .max()
        .unwrap_or(0);
    let ticks = "`".repeat(longest + 1);
    if s.starts_with('`') || s.ends_with('`') {
        format!("{ticks} {s} {ticks}")
    } else {
        format!("{ticks}{s}{ticks}")
    }
}

fn chapter_md(c: &Chapter, lang: &str, ids: &HashSet<String>) -> String {
    let t = lang_text(lang);
    let body = rewrite_links(&c.body, &format!("docs/guide/{lang}"), ids, lang);
    let mut lines: Vec<String> = body.lines().map(String::from).collect();
    let mut fence: Option<(char, usize)> = None;
    let mut target: Option<usize> = None;
    for i in 0..lines.len() {
        if let Some((fch, fcnt)) = fence {
            if is_fence_close(&lines[i], fch, fcnt) {
                fence = None;
            }
            continue;
        }
        if let Some(d) = fence_open_delim(&lines[i]) {
            fence = Some(d);
            continue;
        }
        if atx_heading(&lines[i]).map(|(level, _)| level) == Some(1) {
            target = Some(i);
            break;
        }
    }
    if let Some(i) = target {
        let unnum = c.order == 0 || c.order >= 90;
        lines[i] = apply_anchor(&lines[i], &format!("chap-{}", c.id), unnum);
        let srcs = c
            .sources
            .iter()
            .map(|s| code_span(s))
            .collect::<Vec<_>>()
            .join(", ");
        let stamp = format!(
            "> {} {} · {} `{}`  \n> {}: {srcs}",
            t.updated, c.updated, t.basis, c.basis_commit, t.sources
        );
        lines.insert(i + 1, String::new());
        lines.insert(i + 2, stamp);
        lines.insert(i + 3, String::new());
    }
    lines.join("\n")
}

/// CHANGELOG 를 부록으로 옮긴다. 펜스 안 줄은 그대로 두고, 제목 단계는 하나 내리되 6단계를 넘기지 않는다 (#722).
fn changelog_md(root: &Path, lang: &str, ids: &HashSet<String>) -> Result<String, String> {
    let p = root.join("docs/guide/CHANGELOG.md");
    let text = fs::read_to_string(&p)
        .map_err(|e| format!("docs/guide/CHANGELOG.md 를 읽지 못했습니다 ({}): {e}", p.display()))?;
    let mut out: Vec<String> = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    for line in text.split('\n') {
        if let Some((fch, fcnt)) = fence {
            if is_fence_close(line, fch, fcnt) {
                fence = None;
            }
            out.push(line.to_string());
            continue;
        }
        if let Some(d) = fence_open_delim(line) {
            fence = Some(d);
            out.push(line.to_string());
            continue;
        }
        match atx_heading(line) {
            Some((1, _)) => continue,
            Some((level, after)) => {
                let new_level = (level + 1).min(6);
                out.push(format!(
                    "{}{}",
                    "#".repeat(new_level),
                    rewrite_links(after, "docs/guide", ids, lang)
                ));
            }
            None => out.push(rewrite_links(line, "docs/guide", ids, lang)),
        }
    }
    let body = out.join("\n");
    Ok(format!(
        "# {} {{#chap-changelog .unnumbered}}\n\n{}\n",
        lang_text(lang).appendix,
        body.trim()
    ))
}

fn assemble(root: &Path, lang: &str, chapters: &[Chapter]) -> Result<String, String> {
    let ids: HashSet<String> = chapters.iter().map(|c| c.id.clone()).collect();
    let mut sorted: Vec<&Chapter> = chapters.iter().collect();
    sorted.sort_by_key(|c| c.order);
    let mut parts: Vec<String> = sorted
        .into_iter()
        .map(|c| chapter_md(c, lang, &ids))
        .collect();
    parts.push(changelog_md(root, lang, &ids)?);
    Ok(parts.join("\n\n"))
}

fn write_stubs(td: &Path) -> Result<Vec<&'static str>, String> {
    let mut out = Vec::new();
    let found = Command::new("kpsewhich")
        .arg("caption.sty")
        .output()
        .ok()
        .map(|o| !String::from_utf8_lossy(&o.stdout).trim().is_empty())
        .unwrap_or(false);
    if !found {
        fs::write(
            td.join("caption.sty"),
            "\\ProvidesPackage{caption}[2000/01/01 guide stub]\n\\newcommand{\\captionsetup}[2][]{}\n",
        )
        .map_err(|e| {
            format!(
                "caption 스텁을 쓰지 못했습니다 ({}): {e}",
                td.join("caption.sty").display()
            )
        })?;
        out.push("caption");
    }
    Ok(out)
}

static TMP_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir_path(lang: &str) -> PathBuf {
    let seq = TMP_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "klaw-guide-{}-{seq}-{}-{lang}",
        std::process::id(),
        epoch_nanos()
    ))
}

/// pandoc 작업 디렉터리를 예측 불가능한 이름으로 배타 생성한다 (#722).
/// 지우고 다시 만들지 않는다. 이름이 겹치면 다른 이름으로 다시 시도한다.
fn prepare_temp_dir(lang: &str) -> Result<PathBuf, String> {
    for _ in 0..16 {
        let p = temp_dir_path(lang);
        match fs::create_dir(&p) {
            Ok(()) => return Ok(p),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("임시 디렉터리 생성 실패 ({}): {e}", p.display())),
        }
    }
    Err("고유 임시 디렉터리를 확보하지 못함".into())
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn read_manifest(path: &Path) -> Result<Map<String, Value>, String> {
    let raw = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(e) => {
            return Err(format!(
                "manifest.json 을 읽지 못했습니다 ({}): {e}",
                path.display()
            ))
        }
    };
    match serde_json::from_str::<Value>(&raw) {
        Ok(Value::Object(m)) => Ok(m),
        Ok(_) => Err(format!(
            "manifest.json 최상위가 JSON 객체가 아닙니다 ({})",
            path.display()
        )),
        Err(e) => Err(format!(
            "manifest.json JSON 구문이 올바르지 않습니다 ({}): {e}",
            path.display()
        )),
    }
}

/// 심볼릭 링크를 따라가지 않고 임시 파일에 쓴 뒤 rename 으로 갈아 끼운다 (#722, #630).
fn write_atomic(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Ok(meta) = fs::symlink_metadata(dest) {
        if meta.file_type().is_symlink() {
            return Err(format!("출력 경로가 심볼릭 링크임: {}", dest.display()));
        }
        if !meta.file_type().is_file() {
            return Err(format!("출력 경로가 일반 파일이 아님: {}", dest.display()));
        }
    }
    let dir = match dest.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let name = dest
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("output");
    for _ in 0..16 {
        let seq = TMP_PDF_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!(
            ".{name}.{}-{seq}-{}.tmp",
            std::process::id(),
            epoch_nanos()
        ));
        match fs::OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(mut f) => {
                use std::io::Write;
                if let Err(e) = f.write_all(bytes) {
                    let _ = fs::remove_file(&tmp);
                    return Err(format!("파일 쓰기 실패 ({}): {e}", dest.display()));
                }
                drop(f);
                return fs::rename(&tmp, dest).map_err(|e| {
                    let _ = fs::remove_file(&tmp);
                    format!("파일 교체 실패 ({}): {e}", dest.display())
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("임시 파일 생성 실패 ({}): {e}", tmp.display())),
        }
    }
    Err(format!("고유 임시 파일 이름을 확보하지 못함: {}", dest.display()))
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
    let mut man = read_manifest(&man_path)?;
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
        serde_json::to_string_pretty(&Value::Object(man))
            .map_err(|e| format!("manifest.json 직렬화 실패: {e}"))?
    );
    write_atomic(&man_path, text.as_bytes())
}

fn build_one(root: &Path, lang: &str, fonts: &Fonts, out_dir: &Path, md_only: bool) -> i32 {
    match build_one_inner(root, lang, fonts, out_dir, md_only) {
        Ok(()) => 0,
        Err((code, msg)) => {
            if !msg.is_empty() {
                eprintln!("{msg}");
            }
            code
        }
    }
}

fn build_one_inner(
    root: &Path,
    lang: &str,
    fonts: &Fonts,
    out_dir: &Path,
    md_only: bool,
) -> Result<(), (i32, String)> {
    // pandoc 실행 도중 원문이 바뀌어도 빌드한 입력 기준 해시만 manifest 에 기록되도록 읽기 전에 스냅샷한다 (#630).
    let src_hash = source_hash(root, lang).map_err(|e| (1, format!("FAIL: {e}")))?;
    let (chapters, errors) = load_chapters(root);
    let lang_errors: Vec<&String> = errors
        .iter()
        .filter(|e| {
            e.starts_with(&format!("docs/guide/{lang}/")) || e.starts_with(&format!("{lang}/"))
        })
        .collect();
    if !lang_errors.is_empty() {
        for e in lang_errors {
            eprintln!("FAIL: {e}");
        }
        return Err((1, String::new()));
    }
    let chs = chapters.get(lang).cloned().unwrap_or_default();
    let md = assemble(root, lang, &chs).map_err(|m| (1, m))?;
    let unchanged = source_hash(root, lang)
        .map_err(|e| (1, format!("FAIL: {e}")))?
        == src_hash;
    if !unchanged {
        return Err((
            1,
            format!("빌드 입력을 읽는 동안 docs/guide/{lang}/ 원문이 변경되었습니다."),
        ));
    }
    if let Err(e) = fs::create_dir_all(out_dir) {
        return Err((1, format!("출력 디렉터리 생성 실패: {e}")));
    }
    if md_only {
        let p = out_dir.join(format!("klaw-guide-{lang}.md"));
        write_atomic(&p, md.as_bytes()).map_err(|e| (1, e))?;
        println!("wrote {}", p.display());
        return Ok(());
    }
    // 기준 커밋은 manifest 와 PDF 속에 남는다. 확인할 수 없으면 `unknown` 으로 성공시키지 않는다 (#722).
    let basis = git(root, &["rev-parse", "--short=12", "HEAD"])
        .filter(|s| s.len() >= 7 && s.chars().all(|c| c.is_ascii_hexdigit()))
        .ok_or_else(|| {
            (
                1,
                "기준 커밋을 확인할 수 없습니다: git 저장소에서 빌드해야 합니다.".to_string(),
            )
        })?;
    // 손상된 manifest 는 pandoc 을 돌리기 전에 막는다. 뒤에서 덮어쓰면 다른 언어 항목이 사라진다 (#722).
    read_manifest(&out_dir.join("manifest.json")).map_err(|e| (1, e))?;
    let built = today_iso();

    let pandoc = find_in_path("pandoc", std::env::var_os("PATH").as_deref())
        .ok_or_else(|| (1, "pandoc 을 찾을 수 없습니다.".to_string()))?;
    if !which_exists("xelatex") {
        return Err((
            1,
            "xelatex 을 찾을 수 없습니다 (TeX Live, MiKTeX 또는 TinyTeX 필요).".to_string(),
        ));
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

    let td = prepare_temp_dir(lang).map_err(|e| (1, e))?;
    let _td_guard = TempDirGuard(td.clone());

    let src = td.join("book.md");
    let pre = td.join("pre.tex");
    let metafile = td.join("meta.json");
    if let Err(e) = fs::write(&src, &md)
        .and_then(|()| fs::write(&pre, &pre_tex))
        .and_then(|()| fs::write(&metafile, serde_json::to_string(&meta).unwrap()))
    {
        return Err((1, format!("임시 빌드 파일 쓰기 실패: {e}")));
    }

    let pdf = out_dir.join(format!("klaw-guide-{lang}.pdf"));
    if let Ok(meta) = fs::symlink_metadata(&pdf) {
        if meta.file_type().is_symlink() {
            return Err((1, format!("PDF 출력 경로가 심볼릭 링크임: {}", pdf.display())));
        }
        if !meta.file_type().is_file() {
            return Err((1, format!("PDF 출력 경로가 일반 파일이 아님: {}", pdf.display())));
        }
    }
    let tmp_pdf = prepare_temp_pdf(out_dir, lang).map_err(|e| (1, e))?;
    let guide_tools = root.join("docs/guide/tools");
    let stubs = write_stubs(&td).map_err(|e| (1, e))?;
    // pandoc 은 임시 디렉터리를 작업 디렉터리로 돌기 때문에 상대 이미지·링크는 리소스 경로로 찾아야 한다 (#722).
    let resource_path = std::env::join_paths([
        root.join("docs/guide").join(lang),
        root.join("docs/guide"),
        root.to_path_buf(),
    ])
    .map_err(|e| (1, format!("리소스 경로 구성 실패: {e}")))?;
    let mut cmd = Command::new(&pandoc);
    cmd.current_dir(&td)
        .arg(&src)
        .arg("-o")
        .arg(&tmp_pdf)
        .args(["-f", "markdown-tex_math_dollars-raw_tex-implicit_figures-smart"])
        .arg("--metadata-file")
        .arg(&metafile)
        .arg("--resource-path")
        .arg(&resource_path)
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
        let sep = path_list_sep();
        cmd.env("TEXINPUTS", format!("{}{sep}{cur}", td.display()));
        println!("대신 쓰는 최소 패키지: {}", stubs.join(", "));
    }
    println!("pandoc → {}", pdf.display());
    let status = cmd.status();
    match status {
        Ok(s) if s.success() => {}
        Ok(s) => {
            let _ = fs::remove_file(&tmp_pdf);
            // pandoc 의 종료 코드를 그대로 상위로 흘리지 않는다. 2는 사용법 오류 몫으로 남긴다 (#722).
            return Err((
                1,
                format!("pandoc 이 종료 코드 {} 로 끝났습니다.", s.code().unwrap_or(-1)),
            ));
        }
        Err(e) => {
            let _ = fs::remove_file(&tmp_pdf);
            return Err((1, format!("pandoc 실행 실패: {e}")));
        }
    }
    if let Err(e) = verify_pdf_output(&tmp_pdf) {
        let _ = fs::remove_file(&tmp_pdf);
        return Err((1, e));
    }
    if let Err(e) = fs::rename(&tmp_pdf, &pdf) {
        let _ = fs::remove_file(&tmp_pdf);
        return Err((1, format!("PDF 출력 이동 실패: {e}")));
    }

    write_manifest_entry(out_dir, lang, &src_hash, chs.len(), &built, &basis)
        .map_err(|e| (1, e))
}

struct Config {
    root: PathBuf,
    langs: Vec<String>,
    out: Option<PathBuf>,
    md_only: bool,
    fonts: Fonts,
}

/// 옵션 값을 꺼낸다. 값이 없거나 다음 인자가 옵션이면 오류다 (#722).
fn take_value<'a>(args: &'a [String], i: &mut usize, flag: &str) -> Result<&'a str, String> {
    let Some(v) = args.get(*i + 1) else {
        return Err(format!("{flag} 뒤에 값이 필요합니다"));
    };
    if v.starts_with('-') && v.len() > 1 {
        return Err(format!(
            "{flag} 뒤에 값이 필요합니다 (다음 인자 {v} 는 옵션입니다)"
        ));
    }
    *i += 1;
    Ok(v.as_str())
}

fn parse_args(args: &[String]) -> Result<Config, String> {
    let mut root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut langs: Vec<String> = Vec::new();
    let mut out_dir: Option<PathBuf> = None;
    let mut md_only = false;
    let mut ov = FontOverrides::default();

    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        match flag {
            "--root" => root = PathBuf::from(take_value(args, &mut i, flag)?),
            "--lang" => langs.push(take_value(args, &mut i, flag)?.to_string()),
            "--out" => out_dir = Some(PathBuf::from(take_value(args, &mut i, flag)?)),
            "--md-only" => md_only = true,
            "--main-font" => ov.main = Some(font_value(take_value(args, &mut i, flag)?, flag)?),
            "--bold-font" => ov.bold = Some(font_value(take_value(args, &mut i, flag)?, flag)?),
            "--mono-font" => ov.mono = Some(font_value(take_value(args, &mut i, flag)?, flag)?),
            "--hanmono-font" => ov.hanmono = Some(font_value(take_value(args, &mut i, flag)?, flag)?),
            "--sym-font" => ov.sym = Some(font_value(take_value(args, &mut i, flag)?, flag)?),
            other => return Err(format!("알 수 없는 인자: {other}")),
        }
        i += 1;
    }
    // 환경 변수는 인자 파싱(명령줄 우선) 뒤에 읽는다. `--md-only` 는 글꼴을 쓰지 않으므로
    // 글꼴 환경 변수를 아예 검증하지 않는다(#903).
    let fonts = if md_only {
        platform_defaults()
    } else {
        resolve_fonts(&ov, |k| match std::env::var(k) {
            Ok(v) => Ok(Some(v)),
            Err(std::env::VarError::NotPresent) => Ok(None),
            Err(std::env::VarError::NotUnicode(_)) => {
                Err(format!("{k} 환경 변수가 유효한 UTF-8 이 아닙니다"))
            }
        })?
    };
    Ok(Config {
        root,
        langs,
        out: out_dir,
        md_only,
        fonts,
    })
}

/// 요청한 언어를 빌드 전에 검증하고 중복을 없앤다 (#722).
/// 지원하지 않는 언어가 하나라도 있으면 아무것도 빌드하지 않는다.
fn resolve_langs(requested: &[String]) -> Result<Vec<String>, String> {
    let list: Vec<String> = if requested.is_empty() {
        LANGS.iter().map(|s| s.to_string()).collect()
    } else {
        requested.to_vec()
    };
    let mut out: Vec<String> = Vec::new();
    for lang in list {
        if !LANGS.contains(&lang.as_str()) {
            return Err(format!("지원하지 않는 언어: {lang}"));
        }
        if !out.contains(&lang) {
            out.push(lang);
        }
    }
    Ok(out)
}

/// 언어별 종료 코드를 비트 OR 로 섞으면 3 처럼 어느 쪽 코드도 아닌 값이 나온다 (#722).
fn combine_codes(failures: &[i32]) -> i32 {
    match failures.len() {
        0 => 0,
        1 => failures[0],
        _ => {
            if failures.iter().all(|c| *c == failures[0]) {
                failures[0]
            } else {
                1
            }
        }
    }
}

pub fn run(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        eprintln!(
            "usage: klaw-tools guide-build [--root DIR] [--lang ko|en]... [--out DIR] [--md-only]\n\
             \x20      [--main-font NAME] [--bold-font NAME] [--mono-font NAME] [--hanmono-font NAME] [--sym-font NAME]"
        );
        return 0;
    }
    let cfg = match parse_args(args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return EXIT_USAGE;
        }
    };
    let langs = match resolve_langs(&cfg.langs) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("{e}");
            return EXIT_USAGE;
        }
    };
    let root = match absolutize(&cfg.root) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("루트 경로 정규화 실패: {e}");
            return 1;
        }
    };
    let out = match absolutize(&cfg.out.unwrap_or_else(|| root.join("docs/guide/pdf"))) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("출력 경로 정규화 실패: {e}");
            return 1;
        }
    };
    let mut failures: Vec<i32> = Vec::new();
    for lang in &langs {
        let code = build_one(&root, lang, &cfg.fonts, &out, cfg.md_only);
        if code != 0 {
            failures.push(code);
        }
    }
    combine_codes(&failures)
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

// ---- #722 회귀 시험: 마크다운 스캐너·인자 해석·manifest·임시 경로 ----
#[cfg(test)]
mod tests_722 {
    use super::*;

    fn ids(list: &[&str]) -> HashSet<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn ko_body(text: &str) -> String {
        rewrite_links(text, "docs/guide/ko", &ids(&["intro", "glossary"]), "ko")
    }

    const BLOB: &str = "https://github.com/klaw-lean4/klaw-lean4/blob/develop/";

    #[test]
    fn chapter_links_use_internal_anchors() {
        assert_eq!(ko_body("[a](01-intro.md)"), "[a](#chap-intro)");
        assert_eq!(ko_body("[a](./01-intro.md)"), "[a](#chap-intro)");
        assert_eq!(ko_body("[a](90-glossary.md)"), "[a](#chap-glossary)");
        // 절 조각은 잃지 않는다
        assert_eq!(ko_body("[a](01-intro.md#sec)"), "[a](#sec)");
        assert_eq!(ko_body("[a](01-intro.md#)"), "[a](#chap-intro)");
    }

    #[test]
    fn other_language_and_non_chapter_files_become_repo_urls() {
        assert_eq!(
            ko_body("[a](../en/01-intro.md)"),
            format!("[a]({BLOB}docs/guide/en/01-intro.md)")
        );
        // 책에 없는 장 id 는 저장소 주소로
        assert_eq!(
            ko_body("[a](99-unknown.md)"),
            format!("[a]({BLOB}docs/guide/ko/99-unknown.md)")
        );
        // 저장소 밖으로 나가는 경로는 그대로 둔다
        assert_eq!(ko_body("[a](../../../../x.md)"), "[a](../../../../x.md)");
    }

    #[test]
    fn schemes_are_case_insensitive_and_any_scheme_is_left_alone() {
        for t in [
            "HTTPS://example.com/x",
            "tel:+821012345678",
            "data:text/plain,hi",
            "mailto:a@b.c",
            "//example.com/x",
            "#sec",
        ] {
            let md = format!("[a]({t})");
            assert_eq!(ko_body(&md), md, "스킴 링크가 바뀌었다: {t}");
        }
    }

    #[test]
    fn root_absolute_paths_are_repo_relative() {
        assert_eq!(
            ko_body("[a](/docs/guide/ko/01-intro.md)"),
            "[a](#chap-intro)"
        );
        assert_eq!(
            ko_body("[a](/README.md)"),
            format!("[a]({BLOB}README.md)")
        );
    }

    #[test]
    fn titles_angles_and_nested_labels_are_handled() {
        // docs/guide/ko + ../.. = docs
        assert_eq!(
            ko_body("[a](../../README.md \"제목\")"),
            format!("[a]({BLOB}docs/README.md \"제목\")")
        );
        assert_eq!(
            ko_body("[a](<../../README.md>)"),
            format!("[a]({BLOB}docs/README.md)")
        );
        assert_eq!(
            ko_body("[a](../../../README.md)"),
            format!("[a]({BLOB}README.md)")
        );
        assert_eq!(ko_body("[a [b] c](01-intro.md)"), "[a [b] c](#chap-intro)");
    }

    #[test]
    fn inline_code_and_fences_are_preserved() {
        assert_eq!(
            ko_body("`[a](../../README.md)`"),
            "`[a](../../README.md)`"
        );
        let fenced = "```md\n[a](../../README.md)\n```\n";
        assert_eq!(ko_body(fenced), fenced);
    }

    #[test]
    fn escapes_after_backslash_do_not_break_multibyte_chars() {
        // CommonMark: `\` 는 ASCII 문장 부호만 이스케이프한다. 다중 바이트 문자 뒤에서
        // 2바이트를 건너뛰면 문자 경계가 깨져 패닉이 난다 (선행 리뷰 차단 1, #722).
        assert_eq!(ko_body("[\\가](01-intro.md)"), "[\\가](#chap-intro)");
        assert!(ko_body("[a](<\\가>)").contains("가"), "{}", ko_body("[a](<\\가>)"));
        assert!(ko_body("[a](\\가)").contains("가"));
        assert!(ko_body("[a](01-intro.md \"\\가\")").contains("가"));
        // ASCII 문장 부호 이스케이프는 종전대로 두 바이트로 본다.
        assert_eq!(ko_body("[a\\]b](01-intro.md)"), "[a\\]b](#chap-intro)");
        assert_eq!(
            ko_body("[a](<a\\>b.md>)"),
            format!("[a]({BLOB}docs/guide/ko/a>b.md)")
        );
        assert_eq!(ko_body("[a](01-intro.md \"제\\\"목\")"), "[a](#chap-intro \"제\\\"목\")");
    }

    #[test]
    fn images_keep_their_relative_target() {
        assert_eq!(ko_body("![img](img/diagram.png)"), "![img](img/diagram.png)");
    }

    fn chapter(id: &str, order: u32, body: &str) -> Chapter {
        Chapter {
            id: id.into(),
            order,
            title: id.into(),
            summary: String::new(),
            updated: "2026-12-17".into(),
            basis_commit: "abcdef123456".into(),
            sources: vec!["src/a.rs".into()],
            keywords: vec!["k".into()],
            file: format!("docs/guide/ko/{order:02}-{id}.md"),
            body: body.into(),
        }
    }

    #[test]
    fn heading_anchor_skips_fence_and_merges_attributes() {
        let body = "```sh\n# comment\n```\n\n# 진짜 제목 {#custom .cls}\n";
        let out = chapter_md(&chapter("fenced", 2, body), "ko", &ids(&["fenced"]));
        assert!(out.contains("# comment\n"), "펜스 안 주석이 바뀌었다\n{out}");
        assert!(out.contains("# 진짜 제목 {#chap-fenced .cls}"), "{out}");
    }

    #[test]
    fn heading_anchor_is_added_after_fence_only() {
        let out = chapter_md(&chapter("intro", 1, "```\n# x\n```\n# 제목\n"), "ko", &ids(&["intro"]));
        assert!(out.contains("# 제목 {#chap-intro}"), "{out}");
        assert!(out.contains("# x\n"), "{out}");
    }

    #[test]
    fn unnumbered_heading_does_not_duplicate_class() {
        let out = chapter_md(
            &chapter("glossary", 90, "# 용어 {.cls .unnumbered}\n"),
            "ko",
            &ids(&["glossary"]),
        );
        assert!(out.contains("# 용어 {#chap-glossary .cls .unnumbered}"), "{out}");
    }

    #[test]
    fn sources_with_backticks_get_a_longer_code_span() {
        assert_eq!(code_span("a`b.rs"), "``a`b.rs``");
        assert_eq!(code_span("a.rs"), "`a.rs`");
        assert_eq!(code_span("`x"), "`` `x ``");
    }

    #[test]
    fn changelog_transform_is_fence_aware_and_caps_heading_level() {
        let root = std::env::temp_dir().join(format!("klaw722-cl-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("docs/guide")).unwrap();
        fs::write(
            root.join("docs/guide/CHANGELOG.md"),
            "# 기록\n\n## 2026-12-17\n\n- [보기](../../README.md)\n\n```sh\n# shell comment\n```\n\n###### 6단계\n\n#hashtag\n\n####### 일곱\n",
        )
        .unwrap();
        let out = changelog_md(&root, "ko", &ids(&["intro"])).unwrap();
        assert!(out.contains("# shell comment\n"), "펜스 안 줄이 사라졌다\n{out}");
        assert!(out.contains("###### 6단계"), "{out}");
        assert!(out.contains("#hashtag"), "해시태그가 제목이 됐다\n{out}");
        assert!(out.contains("####### 일곱"), "일곱 단계가 더 바뀌었다\n{out}");
        assert!(out.contains(&format!("[보기]({BLOB}README.md)")), "{out}");
        assert!(!out.contains("# 기록"), "문서 제목이 남았다\n{out}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn changelog_missing_is_error_and_empty_is_ok() {
        let root = std::env::temp_dir().join(format!("klaw722-cl2-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("docs/guide")).unwrap();
        assert!(changelog_md(&root, "ko", &ids(&[])).is_err());
        fs::write(root.join("docs/guide/CHANGELOG.md"), "").unwrap();
        let out = changelog_md(&root, "ko", &ids(&[])).unwrap();
        assert!(out.starts_with("# 부록: 문서 갱신 기록"), "{out}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn option_values_must_not_be_missing_or_flags() {
        let args: Vec<String> = ["--root", "--lang", "ko"].iter().map(|s| s.to_string()).collect();
        assert!(parse_args(&args).is_err());
        let args: Vec<String> = ["--out"].iter().map(|s| s.to_string()).collect();
        assert!(parse_args(&args).is_err());
        let args: Vec<String> = ["--lang"].iter().map(|s| s.to_string()).collect();
        assert!(parse_args(&args).is_err());
        let args: Vec<String> = ["--main-font", "--md-only"].iter().map(|s| s.to_string()).collect();
        assert!(parse_args(&args).is_err());
    }

    #[test]
    fn languages_are_deduped_and_validated_before_building() {
        assert_eq!(resolve_langs(&[]).unwrap(), vec!["ko", "en"]);
        assert_eq!(
            resolve_langs(&["ko".into(), "ko".into(), "en".into()]).unwrap(),
            vec!["ko", "en"]
        );
        assert!(resolve_langs(&["ko".into(), "fr".into()]).is_err());
    }

    #[test]
    fn exit_codes_are_not_bitwise_ored() {
        assert_eq!(combine_codes(&[]), 0);
        assert_eq!(combine_codes(&[1]), 1);
        assert_eq!(combine_codes(&[2, 2]), 2);
        assert_eq!(combine_codes(&[1, 2]), 1, "1|2=3 같은 값이 나오면 안 된다");
    }

    #[test]
    fn issue_903_cli_font_overrides_env_and_md_only_skips_font_env() {
        // 빈 환경 변수보다 명령줄 인자가 먼저다.
        let ov = FontOverrides {
            main: Some("CLI Font".into()),
            ..Default::default()
        };
        let fonts = resolve_fonts(&ov, |k| {
            if k == "GUIDE_MAIN_FONT" {
                Err("GUIDE_MAIN_FONT 환경 변수가 유효한 UTF-8 이 아닙니다".into())
            } else {
                Ok(None)
            }
        })
        .expect("명령줄 인자가 깨진 환경 변수보다 우선해야 한다");
        assert_eq!(fonts.main, "CLI Font");

        // 인자가 없으면 환경 변수를 읽는다.
        let fonts = resolve_fonts(&FontOverrides::default(), |k| {
            if k == "GUIDE_MAIN_FONT" {
                Ok(Some("Env Font".into()))
            } else {
                Ok(None)
            }
        })
        .unwrap();
        assert_eq!(fonts.main, "Env Font");

        // 인자도 없고 환경 변수가 빈 값·비UTF-8 이면 오류다(기존 경계 보존).
        assert!(resolve_fonts(&FontOverrides::default(), |k| {
            if k == "GUIDE_MAIN_FONT" {
                Ok(Some(String::new()))
            } else {
                Ok(None)
            }
        })
        .is_err());
        assert!(resolve_fonts(&FontOverrides::default(), |k| {
            if k == "GUIDE_MAIN_FONT" {
                Err("GUIDE_MAIN_FONT 환경 변수가 유효한 UTF-8 이 아닙니다".into())
            } else {
                Ok(None)
            }
        })
        .is_err());

        // `--md-only` 는 글꼴을 쓰지 않으므로 글꼴 환경 변수를 검증하지 않는다.
        std::env::set_var("GUIDE_MAIN_FONT", "");
        let cfg = parse_args(&["--md-only".into()]);
        std::env::remove_var("GUIDE_MAIN_FONT");
        assert!(cfg.is_ok(), "--md-only 가 글꼴 환경 변수를 검증했다: {:?}", cfg.err());
    }

    #[test]
    fn font_and_scale_values_are_validated() {
        assert!(font_value("Noto Sans CJK KR", "flag").is_ok());
        assert!(font_value("", "flag").is_err());
        for bad in ["X}", "X\\input{a}", "X%y", "X\ny", "X#1"] {
            assert!(font_value(bad, "flag").is_err(), "{bad:?} 가 통과했다");
        }
        assert!(scale_value("0.88", "scale").is_ok());
        for bad in ["abc", "", "-1", "0", "inf"] {
            assert!(scale_value(bad, "scale").is_err(), "{bad:?} 가 통과했다");
        }
    }

    #[cfg(unix)]
    #[test]
    fn find_in_path_needs_an_executable_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("klaw722-path-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("pandoc");
        fs::write(&bin, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o644)).unwrap();
        let path_var = std::env::join_paths([&dir]).unwrap();
        assert!(find_in_path("pandoc", Some(&path_var)).is_none(), "실행 권한 없는 파일을 찾았다");
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            find_in_path("pandoc", Some(&path_var)).as_deref(),
            Some(bin.as_path())
        );
        assert!(find_in_path("xelatex", Some(&path_var)).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn find_in_path_returns_absolute_path_for_relative_path_entry() {
        use std::os::unix::fs::PermissionsExt;
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let cwd = std::env::current_dir().unwrap();
        let name = format!(".klaw722-relpath-{}", std::process::id());
        let dir = cwd.join(&name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _cleanup = Cleanup(dir.clone());
        let bin = dir.join("pandoc");
        fs::write(&bin, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        // PATH 항목이 상대 경로(`.` 아래)여도 절대 경로를 돌려주어야 current_dir 변경에 흔들리지 않는다.
        let path_var = std::env::join_paths([Path::new(&name)]).unwrap();
        let found = find_in_path("pandoc", Some(&path_var)).expect("상대 PATH 항목에서 찾지 못함");
        assert!(found.is_absolute(), "상대 경로를 돌려줬다: {}", found.display());
        assert_eq!(found, bin);
    }

    #[test]
    fn temp_dirs_are_unique_and_never_pre_removed() {
        let a = prepare_temp_dir("ko").unwrap();
        let b = prepare_temp_dir("ko").unwrap();
        assert_ne!(a, b);
        assert!(a.is_dir() && b.is_dir());
        // 미리 만들어 둔 경로를 지우고 다시 만들지 않는다: 두 번째 호출은 다른 이름을 쓴다.
        assert!(a.join("keep").parent().unwrap().exists());
        let _ = fs::remove_dir_all(&a);
        let _ = fs::remove_dir_all(&b);
    }

    #[test]
    fn today_is_local_date_not_epoch() {
        let today = today_iso();
        assert_ne!(today, "1970-01-01");
        assert_eq!(today.len(), 10, "{today}");
        assert_eq!(today, chrono::Local::now().format("%Y-%m-%d").to_string());
    }

    #[test]
    fn path_list_separator_matches_platform() {
        let sep = path_list_sep();
        assert!(sep == ':' || sep == ';');
        let joined = std::env::join_paths([Path::new("/a"), Path::new("/b")]).unwrap();
        let s = joined.to_string_lossy().into_owned();
        assert!(s.contains(sep), "{s} 에 {sep} 가 없다");
    }

    #[test]
    fn manifest_write_rejects_symlink_and_keeps_bytes() {
        let dir = std::env::temp_dir().join(format!("klaw722-man-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let outside = dir.join("outside.json");
        fs::write(&outside, "keep\n").unwrap();
        let man = dir.join("manifest.json");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, &man).unwrap();
            assert!(write_manifest_entry(&dir, "ko", "h", 1, "2026-12-17", "abcdef1").is_err());
            assert_eq!(fs::read_to_string(&outside).unwrap(), "keep\n");
            fs::remove_file(&man).unwrap();
        }
        write_manifest_entry(&dir, "ko", "h", 1, "2026-12-17", "abcdef1").unwrap();
        assert!(dir.join("manifest.json").metadata().unwrap().is_file());
        let _ = fs::remove_dir_all(&dir);
    }
}

// ---- #722 재현 시험: 실제 바이너리 경로(--md-only / run)로 이슈 입력을 확인한다 ----
#[cfg(test)]
mod repro722 {
    use super::*;

    fn fixture_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("klaw722-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn typeset_inputs(root: &Path) {
        let tools = root.join("docs/guide/tools");
        fs::create_dir_all(&tools).unwrap();
        fs::write(tools.join("header.tex"), "% header\n").unwrap();
        fs::write(tools.join("codeblock.lua"), "-- filter\n").unwrap();
    }

    fn chapter(root: &Path, lang: &str, file: &str, id: &str, order: u32, body: &str) {
        let dir = root.join("docs/guide").join(lang);
        fs::create_dir_all(&dir).unwrap();
        typeset_inputs(root);
        // #712: 머리말 title 과 코드 블록 밖 첫 '# ' 제목이 같아야 한다.
        let title = body
            .lines()
            .find_map(|l| l.strip_prefix("# "))
            .unwrap_or(id)
            .trim()
            .to_string();
        let fm = format!(
            "---\nid: {id}\norder: {order}\nlang: {lang}\ntitle: \"{title}\"\nsummary: \"s\"\nupdated: 2026-12-17\nbasis_commit: abcdef123456\nsources:\n  - src/{id}.rs\nkeywords:\n  - k\n---\n\n"
        );
        fs::write(dir.join(file), format!("{fm}{body}")).unwrap();
    }

    fn changelog(root: &Path, text: &str) {
        fs::create_dir_all(root.join("docs/guide")).unwrap();
        fs::write(root.join("docs/guide/CHANGELOG.md"), text).unwrap();
    }

    fn build_md(root: &Path, lang: &str) -> (i32, String) {
        let out = root.join("out");
        let rc = run(&[
            "--root".into(),
            root.to_string_lossy().into_owned(),
            "--lang".into(),
            lang.into(),
            "--out".into(),
            out.to_string_lossy().into_owned(),
            "--md-only".into(),
        ]);
        let p = out.join(format!("klaw-guide-{lang}.md"));
        (rc, fs::read_to_string(&p).unwrap_or_default())
    }

    fn simple_pair(root: &Path) {
        chapter(root, "ko", "01-intro.md", "intro", 1, "# 소개\n");
        chapter(root, "ko", "90-glossary.md", "glossary", 90, "# 용어\n");
        chapter(root, "en", "01-intro.md", "intro", 1, "# Introduction\n");
        chapter(root, "en", "90-glossary.md", "glossary", 90, "# Glossary\n");
        changelog(root, "# 기록\n\n## 2026-12-17\n\n- 한 줄 (#722)\n");
    }

    const BLOB: &str = "https://github.com/klaw-lean4/klaw-lean4/blob/develop/";

    #[test]
    fn md_only_rewrites_links_per_issue_inputs() {
        let root = fixture_root("links");
        chapter(
            &root,
            "ko",
            "01-intro.md",
            "intro",
            1,
            "# 소개\n\n\
             - dot: [a](./01-intro.md)\n\
             - frag: [a](01-intro.md#sec)\n\
             - otherlang: [a](../en/01-intro.md)\n\
             - upper: [a](HTTPS://example.com/x)\n\
             - tel: [a](tel:+821012345678)\n\
             - data: [a](data:text/plain,hi)\n\
             - proto: [a](//example.com/x)\n\
             - title: [a](../../README.md \"제목\")\n\
             - angle: [a](<../../README.md>)\n\
             - code: `[a](../../README.md)`\n\
             - nested: [a [b] c](01-intro.md)\n\
             - image: ![img](img/diagram.png)\n",
        );
        chapter(&root, "ko", "90-glossary.md", "glossary", 90, "# 용어\n");
        chapter(&root, "en", "01-intro.md", "intro", 1, "# Introduction\n");
        chapter(&root, "en", "90-glossary.md", "glossary", 90, "# Glossary\n");
        changelog(&root, "# 기록\n\n## 2026-12-17\n\n- 한 줄 (#722)\n");

        let (rc, md) = build_md(&root, "ko");
        assert_eq!(rc, 0, "md-only 빌드가 실패했다");
        for want in [
            "- dot: [a](#chap-intro)",
            "- frag: [a](#sec)",
            &format!("- otherlang: [a]({BLOB}docs/guide/en/01-intro.md)"),
            "- upper: [a](HTTPS://example.com/x)",
            "- tel: [a](tel:+821012345678)",
            "- data: [a](data:text/plain,hi)",
            "- proto: [a](//example.com/x)",
            &format!("- title: [a]({BLOB}docs/README.md \"제목\")"),
            &format!("- angle: [a]({BLOB}docs/README.md)"),
            "- code: `[a](../../README.md)`",
            "- nested: [a [b] c](#chap-intro)",
            "- image: ![img](img/diagram.png)",
        ] {
            assert!(md.contains(want), "{want} 가 없다\n---\n{md}");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn md_only_heading_merges_existing_attrs() {
        let root = fixture_root("heading");
        simple_pair(&root);
        chapter(
            &root,
            "ko",
            "02-attrs.md",
            "attrs",
            2,
            "# 진짜 제목 {#custom .cls}\n\n```sh\n# comment inside fence\n```\n\n본문\n",
        );
        let (rc, md) = build_md(&root, "ko");
        assert_eq!(rc, 0, "md-only 빌드가 실패했다\n{md}");
        assert!(
            md.contains("# 진짜 제목 {#chap-attrs .cls}"),
            "제목 속성 병합이 안 됐다\n{md}"
        );
        assert!(md.contains("# comment inside fence\n"), "펜스 안 주석이 바뀌었다\n{md}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn md_only_changelog_keeps_fence_and_caps_heading_level() {
        let root = fixture_root("changelog");
        simple_pair(&root);
        changelog(
            &root,
            "# 기록\n\n## 2026-12-17\n\n- [보기](../../README.md) (#722)\n\n```sh\n# shell comment\n```\n\n###### 6단계\n\n#hashtag 줄\n",
        );
        let (rc, md) = build_md(&root, "ko");
        assert_eq!(rc, 0);
        assert!(md.contains("# shell comment"), "펜스 안 줄이 사라졌다\n{md}");
        assert!(md.contains("###### 6단계"), "6단계 제목이 7단계가 됐다\n{md}");
        assert!(md.contains("#hashtag 줄"), "해시태그 줄이 제목으로 취급됐다\n{md}");
        assert!(
            md.contains(&format!("[보기]({BLOB}README.md)")),
            "CHANGELOG 상대 링크가 재작성되지 않았다\n{md}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_changelog_fails_the_build() {
        let root = fixture_root("nochangelog");
        chapter(&root, "ko", "01-intro.md", "intro", 1, "# 소개\n");
        chapter(&root, "en", "01-intro.md", "intro", 1, "# Introduction\n");
        let (rc, _md) = build_md(&root, "ko");
        assert_ne!(rc, 0, "CHANGELOG.md 가 없는데 빌드가 성공했다");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cli_rejects_missing_option_values_and_unknown_langs_before_building() {
        let root = fixture_root("cli");
        simple_pair(&root);
        let out = root.join("out");
        let out_s = out.to_string_lossy().into_owned();
        let root_s = root.to_string_lossy().into_owned();
        for args in [
            vec!["--root".to_string(), root_s.clone(), "--out".to_string()],
            vec!["--root".to_string(), root_s.clone(), "--lang".to_string()],
            vec![
                "--root".to_string(),
                "--lang".to_string(),
                "ko".into(),
                "--out".into(),
                out_s.clone(),
            ],
            vec![
                "--root".into(),
                root_s.clone(),
                "--main-font".into(),
                "--out".into(),
                out_s.clone(),
            ],
            vec!["--root".into(), root_s.clone(), "--lang".into(), "--md-only".into()],
        ] {
            let rc = run(&args);
            assert_eq!(rc, 2, "값 없는 옵션이 오류(2)가 아니다: {args:?} (rc={rc})");
        }
        let rc = run(&[
            "--root".into(),
            root_s.clone(),
            "--lang".into(),
            "ko".into(),
            "--lang".into(),
            "fr".into(),
            "--out".into(),
            out_s.clone(),
            "--md-only".into(),
        ]);
        assert_eq!(rc, 2);
        assert!(!out.join("klaw-guide-ko.md").exists(), "잘못된 언어 목록인데 ko 를 먼저 빌드했다");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn corrupt_manifest_is_an_error_and_keeps_other_languages() {
        let dir = fixture_root("manifest");
        let man = dir.join("manifest.json");
        fs::write(&man, "{broken json").unwrap();
        let err = write_manifest_entry(&dir, "ko", "hash", 3, "2026-12-17", "abcdef123456");
        assert!(err.is_err(), "손상된 manifest 를 조용히 덮어썼다");
        assert_eq!(fs::read_to_string(&man).unwrap(), "{broken json", "손상된 manifest 가 바뀌었다");
        fs::write(&man, "[1,2]\n").unwrap();
        assert!(write_manifest_entry(&dir, "ko", "hash", 3, "2026-12-17", "abcdef123456").is_err());
        fs::write(&man, "{\"en\": {\"pdf\": \"klaw-guide-en.pdf\"}}\n").unwrap();
        write_manifest_entry(&dir, "ko", "hash", 3, "2026-12-17", "abcdef123456").unwrap();
        let man_v: Value = serde_json::from_str(&fs::read_to_string(&man).unwrap()).unwrap();
        assert!(man_v.get("en").is_some(), "다른 언어 항목이 사라졌다");
        assert!(man_v.get("ko").is_some());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn md_output_does_not_follow_symlink() {
        use std::os::unix::fs::symlink;
        let root = fixture_root("mdsymlink");
        simple_pair(&root);
        let out = root.join("out");
        fs::create_dir_all(&out).unwrap();
        let outside = root.join("outside.txt");
        fs::write(&outside, "original\n").unwrap();
        symlink(&outside, out.join("klaw-guide-ko.md")).unwrap();
        let (rc, _md) = build_md(&root, "ko");
        assert_ne!(rc, 0, "심볼릭 링크 너머로 md 를 썼다");
        assert_eq!(fs::read_to_string(&outside).unwrap(), "original\n", "바깥 파일이 절삭됐다");
        let _ = fs::remove_dir_all(&root);
    }
}

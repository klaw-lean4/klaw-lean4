//! README 배너와 로고(SVG) 생성기 (`scripts/make_brand.py` Rust 포팅, #366).
//!
//! 상징: 저울(법) + 기둥 자리의 §(조문). 수치는 넣지 않는다.
//! 사용: `klaw-tools make-brand <out-dir>`
//!
//! 저장소의 `assets/*.svg`는 이 생성기 출력의 글자를 패스로 외곽선화한
//! 배포본이다(글꼴 의존 제거). 생성기를 다시 돌린 출력(`<text>` 포함)을
//! 그대로 `assets/`에 덮지 말고, 외곽선화한 뒤 접근성 이름(aria-label·title)과
//! 색이 생성기와 같은지 시험(`assets_match_generator_labels_and_colors`)으로 확인한다 (#786).

use std::fs;
use std::path::Path;

fn mark(ink: &str, line: &str, accent: &str) -> String {
    format!(
        r##"<rect width="100" height="100" rx="22" fill="{ink}"/>
<g fill="none" stroke="{line}" stroke-width="3.2" stroke-linecap="round" stroke-linejoin="round">
<path d="M20 30 H80"/>
<path d="M20 30 L11 55 M20 30 L29 55 M80 30 L71 55 M80 30 L89 55"/>
<path d="M50 24 V37"/>
<path d="M38 84 H62"/>
</g>
<g fill="{accent}"><path d="M9 55 H31 A11 9 0 0 1 9 55 Z M69 55 H91 A11 9 0 0 1 69 55 Z"/><circle cx="50" cy="22" r="3.6"/></g>
<text x="50" y="74" fill="{line}" font-family="Inter, system-ui, sans-serif" font-size="46" font-weight="600" text-anchor="middle">§</text>"##
    )
}

pub fn logo_svg() -> String {
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100" width="256" height="256" role="img" aria-label="klaw-lean4 logo">
<title>klaw-lean4 logo</title>
{}
</svg>
"##,
        mark("#1B2536", "#FFFFFF", "#C9A227")
    )
}

pub fn banner_svg(dark: bool) -> String {
    let (w, h) = (1280, 260);
    let bg = if dark { "#0D1117" } else { "#FFFFFF" };
    let border = if dark { "#30363D" } else { "#D0D7DE" };
    let fg = if dark { "#E6EDF3" } else { "#1B2536" };
    let sub = if dark { "#9198A1" } else { "#59636E" };
    // 어두운 타일 안 상징은 금색 #C9A227, 흰 배경 위 강조 막대는 대비
    // 4.9:1(WCAG AA 4.5:1 이상)인 어두운 금색을 쓴다 (#786).
    let acc = "#C9A227";
    let acc_bar = if dark { "#C9A227" } else { "#8A6D1B" };
    let inktile = if dark { "#1F2A3C" } else { "#1B2536" };
    let x0 = 247.89;
    let ty = 55.0;
    let tx = x0 + 150.0 + 44.0;
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}" role="img" aria-label="klaw-lean4 — 대한민국 법령 컴파일러 및 Lean 4 형식 검증기 (Korean Law Compiler &amp; Lean 4 Formal Verifier)">
<title>klaw-lean4 — 대한민국 법령 컴파일러 및 Lean 4 형식 검증기 (Korean Law Compiler &amp; Lean 4 Formal Verifier)</title>
<rect x="0.5" y="0.5" width="{}" height="{}" rx="16" fill="{bg}" stroke="{border}"/>
<g transform="translate({x0:.2} {ty:.2}) scale(1.5)">
{}
</g>
<rect x="{tx:.2}" y="{}" width="40" height="4" rx="2" fill="{acc_bar}"/>
<text x="{tx:.2}" y="{}" fill="{fg}" font-family="Inter, system-ui, sans-serif" font-size="76" font-weight="600">klaw-lean4</text>
<text x="{tx:.2}" y="{}" fill="{sub}" font-family="Inter, system-ui, sans-serif" font-size="27">Korean Law Compiler &amp; Lean 4 Formal Verifier</text>
</svg>
"##,
        w - 1,
        h - 1,
        mark(inktile, "#FFFFFF", acc),
        h / 2 - 74,
        h / 2 + 12,
        h / 2 + 62
    )
}

/// 고유한 임시 이름으로 O_EXCL 로 연다. 예측 가능한 이름의 심볼릭 링크를 따라가지 않는다 (#870).
fn unique_temp(out: &Path, name: &str, tag: &str) -> Result<std::path::PathBuf, String> {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    for _ in 0..100 {
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let p = out.join(format!(".{name}.{tag}-{}-{seq}", std::process::id()));
        if fs::symlink_metadata(&p).is_err() {
            return Ok(p);
        }
    }
    Err(format!("{name} 임시 파일 이름을 정하지 못했습니다"))
}

/// 세 SVG 를 한꺼번에 임시 파일로 쓴 뒤 이름을 바꿔, 중간 실패로 앞 파일만 바뀐 상태를 남기지 않는다.
/// 이름 바꾸기 단계에서 실패하면 이미 바꾼 파일을 백업으로 되돌린다.
/// 출력 파일이 심볼릭 링크면 링크 대상을 덮어쓰지 않고 거부한다.
fn write_all(out: &Path, files: &[(&str, String)]) -> Result<(), String> {
    use std::io::Write;
    for (name, _) in files {
        let target = out.join(name);
        match fs::symlink_metadata(&target) {
            Ok(md) if md.file_type().is_symlink() => {
                return Err(format!(
                    "{name} 이 심볼릭 링크입니다. 링크 대상을 덮어쓰지 않습니다"
                ));
            }
            Ok(md) if md.is_dir() => {
                return Err(format!("{name} 자리에 디렉터리가 있습니다"));
            }
            Ok(md) if !md.file_type().is_file() => {
                return Err(format!("{name} 자리에 정규 파일이 아닌 항목이 있습니다"));
            }
            #[cfg(unix)]
            Ok(md) => {
                use std::os::unix::fs::MetadataExt;
                use std::os::unix::fs::PermissionsExt;
                // 읽기 전용 파일을 경고 없이 교체하지 않는다 (#870).
                if md.permissions().mode() & 0o222 == 0 {
                    return Err(format!(
                        "{name} 이 읽기 전용 파일입니다: {}",
                        target.display()
                    ));
                }
                // 이름 바꾸기로 하드링크를 조용히 끊지 않는다 (#870).
                if md.nlink() > 1 {
                    return Err(format!(
                        "{name} 이 하드링크로 다른 이름과 이어져 있어 바꾸지 않습니다"
                    ));
                }
            }
            _ => {}
        }
    }
    let mut temps: Vec<(std::path::PathBuf, &str)> = Vec::with_capacity(files.len());
    for (name, content) in files {
        let tmp = match unique_temp(out, name, "tmp") {
            Ok(p) => p,
            Err(e) => {
                for (p, _) in &temps {
                    let _ = fs::remove_file(p);
                }
                return Err(e);
            }
        };
        let res = (|| -> std::io::Result<()> {
            let mut f = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)?;
            // 기존 파일의 권한을 그대로 옮겨 umask 로 넓어지지 않게 한다 (#870).
            #[cfg(unix)]
            if let Ok(md) = fs::metadata(out.join(name)) {
                use std::os::unix::fs::PermissionsExt;
                f.set_permissions(fs::Permissions::from_mode(md.permissions().mode() & 0o7777))?;
            }
            f.write_all(content.as_bytes())?;
            f.sync_all()?;
            Ok(())
        })();
        if let Err(e) = res {
            for (p, _) in &temps {
                let _ = fs::remove_file(p);
            }
            let _ = fs::remove_file(&tmp);
            return Err(format!("{name} 임시 파일 쓰기 실패: {e}"));
        }
        temps.push((tmp, name));
    }
    commit_temps(out, &temps)
}

/// 임시 파일들을 제자리로 옮긴다. 파일마다 기존 파일을 백업으로 비켜 두고 바로 새 파일을 놓아,
/// 모든 파일이 동시에 사라지는 구간을 만들지 않는다. 실패하면 이미 옮긴 파일을 되돌린다.
fn commit_temps(out: &Path, temps: &[(std::path::PathBuf, &str)]) -> Result<(), String> {
    // (백업 경로, 이름) — 기존 파일이 있던 것만.
    let mut backups: Vec<(std::path::PathBuf, &str)> = Vec::new();
    let mut placed_new: Vec<&str> = Vec::new();
    let cleanup_temps = |temps: &[(std::path::PathBuf, &str)]| {
        for (p, _) in temps {
            let _ = fs::remove_file(p);
        }
    };
    let restore = |backups: &[(std::path::PathBuf, &str)], placed_new: &[&str]| {
        for name in placed_new {
            let _ = fs::remove_file(out.join(name));
        }
        for (bak, name) in backups {
            let _ = fs::rename(bak, out.join(name));
        }
    };
    for (tmp, name) in temps {
        let target = out.join(name);
        let had_existing = fs::symlink_metadata(&target).is_ok();
        if had_existing {
            let bak = match unique_temp(out, name, "bak") {
                Ok(p) => p,
                Err(e) => {
                    restore(&backups, &placed_new);
                    cleanup_temps(temps);
                    return Err(e);
                }
            };
            // 백업 자리에 이미 무언가 있으면 덮어쓰지 않는다.
            if fs::symlink_metadata(&bak).is_ok() {
                restore(&backups, &placed_new);
                cleanup_temps(temps);
                return Err(format!(
                    "{name} 백업 자리가 이미 있습니다: {}",
                    bak.display()
                ));
            }
            if let Err(e) = fs::rename(&target, &bak) {
                restore(&backups, &placed_new);
                cleanup_temps(temps);
                return Err(format!("{name} 백업 실패: {e}"));
            }
            backups.push((bak, name));
        }
        if let Err(e) = fs::rename(tmp, &target) {
            restore(&backups, &placed_new);
            cleanup_temps(temps);
            return Err(format!("{name} 이름 바꾸기 실패: {e}"));
        }
        if !had_existing {
            placed_new.push(name);
        }
    }
    // 디렉터리 항목을 디스크에 반영한다.
    if let Ok(df) = fs::File::open(out) {
        let _ = df.sync_all();
    }
    let mut cleanup_err: Option<String> = None;
    for (bak, _) in &backups {
        if let Err(e) = fs::remove_file(bak) {
            // 백업 삭제 실패를 삼키고 성공이라고 보고하지 않는다 (#870).
            cleanup_err.get_or_insert_with(|| format!("백업 삭제 실패 {}: {e}", bak.display()));
        }
    }
    if let Some(e) = cleanup_err {
        return Err(e);
    }
    Ok(())
}

/// 제어문자를 그대로 터미널에 되찍지 않는다 (#870).
fn escape_ctl(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_control() {
            out.push_str(&format!("\\u{{{:x}}}", c as u32));
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
#[derive(Debug, Clone)]
struct SvgElem {
    tag: String,
    attrs: std::collections::BTreeMap<String, String>,
    text: String,
}

#[cfg(test)]
fn parse_svg_attrs(rest: &str) -> Result<std::collections::BTreeMap<String, String>, String> {
    let mut attrs = std::collections::BTreeMap::new();
    let chars: Vec<char> = rest.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i].is_whitespace() {
            i += 1;
            continue;
        }
        if !(chars[i].is_ascii_alphabetic() || chars[i] == '_' || chars[i] == ':') {
            return Err(format!("속성 이름이 잘못됨: {:?}", rest.trim()));
        }
        let start = i;
        while i < chars.len()
            && (chars[i].is_ascii_alphanumeric() || matches!(chars[i], '_' | ':' | '.' | '-'))
        {
            i += 1;
        }
        let name: String = chars[start..i].iter().collect();
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= chars.len() || chars[i] != '=' {
            return Err(format!("속성 {name} 에 = 가 없음"));
        }
        i += 1;
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        // 큰따옴표 속성만 받는다. `fill='#FF0000'` 꼴은 집계에서 빠지지 않게 거부한다 (#898).
        if i >= chars.len() || chars[i] != '"' {
            return Err(format!("속성 {name} 값이 큰따옴표가 아님"));
        }
        i += 1;
        let vstart = i;
        while i < chars.len() && chars[i] != '"' {
            if chars[i] == '<' || chars[i] == '>' {
                return Err(format!("속성 {name} 값에 꺾쇠가 있음"));
            }
            i += 1;
        }
        if i >= chars.len() {
            return Err(format!("속성 {name} 값의 닫는 따옴표가 없음"));
        }
        let value: String = chars[vstart..i].iter().collect();
        if attrs.insert(name.clone(), value).is_some() {
            return Err(format!("속성 {name} 이 중복됨"));
        }
        i += 1;
    }
    Ok(attrs)
}

#[cfg(test)]
fn parse_svg(svg: &str) -> Result<Vec<SvgElem>, String> {
    let mut elems: Vec<SvgElem> = Vec::new();
    let mut stack: Vec<String> = Vec::new();
    let mut i = 0usize;
    while let Some(rel) = svg[i..].find('<') {
        let lt = i + rel;
        let text_part = &svg[i..lt];
        if !text_part.trim().is_empty() {
            let top = stack.last().ok_or("루트 밖 텍스트가 있음")?;
            if top == "title" || top == "text" {
                let last = elems.last_mut().ok_or("텍스트를 담을 요소가 없음")?;
                last.text.push_str(text_part);
            } else {
                return Err(format!("요소 밖에 텍스트가 있음: {}", text_part.trim()));
            }
        }
        let gt_rel = svg[lt..].find('>').ok_or("닫히지 않은 태그")?;
        let gt = lt + gt_rel;
        let raw = &svg[lt..=gt];
        if let Some(close) = raw.strip_prefix("</") {
            let name = close.strip_suffix('>').ok_or("닫는 태그 형식 오류")?;
            if name.is_empty()
                || !name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                return Err(format!("닫는 태그 이름이 잘못됨: {raw}"));
            }
            let top = stack
                .pop()
                .ok_or_else(|| format!("닫는 태그가 너무 많음: {raw}"))?;
            if top != name {
                return Err(format!("태그 짝이 맞지 않음: </{name}> vs <{top}>"));
            }
        } else if raw.starts_with("<!--") || raw.starts_with("<?") || raw.starts_with("<!") {
            return Err(format!("SVG 에 허용하지 않는 선언·주석: {raw}"));
        } else {
            let inner = &raw[1..raw.len() - 1];
            let trimmed_end = inner.trim_end();
            let (body, self_closing) = if let Some(b) = trimmed_end.strip_suffix('/') {
                (b.trim_end(), true)
            } else {
                (inner, false)
            };
            let name_len = body
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .count();
            if name_len == 0 {
                return Err(format!("태그 이름이 없음: {raw}"));
            }
            let tag = &body[..name_len];
            if !tag.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
                return Err(format!("태그 이름이 잘못됨: {raw}"));
            }
            let attrs = parse_svg_attrs(&body[name_len..])?;
            elems.push(SvgElem {
                tag: tag.to_string(),
                attrs,
                text: String::new(),
            });
            if !self_closing {
                stack.push(tag.to_string());
            }
        }
        i = gt + 1;
    }
    if !svg[i..].trim().is_empty() {
        return Err("SVG 끝에 태그 밖 텍스트가 있음".to_string());
    }
    if !stack.is_empty() {
        return Err(format!("닫히지 않은 태그: <{}>", stack[stack.len() - 1]));
    }
    Ok(elems)
}

#[cfg(test)]
fn relative_luminance(hex: &str) -> Result<f64, String> {
    let Some(h) = hex.strip_prefix('#') else {
        return Err(format!("6자리 16진수 색이어야 함: {hex}"));
    };
    if h.len() != 6 || !h.is_ascii() {
        return Err(format!("6자리 16진수 색이어야 함: {hex}"));
    }
    let chan = |i: usize| -> Result<f64, String> {
        let v = u8::from_str_radix(&h[i..i + 2], 16)
            .map_err(|e| format!("색상 채널 파싱 실패 ({hex}): {e}"))? as f64
            / 255.0;
        if v <= 0.04045 {
            Ok(v / 12.92)
        } else {
            Ok(((v + 0.055) / 1.055).powf(2.4))
        }
    };
    Ok(0.2126 * chan(0)? + 0.7152 * chan(2)? + 0.0722 * chan(4)?)
}

#[cfg(test)]
fn contrast_ratio(a: &str, b: &str) -> Result<f64, String> {
    let (la, lb) = (relative_luminance(a)?, relative_luminance(b)?);
    Ok((la.max(lb) + 0.05) / (la.min(lb) + 0.05))
}

#[cfg(test)]
const NUMERIC_ATTRS: &[&str] = &[
    "x",
    "y",
    "width",
    "height",
    "rx",
    "cx",
    "cy",
    "r",
    "stroke-width",
];

#[cfg(test)]
fn attrs_match(ge: &SvgElem, ae: &SvgElem) -> Result<(), String> {
    let gk: Vec<&String> = ge.attrs.keys().collect();
    let ak: Vec<&String> = ae.attrs.keys().collect();
    if gk != ak {
        return Err(format!(
            "<{}> 속성 집합이 생성기와 다름 (기대 {:?}, 실제 {:?})",
            ge.tag, gk, ak
        ));
    }
    for (k, gv) in &ge.attrs {
        let av = &ae.attrs[k];
        if NUMERIC_ATTRS.contains(&k.as_str()) {
            let same = match (gv.trim().parse::<f64>(), av.trim().parse::<f64>()) {
                (Ok(x), Ok(y)) => (x - y).abs() <= 1e-6,
                _ => gv == av,
            };
            if !same {
                return Err(format!(
                    "<{}> {k} 값이 다름: 기대 {gv:?}, 실제 {av:?}",
                    ge.tag
                ));
            }
        } else if gv != av {
            return Err(format!(
                "<{}> {k} 값이 다름: 기대 {gv:?}, 실제 {av:?}",
                ge.tag
            ));
        }
    }
    Ok(())
}

/// 외곽선화된 글자 패스가 깨지지 않았는지 본다 (#898).
#[cfg(test)]
fn validate_glyph_path(d: &str, max_coord: f64) -> Result<(), String> {
    static NUM_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    if !d.starts_with('M') {
        return Err("글자 패스가 M 으로 시작하지 않음".to_string());
    }
    if d.len() < 100 {
        return Err(format!("글자 패스가 너무 짧음 ({}자)", d.len()));
    }
    if !d.chars().all(|c| {
        c.is_ascii_digit()
            || matches!(
                c,
                'M' | 'm'
                    | 'Z'
                    | 'z'
                    | 'L'
                    | 'l'
                    | 'H'
                    | 'h'
                    | 'V'
                    | 'v'
                    | 'C'
                    | 'c'
                    | 'S'
                    | 's'
                    | 'Q'
                    | 'q'
                    | 'T'
                    | 't'
                    | 'A'
                    | 'a'
                    | 'e'
                    | 'E'
                    | '+'
                    | '-'
                    | '.'
                    | ','
                    | ' '
                    | '\n'
                    | '\t'
                    | '\r'
            )
    }) {
        return Err("글자 패스에 허용하지 않는 문자가 있음".to_string());
    }
    let num_re = NUM_RE.get_or_init(|| {
        regex::Regex::new(r"[+-]?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?").expect("valid number regex")
    });
    let stripped = num_re.replace_all(d, "");
    if stripped.contains(['e', 'E']) {
        return Err("글자 패스에 잘못된 지수 표기가 있음".to_string());
    }
    let mut count = 0usize;
    for m in num_re.find_iter(d) {
        let n: f64 = m.as_str().parse().map_err(|_| "글자 패스의 숫자가 아님")?;
        if !n.is_finite() || n < -100.0 || n > max_coord {
            return Err(format!("글자 패스 좌표가 범위를 벗어남: {n}"));
        }
        count += 1;
    }
    if count < 20 {
        return Err("글자 패스의 좌표가 너무 적음".to_string());
    }
    Ok(())
}

/// 저장소의 `assets/*.svg` 를 생성기 출력과 요소 단위로 대조한다 (#786, #898).
///
/// 접근성 이름·크기·요소 순서·기하(패스 `d` 좌표, 사각형 위치·크기)·요소별 색·투명도·추가 요소 금지·
/// 실제 자산 색으로 계산한 명암비(WCAG AA)를 본다.
#[cfg(test)]
fn validate_asset(kind: &str, asset: &str, generated: &str) -> Result<(), String> {
    let a_elems = parse_svg(asset)?;
    let g_elems = parse_svg(generated)?;
    let forbidden = [
        "style",
        "opacity",
        "fill-opacity",
        "stroke-opacity",
        "visibility",
        "display",
        "filter",
        "mask",
        "clip-path",
        "class",
        "id",
    ];
    for e in &a_elems {
        for k in e.attrs.keys() {
            if forbidden.contains(&k.as_str()) {
                return Err(format!("<{}> 에 허용하지 않는 속성 {k}", e.tag));
            }
        }
    }
    let mut ai = 0usize;
    for ge in &g_elems {
        let ae = a_elems
            .get(ai)
            .ok_or_else(|| format!("자산에 <{}> 요소가 부족함", ge.tag))?;
        if ge.tag == "text" {
            // 생성기의 <text> 는 자산에서 외곽선화된 <path d fill> 이다.
            if ae.tag != "path" {
                return Err(format!("<text> 자리의 요소가 path 가 아님: <{}>", ae.tag));
            }
            if ae.attrs.len() != 2 || !ae.attrs.contains_key("d") || !ae.attrs.contains_key("fill")
            {
                return Err(format!("글자 패스 속성이 d·fill 이 아님: {:?}", ae.attrs));
            }
            let gfill = ge.attrs.get("fill").ok_or("생성기 text 에 fill 이 없음")?;
            if ae.attrs.get("fill") != Some(gfill) {
                return Err(format!(
                    "글자 패스 색이 생성기와 다름: 기대 {gfill:?}, 실제 {:?}",
                    ae.attrs.get("fill")
                ));
            }
            let gx = ge
                .attrs
                .get("x")
                .and_then(|v| v.trim().parse::<f64>().ok())
                .unwrap_or(1400.0);
            let max_coord = if gx <= 100.0 { 100.0 } else { 1400.0 };
            validate_glyph_path(
                ae.attrs.get("d").map(String::as_str).unwrap_or(""),
                max_coord,
            )?;
            ai += 1;
            continue;
        }
        if ae.tag != ge.tag {
            return Err(format!(
                "요소 순서·종류가 생성기와 다름: 기대 <{}>, 실제 <{}>",
                ge.tag, ae.tag
            ));
        }
        attrs_match(ge, ae)?;
        if ge.tag == "title" && ge.text.trim() != ae.text.trim() {
            return Err(format!(
                "title 텍스트가 다름: 기대 {:?}, 실제 {:?}",
                ge.text.trim(),
                ae.text.trim()
            ));
        }
        ai += 1;
    }
    if ai != a_elems.len() {
        return Err(format!(
            "자산에 생성기 밖 요소가 {}개 더 있음",
            a_elems.len() - ai
        ));
    }

    // 실제 자산 요소에서 색을 읽어 명암비를 계산한다 (#898).
    let rect_fills: Vec<&str> = a_elems
        .iter()
        .filter(|e| e.tag == "rect")
        .filter_map(|e| e.attrs.get("fill").map(String::as_str))
        .collect();
    let glyph_fills: Vec<&str> = a_elems
        .iter()
        .filter(|e| e.tag == "path" && e.attrs.contains_key("fill"))
        .filter_map(|e| e.attrs.get("fill").map(String::as_str))
        .collect();
    let stroke = a_elems
        .iter()
        .filter(|e| e.tag == "g")
        .find_map(|e| e.attrs.get("stroke").map(String::as_str))
        .ok_or("자산에 stroke 를 가진 g 가 없음")?;
    let accent = a_elems
        .iter()
        .filter(|e| e.tag == "g")
        .filter_map(|e| e.attrs.get("fill").map(String::as_str))
        .find(|f| *f != "none")
        .ok_or("자산에 강조색 g 가 없음")?;
    let check = |fg: &str, bg: &str, label: &str| -> Result<(), String> {
        let ratio = contrast_ratio(fg, bg)?;
        if ratio < 4.5 {
            Err(format!(
                "{kind}: {label} 대비 부족 ({fg} on {bg}, {ratio:.2}:1 < 4.5:1)"
            ))
        } else {
            Ok(())
        }
    };
    if kind.starts_with("banner") {
        if rect_fills.len() < 3 || glyph_fills.len() < 3 {
            return Err(format!(
                "{kind}: 사각형·글자 패스 수가 부족함 (rect {}, glyph {})",
                rect_fills.len(),
                glyph_fills.len()
            ));
        }
        let bg = rect_fills[0];
        let tile = rect_fills[1];
        let bar = rect_fills[2];
        check(glyph_fills[1], bg, "제목")?;
        check(glyph_fills[2], bg, "부제")?;
        check(bar, bg, "강조 막대")?;
        check(glyph_fills[0], tile, "상징 글자")?;
        check(accent, tile, "강조 상징")?;
    } else {
        if rect_fills.is_empty() || glyph_fills.is_empty() {
            return Err(format!("{kind}: 사각형·글자 패스가 없음"));
        }
        let tile = rect_fills[0];
        check(glyph_fills[0], tile, "상징 글자")?;
        check(stroke, tile, "저울 선")?;
        check(accent, tile, "강조 상징")?;
    }
    Ok(())
}

pub fn run(args: &[String]) -> i32 {
    // `--` 뒤는 옵션으로 해석하지 않는다. 대시로 시작하는 출력 디렉터리를 쓸 수 있다 (#898).
    let mut help = false;
    let mut end_opts = false;
    let mut positional: Vec<&String> = Vec::new();
    let mut unknown: Vec<&String> = Vec::new();
    for a in args {
        if !end_opts && a == "--" {
            end_opts = true;
            continue;
        }
        if !end_opts && (a == "-h" || a == "--help") {
            help = true;
            continue;
        }
        if !end_opts && a.starts_with('-') {
            unknown.push(a);
            continue;
        }
        positional.push(a);
    }
    if help {
        // 명시적 도움말은 표준 출력으로 낸다 (#870).
        println!("usage: klaw-tools make-brand [--] <out-dir>");
        // -h 뒤에 여분 인자가 붙은 호출은 사용법만 찍고 성공으로 끝내지 않는다.
        return if args.len() == 1 { 0 } else { 2 };
    }
    if !unknown.is_empty() {
        eprintln!("make-brand: 알 수 없는 인자: {}", escape_ctl(unknown[0]));
        return 2;
    }
    if positional.len() != 1 {
        eprintln!("usage: klaw-tools make-brand [--] <out-dir>");
        return 2;
    }
    if positional[0].is_empty() {
        // 빈 문자열 출력 디렉터리가 현재 디렉터리에 조용히 쓰지 않게 한다 (#870).
        eprintln!("make-brand: 출력 디렉터리 경로가 비어 있습니다");
        return 2;
    }
    let out = Path::new(positional[0]);
    if let Err(e) = fs::create_dir_all(out) {
        eprintln!("make-brand: 디렉터리 생성 실패: {e}");
        return 1;
    }
    let files = [
        ("logo.svg", logo_svg()),
        ("banner-light.svg", banner_svg(false)),
        ("banner-dark.svg", banner_svg(true)),
    ];
    if let Err(e) = write_all(out, &files) {
        eprintln!("make-brand: {e}");
        return 1;
    }
    println!(
        "make-brand: {} 에 logo.svg, banner-light.svg, banner-dark.svg 생성 완료",
        out.display()
    );
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("klaw_brand_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        p
    }

    #[test]
    fn commit_temps_rolls_back_on_rename_failure() {
        let dir = tmp("rollback");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a.svg"), "old-a").unwrap();
        fs::write(dir.join("b.svg"), "old-b").unwrap();
        let tmp_a = dir.join(".a.svg.tmp-test");
        fs::write(&tmp_a, "new-a").unwrap();
        // 두 번째 임시 파일이 없어 이름 바꾸기가 중간에 실패한다.
        let temps = vec![(tmp_a, "a.svg"), (dir.join(".b.svg.tmp-test"), "b.svg")];
        assert!(commit_temps(&dir, &temps).is_err());
        // 먼저 바꾼 a.svg 도 옛 내용으로 돌아오고 백업·임시 파일이 남지 않는다.
        assert_eq!(fs::read_to_string(dir.join("a.svg")).unwrap(), "old-a");
        assert_eq!(fs::read_to_string(dir.join("b.svg")).unwrap(), "old-b");
        let leftovers: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".tmp-") || n.contains(".bak-"))
            .collect();
        assert!(leftovers.is_empty(), "잔류 파일: {leftovers:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn generates_valid_svgs() {
        let l = logo_svg();
        assert!(l.starts_with("<svg ") && l.contains("klaw-lean4") && l.contains('§'));
        let bl = banner_svg(false);
        let bd = banner_svg(true);
        assert!(bl.contains("#FFFFFF") && bd.contains("#0D1117"));
    }

    fn replace_last(hay: &str, from: &str, to: &str) -> String {
        let idx = hay.rfind(from).expect("replace_last anchor");
        format!("{}{}{}", &hay[..idx], to, &hay[idx + from.len()..])
    }

    #[test]
    fn assets_match_generator_labels_and_colors() {
        // #786, #898: assets/*.svg 는 외곽선화한 배포본이라 생성기 출력과 글자 단위로는
        // 다르지만, 접근성 이름·요소 순서·기하·요소별 색·명암비는 생성기와 같아야 한다.
        let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
        let logo = fs::read_to_string(assets.join("logo.svg")).unwrap();
        validate_asset("logo", &logo, &logo_svg()).unwrap();
        assert!(!logo.contains("<text"), "배포본은 외곽선화돼 있어야 함");

        for (name, dark) in [("banner-light.svg", false), ("banner-dark.svg", true)] {
            let asset = fs::read_to_string(assets.join(name)).unwrap();
            validate_asset(name, &asset, &banner_svg(dark)).unwrap();
            assert!(
                !asset.contains("<text"),
                "{name}: 배포본은 외곽선화돼 있어야 함"
            );
        }
    }

    #[test]
    fn rejects_asset_color_swap_hidden_elements_and_geometry_changes() {
        let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
        let light = fs::read_to_string(assets.join("banner-light.svg")).unwrap();
        let gen_light = banner_svg(false);
        let logo = fs::read_to_string(assets.join("logo.svg")).unwrap();

        // 배경 rect fill 과 제목 패스 fill 교환 (#898): 색 집합은 그대로라도 거절해야 한다.
        let swapped = light
            .replacen(
                r##"<rect x="0.5" y="0.5" width="1279" height="259" rx="16" fill="#FFFFFF" stroke="#D0D7DE"/>"##,
                r##"<rect x="0.5" y="0.5" width="1279" height="259" rx="16" fill="#1B2536" stroke="#D0D7DE"/>"##,
                1,
            );
        let swapped = replace_last(&swapped, r##" fill="#1B2536"/>"##, r##" fill="#FFFFFF"/>"##);
        assert!(validate_asset("banner-light.svg", &swapped, &gen_light).is_err());

        // 투명도 0 으로 숨긴 요소를 잡는다.
        let hidden = replace_last(
            light.as_str(),
            r##" fill="#FFFFFF"/>"##,
            r##" fill="#FFFFFF" opacity="0"/>"##,
        );
        assert!(validate_asset("banner-light.svg", &hidden, &gen_light).is_err());

        // 저울 마크 패스 좌표 변경을 잡는다.
        let moved_mark = light.replacen(
            r##"<path d="M20 30 H80"/>"##,
            r##"<path d="M20 30 H70"/>"##,
            1,
        );
        assert!(validate_asset("banner-light.svg", &moved_mark, &gen_light).is_err());

        // 추가 요소를 잡는다.
        let extra = light.replacen(
            "</svg>",
            "<rect x=\"0\" y=\"0\" width=\"1\" height=\"1\"/>\n</svg>",
            1,
        );
        assert!(validate_asset("banner-light.svg", &extra, &gen_light).is_err());

        // 작은따옴표·style 속성으로 색을 숨기는 길을 잡는다.
        let single_quote = light.replacen(r##"fill="#C9A227""##, r##"fill='#C9A227'"##, 1);
        assert!(validate_asset("banner-light.svg", &single_quote, &gen_light).is_err());
        let styled = light.replacen(
            r##"fill="#C9A227""##,
            r##"style="fill:#FF0000" fill="#C9A227""##,
            1,
        );
        assert!(validate_asset("banner-light.svg", &styled, &gen_light).is_err());

        // 강조 막대 위치·크기 변경을 잡는다.
        let bar_pos = light.replacen(
            r##"x="441.89" y="56.0" width="40""##,
            r##"x="400.00" y="56.0" width="40""##,
            1,
        );
        assert!(validate_asset("banner-light.svg", &bar_pos, &gen_light).is_err());
        let bar_size = light.replacen(
            r##"x="441.89" y="56.0" width="40""##,
            r##"x="441.89" y="56.0" width="20""##,
            1,
        );
        assert!(validate_asset("banner-light.svg", &bar_size, &gen_light).is_err());

        // 깨진 글자 패스를 잡는다.
        let gstart = logo.rfind(r##"<path d=""##).unwrap();
        let marker = r##"" fill="#FFFFFF"/>"##;
        let gend = logo[gstart..].find(marker).unwrap() + gstart + marker.len();
        let broken_glyph = format!(
            "{}<path d=\"M0 0 L1 1\" fill=\"#FFFFFF\"/>{}",
            &logo[..gstart],
            &logo[gend..]
        );
        assert!(validate_asset("logo", &broken_glyph, &logo_svg()).is_err());

        // 지수 표기(1e9)나 100x100 로고 영역 밖으로 밀어낸 글자 패스, 비표준 색상 문자열을 패닉 없이 거절한다.
        let exp_glyph = format!(
            "{}<path d=\"M50 50 {}\" fill=\"#FFFFFF\"/>{}",
            &logo[..gstart],
            "L1e9 50 ".repeat(15),
            &logo[gend..]
        );
        assert!(validate_asset("logo", &exp_glyph, &logo_svg()).is_err());
        let offcanvas_logo_glyph = format!(
            "{}<path d=\"M500 500 {}\" fill=\"#FFFFFF\"/>{}",
            &logo[..gstart],
            "L520 520 ".repeat(15),
            &logo[gend..]
        );
        assert!(validate_asset("logo", &offcanvas_logo_glyph, &logo_svg()).is_err());
        assert!(relative_luminance("white").is_err());
        assert!(relative_luminance("FFFFFF").is_err());
        assert!(relative_luminance("#가123").is_err());
        assert!(contrast_ratio("#FFF", "#FFFFFF").is_err());
    }

    #[test]
    fn make_brand_accepts_double_dash_and_rejects_fifo_target() {
        use std::os::unix::fs::FileTypeExt;
        let dir = tmp("cli");
        fs::create_dir_all(&dir).unwrap();
        let fifo_dir = dir.join("fifo");
        fs::create_dir_all(&fifo_dir).unwrap();
        let fifo = fifo_dir.join("logo.svg");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if made {
            assert_eq!(run(&[fifo_dir.to_string_lossy().into_owned()]), 1);
            assert!(!fifo_dir.join("banner-light.svg").exists());
            assert!(fs::symlink_metadata(&fifo).unwrap().file_type().is_fifo());
        }

        let old = std::env::current_dir().unwrap();
        let work = dir.join("cwd");
        fs::create_dir_all(&work).unwrap();
        std::env::set_current_dir(&work).unwrap();
        let rc = run(&["--".into(), "-out".into()]);
        let created = work.join("-out").join("logo.svg").exists();
        std::env::set_current_dir(&old).unwrap();
        assert_eq!(rc, 0);
        assert!(created, "-- 뒤 대시 출력 디렉터리에 로고가 생성돼야 함");
        assert_eq!(run(&["-out".into()]), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn writes_three_files_and_help_with_extra_args_fails() {
        let dir = tmp("ok");
        assert_eq!(run(&[dir.to_string_lossy().into_owned()]), 0);
        for name in ["logo.svg", "banner-light.svg", "banner-dark.svg"] {
            assert!(dir.join(name).is_file(), "{name} 누락");
        }
        let leftovers: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "임시 파일이 남음: {leftovers:?}");

        assert_eq!(run(&["-h".into()]), 0);
        // -h 뒤 여분 인자는 성공(0)이 아니라 사용법 오류(2)다.
        assert_eq!(run(&["-h".into(), dir.to_string_lossy().into_owned()]), 2);
        assert_eq!(run(&[]), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn refuses_to_overwrite_symlink_target() {
        let dir = tmp("link");
        fs::create_dir_all(&dir).unwrap();
        let outside = dir.join("outside.txt");
        fs::write(&outside, "보존").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, dir.join("logo.svg")).unwrap();
            assert_eq!(run(&[dir.to_string_lossy().into_owned()]), 1);
            // 링크 대상은 그대로다.
            assert_eq!(fs::read_to_string(&outside).unwrap(), "보존");
            // 한 파일이라도 링크면 나머지 파일도 새로 쓰지 않는다.
            assert!(!dir.join("banner-light.svg").exists());
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reports_directory_creation_failure() {
        let dir = tmp("blocked");
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("not-a-dir");
        fs::write(&file, "x").unwrap();
        assert_eq!(run(&[file.to_string_lossy().into_owned()]), 1);
        let _ = fs::remove_dir_all(&dir);
    }
    #[test]
    fn empty_out_readonly_hardlink_and_mode_are_handled_870() {
        // 빈 문자열 출력 디렉터리는 현재 디렉터리에 쓰지 않는다.
        assert_eq!(run(&["".into()]), 2);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir = tmp("modes870");
            fs::create_dir_all(&dir).unwrap();
            // 0600 파일은 권한을 넓히지 않고 그대로 유지한다.
            fs::write(dir.join("logo.svg"), "old").unwrap();
            fs::set_permissions(dir.join("logo.svg"), fs::Permissions::from_mode(0o600)).unwrap();
            assert_eq!(run(&[dir.to_string_lossy().into_owned()]), 0);
            let mode = fs::metadata(dir.join("logo.svg"))
                .unwrap()
                .permissions()
                .mode()
                & 0o7777;
            assert_eq!(mode, 0o600, "기존 파일 권한을 보존한다");
            assert!(fs::read_to_string(dir.join("logo.svg"))
                .unwrap()
                .contains("<svg"));
            // 읽기 전용 파일은 경고 없이 교체하지 않는다.
            fs::set_permissions(dir.join("logo.svg"), fs::Permissions::from_mode(0o400)).unwrap();
            assert_eq!(run(&[dir.to_string_lossy().into_owned()]), 1);
            // 하드링크도 조용히 끊지 않는다.
            fs::set_permissions(dir.join("logo.svg"), fs::Permissions::from_mode(0o644)).unwrap();
            let other = dir.join("other.svg");
            fs::hard_link(dir.join("logo.svg"), &other).unwrap();
            assert_eq!(run(&[dir.to_string_lossy().into_owned()]), 1);
            fs::remove_file(&other).unwrap();
            // 예측 가능한 옛 임시 이름을 심볼릭 링크로 선점해도 따라가지 않는다.
            let victim = dir.join("victim.txt");
            fs::write(&victim, "보존").unwrap();
            let old_tmp = dir.join(format!(".banner-light.svg.tmp-{}", std::process::id()));
            std::os::unix::fs::symlink(&victim, &old_tmp).unwrap();
            assert_eq!(run(&[dir.to_string_lossy().into_owned()]), 0);
            assert_eq!(fs::read_to_string(&victim).unwrap(), "보존");
            assert!(fs::symlink_metadata(&old_tmp)
                .unwrap()
                .file_type()
                .is_symlink());
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn escape_ctl_hides_control_characters_870() {
        assert_eq!(escape_ctl("a\nb\u{1b}c"), "a\\u{a}b\\u{1b}c");
    }
}

//! README 배너와 로고(SVG) 생성기 (`scripts/make_brand.py` Rust 포팅, #366).
//!
//! 상징: 저울(법) + 기둥 자리의 §(조문). 수치는 넣지 않는다.
//! 사용: `klaw-tools make-brand <out-dir>`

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
<title>klaw-lean4</title>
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
    let acc = "#C9A227";
    let inktile = if dark { "#1F2A3C" } else { "#1B2536" };
    let x0 = 200.0;
    let ty = 55.0;
    let tx = x0 + 150.0 + 44.0;
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}" role="img" aria-label="klaw-lean4 — Korean Law Compiler &amp; Lean 4 Formal Verifier">
<title>klaw-lean4 — Korean Law Compiler &amp; Lean 4 Formal Verifier</title>
<rect x="0.5" y="0.5" width="{}" height="{}" rx="16" fill="{bg}" stroke="{border}"/>
<g transform="translate({x0:.2} {ty:.2}) scale(1.5)">
{}
</g>
<rect x="{tx:.2}" y="{}" width="40" height="4" rx="2" fill="{acc}"/>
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

pub fn run(args: &[String]) -> i32 {
    if args.len() != 1 || args[0] == "-h" || args[0] == "--help" {
        eprintln!("usage: klaw-tools make-brand <out-dir>");
        return if args.first().map(String::as_str) == Some("-h")
            || args.first().map(String::as_str) == Some("--help")
        {
            0
        } else {
            2
        };
    }
    let out = Path::new(&args[0]);
    if let Err(e) = fs::create_dir_all(out) {
        eprintln!("make-brand: 디렉터리 생성 실패: {e}");
        return 1;
    }
    for (name, content) in [
        ("logo.svg", logo_svg()),
        ("banner-light.svg", banner_svg(false)),
        ("banner-dark.svg", banner_svg(true)),
    ] {
        if let Err(e) = fs::write(out.join(name), content) {
            eprintln!("make-brand: {name} 쓰기 실패: {e}");
            return 1;
        }
    }
    println!("make-brand: {} 에 logo.svg, banner-light.svg, banner-dark.svg 생성 완료", out.display());
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_valid_svgs() {
        let l = logo_svg();
        assert!(l.starts_with("<svg ") && l.contains("klaw-lean4") && l.contains('§'));
        let bl = banner_svg(false);
        let bd = banner_svg(true);
        assert!(bl.contains("#FFFFFF") && bd.contains("#0D1117"));
    }
}

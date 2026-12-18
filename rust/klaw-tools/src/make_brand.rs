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

/// 세 SVG 를 한꺼번에 임시 파일로 쓴 뒤 이름을 바꿔, 중간 실패로 앞 파일만 바뀐 상태를 남기지 않는다.
/// 이름 바꾸기 단계에서 실패하면 이미 바꾼 파일을 백업으로 되돌린다.
/// 출력 파일이 심볼릭 링크면 링크 대상을 덮어쓰지 않고 거부한다.
fn write_all(out: &Path, files: &[(&str, String)]) -> Result<(), String> {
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
            _ => {}
        }
    }
    let mut temps: Vec<(std::path::PathBuf, &str)> = Vec::with_capacity(files.len());
    for (name, content) in files {
        let tmp = out.join(format!(".{name}.tmp-{}", std::process::id()));
        if let Err(e) = fs::write(&tmp, content) {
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

/// 임시 파일들을 제자리로 옮긴다. 기존 파일은 먼저 백업으로 비켜 두고,
/// 중간에 실패하면 이미 옮긴 파일을 지우고 백업을 되돌려 부분 상태를 남기지 않는다.
fn commit_temps(out: &Path, temps: &[(std::path::PathBuf, &str)]) -> Result<(), String> {
    // (백업 경로, 이름) — 기존 파일이 있던 것만.
    let mut backups: Vec<(std::path::PathBuf, &str)> = Vec::new();
    let restore = |backups: &[(std::path::PathBuf, &str)], placed: &[&str]| {
        for name in placed {
            let _ = fs::remove_file(out.join(name));
        }
        for (bak, name) in backups {
            let _ = fs::rename(bak, out.join(name));
        }
    };
    for (_, name) in temps {
        let target = out.join(name);
        if fs::symlink_metadata(&target).is_ok() {
            let bak = out.join(format!(".{name}.bak-{}", std::process::id()));
            if let Err(e) = fs::rename(&target, &bak) {
                restore(&backups, &[]);
                for (p, _) in temps {
                    let _ = fs::remove_file(p);
                }
                return Err(format!("{name} 백업 실패: {e}"));
            }
            backups.push((bak, name));
        }
    }
    let mut placed: Vec<&str> = Vec::new();
    for (tmp, name) in temps {
        if let Err(e) = fs::rename(tmp, out.join(name)) {
            restore(&backups, &placed);
            for (p, _) in temps {
                let _ = fs::remove_file(p);
            }
            return Err(format!("{name} 이름 바꾸기 실패: {e}"));
        }
        placed.push(name);
    }
    for (bak, _) in &backups {
        let _ = fs::remove_file(bak);
    }
    Ok(())
}

pub fn run(args: &[String]) -> i32 {
    let help = args.iter().any(|a| a == "-h" || a == "--help");
    if help {
        eprintln!("usage: klaw-tools make-brand <out-dir>");
        // -h 뒤에 여분 인자가 붙은 호출은 사용법만 찍고 성공으로 끝내지 않는다.
        return if args.len() == 1 { 0 } else { 2 };
    }
    let positional: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    let unknown: Vec<&String> = args.iter().filter(|a| a.starts_with('-')).collect();
    if !unknown.is_empty() {
        eprintln!("make-brand: 알 수 없는 인자: {}", unknown[0]);
        return 2;
    }
    if positional.len() != 1 {
        eprintln!("usage: klaw-tools make-brand <out-dir>");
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
        let temps = vec![
            (tmp_a, "a.svg"),
            (dir.join(".b.svg.tmp-test"), "b.svg"),
        ];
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

    fn extract_attr<'a>(svg: &'a str, attr: &str) -> &'a str {
        let key = format!("{attr}=\"");
        svg.split(&key)
            .nth(1)
            .and_then(|s| s.split('"').next())
            .unwrap_or("")
    }

    fn extract_title(svg: &str) -> &str {
        svg.split("<title>")
            .nth(1)
            .and_then(|s| s.split("</title>").next())
            .unwrap_or("")
    }

    fn extract_hex_colors(svg: &str, attr: &str) -> std::collections::BTreeSet<String> {
        let key = format!("{attr}=\"#");
        let mut out = std::collections::BTreeSet::new();
        for part in svg.split(&key).skip(1) {
            if let Some(hex) = part.split('"').next() {
                out.insert(format!("#{}", hex.to_uppercase()));
            }
        }
        out
    }

    fn relative_luminance(hex: &str) -> f64 {
        let h = hex.trim_start_matches('#');
        assert_eq!(h.len(), 6, "6자리 16진수 색이어야 함: {hex}");
        let chan = |i: usize| -> f64 {
            let v = u8::from_str_radix(&h[i..i + 2], 16).unwrap() as f64 / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * chan(0) + 0.7152 * chan(2) + 0.0722 * chan(4)
    }

    fn contrast_ratio(a: &str, b: &str) -> f64 {
        let (la, lb) = (relative_luminance(a), relative_luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    #[test]
    fn assets_match_generator_labels_and_colors() {
        // #786: assets/*.svg 는 외곽선화한 배포본이라 생성기 출력과 글자 단위로는
        // 다르지만, 접근성 이름·크기·배치 좌표·전체 색상 팔레트·명암비는 생성기와 같아야 한다.
        let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
        let logo = fs::read_to_string(assets.join("logo.svg")).unwrap();
        let gen_logo = logo_svg();
        for attr in ["viewBox", "width", "height", "aria-label"] {
            assert_eq!(extract_attr(&logo, attr), extract_attr(&gen_logo, attr), "logo.svg {attr}");
        }
        assert_eq!(extract_title(&logo), extract_title(&gen_logo), "logo.svg title");
        assert_eq!(extract_title(&logo), extract_attr(&logo, "aria-label"), "logo.svg title/aria-label");
        assert_eq!(extract_hex_colors(&logo, "fill"), extract_hex_colors(&gen_logo, "fill"), "logo.svg fills");
        assert_eq!(extract_hex_colors(&logo, "stroke"), extract_hex_colors(&gen_logo, "stroke"), "logo.svg strokes");
        assert!(!logo.contains("<text"), "배포본은 외곽선화돼 있어야 함");

        for (name, dark) in [("banner-light.svg", false), ("banner-dark.svg", true)] {
            let asset = fs::read_to_string(assets.join(name)).unwrap();
            let generated = banner_svg(dark);
            for attr in ["viewBox", "width", "height", "aria-label"] {
                assert_eq!(extract_attr(&asset, attr), extract_attr(&generated, attr), "{name} {attr}");
            }
            assert_eq!(extract_title(&asset), extract_title(&generated), "{name} title");
            assert_eq!(extract_title(&asset), extract_attr(&asset, "aria-label"), "{name} title/aria-label");
            assert!(
                !asset.contains("<text"),
                "{name}: 배포본은 외곽선화돼 있어야 함"
            );
            assert_eq!(
                extract_attr(&asset, "transform"),
                extract_attr(&generated, "transform"),
                "{name} transform"
            );
            assert_eq!(
                extract_hex_colors(&asset, "fill"),
                extract_hex_colors(&generated, "fill"),
                "{name} fills"
            );
            assert_eq!(
                extract_hex_colors(&asset, "stroke"),
                extract_hex_colors(&generated, "stroke"),
                "{name} strokes"
            );
            // 강조 막대 위치·색과 배경 대비(WCAG AA >= 4.5:1) 확인.
            let bar = if dark { "#C9A227" } else { "#8A6D1B" };
            let bg = if dark { "#0D1117" } else { "#FFFFFF" };
            assert!(
                generated.contains(&format!("x=\"441.89\" y=\"56\" width=\"40\" height=\"4\" rx=\"2\" fill=\"{bar}\"")),
                "{name} generated bar"
            );
            assert!(
                asset.contains(&format!("x=\"441.89\"")) && asset.contains(&format!("rx=\"2\" fill=\"{bar}\"")),
                "{name} asset bar"
            );
            let ratio = contrast_ratio(bg, bar);
            assert!(ratio >= 4.5, "{name}: 강조 막대 대비 부족 ({ratio:.2}:1 < 4.5:1)");
        }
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
}

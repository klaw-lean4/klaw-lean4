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

/// 세 SVG 를 한꺼번에 임시 파일로 쓴 뒤 이름을 바꿔, 중간 실패로 앞 파일만 바뀐 상태를 남기지 않는다.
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
    for (tmp, name) in &temps {
        if let Err(e) = fs::rename(tmp, out.join(name)) {
            for (p, _) in &temps {
                let _ = fs::remove_file(p);
            }
            return Err(format!("{name} 이름 바꾸기 실패: {e}"));
        }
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
    fn generates_valid_svgs() {
        let l = logo_svg();
        assert!(l.starts_with("<svg ") && l.contains("klaw-lean4") && l.contains('§'));
        let bl = banner_svg(false);
        let bd = banner_svg(true);
        assert!(bl.contains("#FFFFFF") && bd.contains("#0D1117"));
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

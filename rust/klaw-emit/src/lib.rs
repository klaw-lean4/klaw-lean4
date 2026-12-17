//! `ksem/klawc.py` 4단계(emit)의 Rust 포팅: 구조 Lean 모듈(`Laws/B*.lean`, `Refs/R*.lean`)과
//! 커널 복사본, `lakefile.toml`, `lean-toolchain`, `lake-manifest.json` 을 쓴다.
//!
//! 내용이 같은 파일은 건드리지 않는다(`write_if_changed`: lake 증분 빌드가 기대는 성질).
//! 결정적 코드만 쓴다.

pub mod pyval;
pub mod checks;

use md5::Md5;
use pyval::{divmod1000, json_str, py_cmp, py_eq, V, R};
use rayon::prelude::*;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

pub const LAW_BUCKETS: u64 = 128;
pub const REF_BUCKETS: u64 = 128;
/// 한 정리가 한꺼번에 닫는 인용 묶음(`RefGroup`) 수 (`#456` GPU-D).
pub const REF_CHUNK_GROUPS: usize = 256;
pub const MAX_LAW_BUCKET_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_REF_BUCKET_BYTES: usize = 2 * 1024 * 1024;
const LEAN_LIST_LEAF: usize = 32;
const WINDOW: usize = 256;
/// emit 이 읽지 않는 큰 값: 건너뛰어 메모리와 시간을 아낀다.
/// 법령 dict 에서 emit 이 읽는 키는 id, context, name, kind, effective, sha256, articles[].{code, deleted, paras[].{no, deleted, items[].{no, subs[].no}}}, annexes[].{kind, code} 뿐이다.
const LAW_SKIP: &[&str] = &["text", "title", "fine_text", "addendum", "addendum_date", "file", "org"];
/// 인용에서 emit 이 읽는 키는 status, src, dst, dst_name, src_art, dst_art, dst_para, dst_item, dst_mok 뿐이다.
const REF_SKIP: &[&str] = &["quote", "alts", "src_name"];

const LAKEFILE: &str = "name = \"klawc\"\ndefaultTargets = [\"KLawC\"]\n\n[[lean_lib]]\nname = \"KLawC\"\ndefaultFacets = [\"leanArts\"]\n";
const TOOLCHAIN: &str = "leanprover/lean4:v4.35.0\n";
const LAKE_MANIFEST: &str = "{\"version\": \"1.3.0\",\n \"packagesDir\": \".lake/packages\",\n \"packages\": [],\n \"name\": \"klawc\",\n \"lakeDir\": \".lake\",\n \"fixedToolchain\": false}\n";

const LAW_HEAD: &str = "import KLawC.Core.Refs\nset_option linter.all false\nset_option maxRecDepth 100000\n\nnamespace KLawC.Laws\nopen KLawC\n";
const LAW_TAIL: &str = "\nend KLawC.Laws\n";
const REF_HEAD_PRE: &str = "import KLawC.Core.Refs";
const REF_HEAD_SUF: &str = "\nset_option linter.all false\nset_option maxRecDepth 100000\n\n/-! 인용과 구조 결함 검증 버킷. 생성됨: 손으로 고치지 말 것. -/\nnamespace KLawC.Refs\nopen KLawC KLawC.Laws\n";
const REF_TAIL: &str = "\nend KLawC.Refs\n";

const FAULT_KEY_FIELDS: [&str; 11] =
    ["kind", "art", "para", "item", "dst", "dst_art", "dst_para", "dst_item", "dst_mok", "annex_kind", "annex_code"];

// ------------------------------------------------------------ 파일 쓰기

/// 파이썬 텍스트 모드 읽기(newline=None): `\r\n`, 홀로 선 `\r` 은 `\n` 이 된다.
fn universal_newlines(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.contains('\r') {
        return s.into();
    }
    s.replace("\r\n", "\n").replace('\r', "\n").into()
}

fn read_text(path: &Path) -> std::io::Result<String> {
    let b = fs::read(path)?;
    let s = String::from_utf8(b).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, format!("UnicodeDecodeError: {}", e)))?;
    Ok(universal_newlines(&s).into_owned())
}

/// `write_if_changed(path, text)`: 내용이 같으면(텍스트 모드로 읽은 내용) 파일을 건드리지 않고 false.
pub fn write_if_changed(path: &Path, text: &str) -> R<bool> {
    let ctx = |e: std::io::Error| format!("{}: {}", path.display(), e);
    match fs::read(path) {
        Ok(b) => {
            let s = std::str::from_utf8(&b).map_err(|e| format!("{}: UnicodeDecodeError: {}", path.display(), e))?;
            if universal_newlines(s) == text {
                return Ok(false);
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(ctx(e)),
    }
    if let Some(d) = path.parent() {
        fs::create_dir_all(d).map_err(ctx)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    fs::write(&tmp, text.as_bytes()).map_err(ctx)?;
    fs::rename(&tmp, path).map_err(ctx)?;
    Ok(true)
}

/// `_prune_stale_lean`: `.lean` 으로 끝나고 keep 에 없는 것을 지운다(실패는 무시).
pub(crate) fn prune_stale_lean(dir: &Path, keep: &HashSet<String>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let name = e.file_name();
        if name
            .to_str()
            .is_some_and(|s| s.ends_with(".lean") && !keep.contains(s))
        {
            let _ = fs::remove_file(e.path());
        }
    }
}

/// `kernel_tree()`: (상대경로, 내용). Core.lean, Theories.lean, AuditCmd.lean, 그리고 Core/, Theories/ 의 *.lean 이름순.
pub fn kernel_tree(src: &Path) -> R<Vec<(String, String)>> {
    let mut out = Vec::new();
    let rd = |p: &Path| read_text(p).map_err(|e| format!("{}: {}", p.display(), e));
    for rel in ["Core.lean", "Theories.lean", "AuditCmd.lean"] {
        out.push((rel.to_string(), rd(&src.join(rel))?));
    }
    for sub in ["Core", "Theories"] {
        let d = src.join(sub);
        let mut names: Vec<String> = fs::read_dir(&d)
            .map_err(|e| format!("{}: {}", d.display(), e))?
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        for fname in names {
            if fname.ends_with(".lean") {
                out.push((format!("{}/{}", sub, fname), rd(&d.join(&fname))?));
            }
        }
    }
    Ok(out)
}

// ------------------------------------------------------------ 이름과 문서 주석

/// `lean_ident(law_id)`: "L" + str(id), [0-9A-Za-z_] 밖의 글자(코드포인트)는 "_".
/// 비-ASCII·구분자 문자가 치환된 경우에만 `_h{sha256[:8]}` 를 붙여 충돌을 막는다 (#410).
pub fn lean_ident(v: &V) -> String {
    let s = v.to_py_str();
    let mut o = String::with_capacity(s.len() + 12);
    let mut sanitized = false;
    o.push('L');
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            o.push(c);
        } else {
            o.push('_');
            sanitized = true;
        }
    }
    if sanitized {
        let h = hex(&Sha256::digest(s.as_bytes()));
        o.push_str("_h");
        o.push_str(&h[..8]);
    }
    o
}

/// Lean 문서 주석 안에서 주석을 닫거나 여는 `-/`, `/-` 를 깨뜨린다.
pub(crate) fn lean_doc_text(s: &str) -> String {
    s.replace("/-", "/ -").replace("-/", "- /")
}

/// `lean_doc(t)`: `(t or "").replace("/-", "/ -").replace("-/", "- /")`
pub fn lean_doc(v: Option<&V>) -> R<String> {
    match v {
        None => Err("KeyError".into()),
        Some(v) if !v.truthy() => Ok(String::new()),
        Some(V::Str(s)) => Ok(lean_doc_text(s)),
        Some(v) => Err(format!("AttributeError: '{}' object has no attribute 'replace'", v.type_name())),
    }
}

/// Lean `Nat` 리터럴 자리에 끼워 넣는 값은 10진 비음수 정수 글자만 허용한다.
/// 문자열이 Lean 식(예: `0 ∨ True`)으로 주입되는 것을 막는다.
pub(crate) fn nat_text(v: &V, what: &str) -> R<String> {
    let t = match v {
        V::Int(s) | V::Str(s) => s.clone(),
        _ => return Err(format!("TypeError: {} 는 Nat 정수가 아니다 ({})", what, v.type_name())),
    };
    if t.is_empty() || !t.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("ValueError: {} 는 10진 비음수 정수가 아니다: {:?}", what, t));
    }
    Ok(t)
}

/// Lean `Span` 생성자(`.days`, `.months`, `.years`)에 허용된 단위만 받는다.
fn span_unit_text(v: &V) -> R<&str> {
    match v {
        V::Str(s) if matches!(s.as_str(), "days" | "months" | "years") => Ok(s.as_str()),
        _ => Err(format!("ValueError: 기간 단위가 days·months·years 가 아니다: {}", v.to_py_str())),
    }
}

/// `artlabel(code)`
fn artlabel(v: &V) -> R<String> {
    let t = match v {
        V::Int(s) => s.clone(),
        V::Bool(b) => (*b as u8).to_string(),
        _ => return Err(format!("TypeError: divmod on {}", v.type_name())),
    };
    let (n, b) = divmod1000(&t);
    Ok(if b != 0 { format!("제{}조의{}", n, b) } else { format!("제{}조", n) })
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{:02x}", x)).collect()
}

/// `fault_key(f, seen)`
fn fault_key(f: &V, seen: &mut HashMap<String, u32>) -> String {
    let vals = V::List(FAULT_KEY_FIELDS.iter().map(|k| f.get(k).cloned().unwrap_or(V::Null)).collect());
    let mut j = String::new();
    vals.json(&mut j);
    let h = hex(&Sha256::digest(j.as_bytes()))[..8].to_string();
    let n = seen.entry(h.clone()).or_insert(0);
    *n += 1;
    if *n == 1 {
        h
    } else {
        format!("{}_{}", h, n)
    }
}

// ------------------------------------------------------------ 목록 리터럴

/// `(cN (nat_lit x0) (cN (nat_lit x1) … nilN))` 꼴. 파이썬은 뒤에서부터 감싸며, 뒤에서 i번째 원소 뒤에 sep(i) 가 온다.
fn leaf_list<T>(xs: &[T], nil: &str, every: usize, nl: &str, head: impl Fn(&mut String, &T) -> R<()>) -> R<String> {
    let n = xs.len();
    let mut s = String::new();
    for (j, x) in xs.iter().enumerate() {
        head(&mut s, x)?;
        let i = n - j;
        if i % every == 0 {
            s.push_str(nl);
        } else {
            s.push(' ');
        }
    }
    s.push_str(nil);
    for _ in 0..n {
        s.push(')');
    }
    Ok(s)
}

fn nat(s: &mut String, v: &V) -> R<()> {
    s.push_str("(nat_lit ");
    s.push_str(&nat_text(v, "nat")?);
    s.push(')');
    Ok(())
}

fn emit_list_n(xs: &[&V]) -> R<String> {
    if xs.is_empty() {
        return Ok("nilN".into());
    }
    if xs.len() <= LEAN_LIST_LEAF {
        return leaf_list(xs, "nilN", 8, "\n      ", |s, x| {
            s.push_str("(cN ");
            nat(s, x)
        });
    }
    let m = xs.len() / 2;
    Ok(format!("(appN\n      {}\n      {})", emit_list_n(&xs[..m])?, emit_list_n(&xs[m..])?))
}

fn emit_list_p2(xs: &[(&V, &V)]) -> R<String> {
    if xs.is_empty() {
        return Ok("nilP2".into());
    }
    if xs.len() <= LEAN_LIST_LEAF {
        return leaf_list(xs, "nilP2", 4, "\n      ", |s, (x, y)| {
            s.push_str("(cP2 ");
            nat(s, x)?;
            s.push(' ');
            nat(s, y)
        });
    }
    let m = xs.len() / 2;
    Ok(format!("(appP2\n      {}\n      {})", emit_list_p2(&xs[..m])?, emit_list_p2(&xs[m..])?))
}

fn emit_list_p3(xs: &[(&V, &V, &V)]) -> R<String> {
    if xs.is_empty() {
        return Ok("nilP3".into());
    }
    if xs.len() <= LEAN_LIST_LEAF {
        return leaf_list(xs, "nilP3", 4, "\n      ", |s, (x, y, z)| {
            s.push_str("(cP3 ");
            nat(s, x)?;
            s.push(' ');
            nat(s, y)?;
            s.push(' ');
            nat(s, z)
        });
    }
    let m = xs.len() / 2;
    Ok(format!("(appP3\n      {}\n      {})", emit_list_p3(&xs[..m])?, emit_list_p3(&xs[m..])?))
}

/// 인용 하나. r5 는 `(nat_lit src_art) (nat_lit dst_art) (nat_lit dst_para) (nat_lit dst_item) (nat_lit dst_mok)` 을
/// 미리 만든 글자(값 다섯 개를 따로 들고 있지 않아 메모리를 아낀다).
/// `sort_key` 는 `(dst_art, src_art, dst_para, dst_item, dst_mok)` 의 정밀 자연수 정렬 키로,
/// `Core/Refs.lean` 의 `mergeTree`(`checkRefsSorted`) 단일 패스 검증을 위해 수신 조문 오름차순으로 정렬하는 데 쓴다.
struct Ref {
    dst: V,
    sort_key: [(usize, String); 5],
    r5: String,
}

fn nat_sort_key(v: &V) -> (usize, String) {
    let mut raw = String::new();
    v.py_str(&mut raw);
    let trimmed = raw.trim_start_matches('0');
    (trimmed.len(), trimmed.to_string())
}

fn emit_list_r5(rs: &[&Ref]) -> R<String> {
    if rs.is_empty() {
        return Ok("nilR5".into());
    }
    if rs.len() <= LEAN_LIST_LEAF {
        return leaf_list(rs, "nilR5", 2, "\n    ", |s, r| {
            s.push_str("(cR5 ");
            s.push_str(&r.r5);
            Ok(())
        });
    }
    let m = rs.len() / 2;
    Ok(format!("(appR5\n    {}\n    {})", emit_list_r5(&rs[..m])?, emit_list_r5(&rs[m..])?))
}

fn emit_list_rg(gs: &[&str]) -> String {
    if gs.is_empty() {
        return "nilRG".into();
    }
    if gs.len() <= LEAN_LIST_LEAF {
        let mut s = String::new();
        for g in gs {
            s.push_str("(cRG ");
            s.push_str(g);
            s.push_str("\n    ");
        }
        s.push_str("nilRG");
        for _ in 0..gs.len() {
            s.push(')');
        }
        return s;
    }
    let m = gs.len() / 2;
    format!("(appRG\n    {}\n    {})", emit_list_rg(&gs[..m]), emit_list_rg(&gs[m..]))
}

// ------------------------------------------------------------ 조 리터럴

/// `art_lit(a)`. a 는 조 dict.
fn art_lit(a: &V) -> R<String> {
    let paras = a.at("paras")?.as_list()?;
    let deleted = |p: &V| p.get("deleted").map_or(false, |d| d.truthy());
    let mut ps: Vec<&V> = Vec::new();
    for p in paras {
        let no = p.at("no")?;
        if no.truthy() {
            ps.push(no);
        }
    }
    let mut its: Vec<(&V, &V)> = Vec::new();
    let mut mks: Vec<(&V, &V, &V)> = Vec::new();
    for p in paras {
        if deleted(p) {
            continue;
        }
        let pno = p.at("no")?;
        for i in p.at("items")?.as_list()? {
            if deleted(i) {
                continue;
            }
            its.push((pno, i.at("no")?));
        }
    }
    // dps: 그 번호의 항이 모두 삭제된 번호 (집합 → 정렬)
    let mut seen = HashSet::new();
    let mut dps: Vec<&V> = Vec::new();
    for &n in &ps {
        let mut all = true;
        for p in paras {
            if py_eq(p.at("no")?, n) && !deleted(p) {
                all = false;
                break;
            }
        }
        if all && seen.insert(n.key()?) {
            dps.push(n);
        }
    }
    sort_by_py(&mut dps, |x| *x)?;
    for p in paras {
        if deleted(p) {
            continue;
        }
        let pno = p.at("no")?;
        for i in p.at("items")?.as_list()? {
            if deleted(i) {
                continue;
            }
            let ino = i.at("no")?;
            if !ino.truthy() {
                continue;
            }
            if let Some(subs) = i.get("subs") {
                for sb in subs.as_list()? {
                    if deleted(sb) {
                        continue;
                    }
                    let sno = sb.at("no")?;
                    if sno.truthy() {
                        mks.push((pno, ino, sno));
                    }
                }
            }
        }
    }
    let mut s = String::from("(Art.mk ");
    nat(&mut s, a.at("code")?)?;
    s.push_str(if a.at("deleted")?.truthy() { " false " } else { " true " });
    s.push_str(&emit_list_n(&ps)?);
    s.push(' ');
    s.push_str(&emit_list_p2(&its)?);
    s.push(' ');
    s.push_str(&emit_list_n(&dps)?);
    s.push(' ');
    s.push_str(&emit_list_p3(&mks)?);
    s.push(')');
    Ok(s)
}

/// 안정 정렬, 비교는 파이썬 `<`. 비교 오류는 TypeError 로 돌려준다.
fn sort_by_py<T>(xs: &mut [T], k: impl Fn(&T) -> &V) -> R<()> {
    let mut err = None;
    xs.sort_by(|a, b| match py_cmp(k(a), k(b)) {
        Ok(o) => o,
        Err(e) => {
            err.get_or_insert(e);
            std::cmp::Ordering::Equal
        }
    });
    err.map_or(Ok(()), Err)
}

fn emit_list_art(xs: &[&V]) -> R<String> {
    if xs.is_empty() {
        return Ok("nilA".into());
    }
    if xs.len() <= LEAN_LIST_LEAF {
        let mut s = String::new();
        for a in xs {
            s.push_str("(cA\n    ");
            s.push_str(&art_lit(a)?);
            s.push_str("\n    ");
        }
        s.push_str("nilA");
        for _ in 0..xs.len() {
            s.push(')');
        }
        return Ok(s);
    }
    let m = xs.len() / 2;
    Ok(format!("(appA\n    {}\n    {})", emit_list_art(&xs[..m])?, emit_list_art(&xs[m..])?))
}

fn tree_lit(xs: &[&V]) -> R<String> {
    if xs.is_empty() {
        return Ok("ATree.leaf".into());
    }
    let m = xs.len() / 2;
    Ok(format!("(ATree.node\n    {}\n    {}\n    {})", tree_lit(&xs[..m])?, art_lit(xs[m])?, tree_lit(&xs[m + 1..])?))
}

/// 법령 하나의 `Laws/B??.lean` 조각: 문서 주석 줄 + "\n" + def.
fn law_chunk(l: &V, numeric: &str) -> R<String> {
    let id = l.at("id")?;
    let i_ = lean_ident(id);
    // by_code: 번호별 사본 (번호 처음 나온 순서) → 번호 정렬
    let mut codes: Vec<&V> = Vec::new();
    let mut by_code: HashMap<String, Vec<&V>> = HashMap::new();
    for a in l.at("articles")?.as_list()? {
        let c = a.at("code")?;
        let k = c.key()?;
        let e = by_code.entry(k).or_default();
        if e.is_empty() {
            codes.push(c);
        }
        e.push(a);
    }
    sort_by_py(&mut codes, |x| *x)?;
    let (mut primary, mut dups): (Vec<&V>, Vec<&V>) = (Vec::new(), Vec::new());
    for c in codes {
        let mut cs = by_code.remove(&c.key()?).unwrap();
        // key=(deleted, -len(paras)), 안정 정렬
        let mut keyed: Vec<(&V, usize, &V)> = Vec::with_capacity(cs.len());
        for a in cs.drain(..) {
            keyed.push((a.at("deleted")?, a.at("paras")?.as_list()?.len(), a));
        }
        let mut err = None;
        keyed.sort_by(|x, y| match py_cmp(x.0, y.0) {
            Ok(std::cmp::Ordering::Equal) => y.1.cmp(&x.1),
            Ok(o) => o,
            Err(e) => {
                err.get_or_insert(e);
                std::cmp::Ordering::Equal
            }
        });
        if let Some(e) = err {
            return Err(e);
        }
        let mut it = keyed.into_iter();
        primary.push(it.next().unwrap().2);
        dups.extend(it.map(|x| x.2));
    }
    let mut ax: Vec<(&V, &V)> = Vec::new();
    if let Some(an) = l.get("annexes") {
        for x in an.as_list()? {
            ax.push((x.at("kind")?, x.at("code")?));
        }
    }
    let sha = l.at("sha256")?.as_str().ok_or("TypeError: sha256 is not subscriptable")?;
    let sha16: String = lean_doc_text(&sha.chars().take(16).collect::<String>());
    let effective = lean_doc_text(&l.at("effective")?.to_py_str());
    Ok(format!(
        "/-- 「{}」 ({}, 시행 {}, 원문 sha256 {}) -/\nnoncomputable def {} : Law := Law.mk (nat_lit {})\n  {}\n  {}\n  {}\n",
        lean_doc(l.get("name"))?,
        lean_doc(l.get("kind"))?,
        effective,
        sha16,
        i_,
        numeric,
        tree_lit(&primary)?,
        emit_list_art(&dups)?,
        emit_list_p2(&ax)?
    ))
}

/// 법령 하나의 `Refs/R??.lean` 구성 요소:
/// - `ref_groups`: `(cRG <src> <dst> <sorted_r5> ...)` 에 들어갈 정렬된 `(발신, 수신)` 인용 그룹 조각과 인용 건수 목록
/// - `fault_text`: A 등급 구조 결함 개별 정리(`theorem <law>_fault_<hash>`) 줄 묶음
fn ref_chunk(l: &V, rs: &[Ref], fs: &[V]) -> R<(String, Vec<(String, usize)>, String)> {
    let i_ = lean_ident(l.at("id")?);
    let mut ref_groups: Vec<(String, usize)> = Vec::new();
    if !rs.is_empty() {
        let mut order: Vec<&V> = Vec::new();
        let mut by_dst: HashMap<String, Vec<&Ref>> = HashMap::new();
        for r in rs {
            let e = by_dst.entry(r.dst.key()?).or_default();
            if e.is_empty() {
                order.push(&r.dst);
            }
            e.push(r);
        }
        sort_by_py(&mut order, |x| *x)?;
        for d in order {
            let mut group = by_dst.remove(&d.key()?).unwrap();
            group.sort_by(|a, b| a.sort_key.cmp(&b.sort_key));
            let dn = lean_ident(d);
            // 인용 묶음 하나를 `cRG <src> <dst> <정렬된 r5 목록>` 식으로 만든다.
            // 파일 단위에서는 `REF_CHUNK_GROUPS` 묶음마다 `checkRefChunk_sound` 한 정리로 일괄 증명한다.
            let expr = format!("{i_} {dn}\n      {}", emit_list_r5(&group)?);
            ref_groups.push((expr, group.len()));
        }
    }
    let mut lines: Vec<String> = Vec::new();
    let mut seen: HashMap<String, u32> = HashMap::new();
    for f in fs {
        let dst = f.get("dst");
        let d_ = match dst {
            Some(d) if d.truthy() => lean_ident(d),
            _ => i_.clone(),
        };
        let q = lean_doc(Some(f.get("quote").unwrap_or(&V::Str(String::new()))))?;
        let art = f.at("art")?;
        let al = if art.truthy() { artlabel(art)? } else { "부칙".to_string() };
        let doc = format!("[{}] {}: {}\n  원문: …{}… -/", lean_doc_text(&f.at("kind")?.to_py_str()), al, lean_doc(f.get("msg"))?, q);
        let g = |k: &str| -> R<String> { nat_text(f.at(k)?, k) };
        // 수 리터럴 자리 검증은 그대로 하고, 참·거짓 판정은 파이썬과 같이 원래 값의 truthiness 로 한다
        // (문자열 `"0"` 은 파이썬에서 참이다).
        let t = |k: &str| -> R<bool> { nat_text(f.at(k)?, k)?; Ok(f.at(k)?.truthy()) };
        let kind = f.at("kind")?;
        let kind = kind.as_str().unwrap_or("");
        let prop: Option<String> = match kind {
            "danglingArticle" | "addendumDangling" => Some(format!("{}.has {} = false", d_, g("dst_art")?)),
            "deletedArticle" => Some(format!("{d}.has {a} = true ∧ {d}.live {a} = false", d = d_, a = g("dst_art")?)),
            "danglingPara" => Some(format!("{d}.has {a} = true ∧ {d}.hasPara {a} {p} = false", d = d_, a = g("dst_art")?, p = g("dst_para")?)),
            "deletedPara" => Some(format!("{d}.hasPara {a} {p} = true ∧ {d}.livePara {a} {p} = false", d = d_, a = g("dst_art")?, p = g("dst_para")?)),
            "danglingItem" | "deletedItem" => {
                if t("dst_para")? {
                    Some(format!(
                        "{d}.livePara {a} {p} = true ∧ {d}.hasItem {a} {p} {i} = false",
                        d = d_,
                        a = g("dst_art")?,
                        p = g("dst_para")?,
                        i = g("dst_item")?
                    ))
                } else {
                    Some(format!("{d}.has {a} = true ∧ {d}.hasItemAny {a} {i} = false", d = d_, a = g("dst_art")?, i = g("dst_item")?))
                }
            }
            "danglingMok" | "deletedMok" => {
                if !t("dst_item")? {
                    if t("dst_para")? {
                        Some(format!(
                            "{d}.livePara {a} {p} = true ∧ {d}.hasMok {a} {p} 0 {m} = false",
                            d = d_,
                            a = g("dst_art")?,
                            p = g("dst_para")?,
                            m = g("dst_mok")?
                        ))
                    } else {
                        Some(format!("{d}.live {a} = true ∧ {d}.hasMokAny {a} 0 {m} = false", d = d_, a = g("dst_art")?, m = g("dst_mok")?))
                    }
                } else if t("dst_para")? {
                    Some(format!(
                        "{d}.hasItem {a} {p} {i} = true ∧ {d}.hasMok {a} {p} {i} {m} = false",
                        d = d_,
                        a = g("dst_art")?,
                        p = g("dst_para")?,
                        i = g("dst_item")?,
                        m = g("dst_mok")?
                    ))
                } else {
                    Some(format!(
                        "{d}.hasItemAny {a} {i} = true ∧ {d}.hasMokAny {a} {i} {m} = false",
                        d = d_,
                        a = g("dst_art")?,
                        i = g("dst_item")?,
                        m = g("dst_mok")?
                    ))
                }
            }
            "danglingAnnex" => Some(format!("{}.hasAnnex {} {} = false", d_, g("annex_kind")?, g("annex_code")?)),
            "duplicateArticle" => Some(format!("{}.count {} ≥ 2", i_, g("art")?)),
            _ => None,
        };
        match prop {
            None => lines.push(format!("/- {}\n", doc)),
            Some(p) => {
                lines.push(format!("/-- {}", doc));
                lines.push(format!("theorem {}_fault_{} : {} := by decide +kernel\n", i_, fault_key(f, &mut seen), p));
            }
        }
    }
    Ok((i_, ref_groups, lines.join("\n")))
}

// ------------------------------------------------------------ emit

/// `numeric[l["id"]]`: 숫자로만 된 id 는 int(id), 아니면 md5 앞 8자리.
fn numeric_of(id: &V) -> R<String> {
    let s = id.as_str().ok_or_else(|| format!("AttributeError: '{}' object has no attribute 'isdigit'", id.type_name()))?;
    if klaw_xml::py::isdigit(s) {
        let mut d = String::with_capacity(s.len());
        for c in s.chars() {
            match klaw_xml::py::decimal_value(c) {
                Some(v) => d.push(char::from_digit(v, 10).unwrap()),
                None => return Err(format!("ValueError: invalid literal for int() with base 10: '{}'", s)),
            }
        }
        if d.len() > 4300 {
            return Err("ValueError: Exceeds the limit (4300) for integer string conversion".into());
        }
        let t = d.trim_start_matches('0');
        Ok(if t.is_empty() { "0".into() } else { t.into() })
    } else {
        let h = Md5::digest(s.as_bytes());
        Ok(u32::from_be_bytes([h[0], h[1], h[2], h[3]]).to_string())
    }
}

pub(crate) fn for_lines(path: &Path, mut f: impl FnMut(String) -> R<()>) -> R<()> {
    let rd = BufReader::new(fs::File::open(path).map_err(|e| format!("{}: {}", path.display(), e))?);
    for line in rd.lines() {
        let line = line.map_err(|e| format!("{}: {}", path.display(), e))?;
        if line.trim().is_empty() {
            continue;
        }
        f(line)?;
    }
    Ok(())
}

pub struct Stats {
    pub mods: Vec<String>,
    pub written: usize,
    pub unchanged: usize,
    pub laws: usize,
}

struct RefBucketItem {
    /// 법령 하나의 Lean 식별자 접두(`l<id>` 또는 `h<sha>`). 묶음 정의·정리 이름에 쓴다.
    ident: String,
    groups: Vec<(String, usize)>,
    fault_text: String,
    deps: Vec<String>,
}

/// 법령 하나의 결과(입력 순서대로 모은다).
struct LawOut {
    key: String,
    id_str: String,
    kind: String,
    is_ctx: bool,
    bucket: u64,
    /// 그때 이미 필요하다고 알면 조각을, 아니면 조 dict 를 들고 있다가 끝에 다시 본다
    chunk: Option<String>,
    pending: Option<V>,
    ref_bucket: u64,
    ref_chunk: Option<RefBucketItem>,
}

fn emit_kind_priority(kind: &str) -> u8 {
    match kind.trim() {
        "헌법" | "법률" => 0,
        "대통령령" | "총리령" | "부령" | "헌법기관 규칙" => 1,
        _ => 2,
    }
}

fn disambiguate_emit_id(raw_id: &str, kind: &str, used: &HashSet<String>) -> String {
    let tk = kind.trim();
    if tk.is_empty() {
        let base = format!("{raw_id}_kempty");
        if !used.contains(&base) {
            return base;
        }
    } else {
        let h = format!("{:x}", Sha256::digest(tk.as_bytes()));
        for len in (8..=64).step_by(4) {
            let cand = format!("{raw_id}_k{}", &h[..len]);
            if !used.contains(&cand) {
                return cand;
            }
        }
    }
    let mut n = 1usize;
    loop {
        let cand = format!("{raw_id}_k{n}");
        if !used.contains(&cand) {
            return cand;
        }
        n += 1;
    }
}

fn rewrite_law_id(l: &mut V, new_id: &str) {
    if let V::Dict(kv) = l {
        for (k, v) in kv.iter_mut() {
            if k == "id" {
                *v = V::Str(new_id.to_string());
                return;
            }
        }
        kv.push(("id".to_string(), V::Str(new_id.to_string())));
    }
}

/// 법령 키의 MD5 상위 64비트로 결정적 기본 버킷을 배정한다 (#549).
/// `eflaw_*` 처럼 시행일(`YYYYMMDD`, 주로 `...01`)로 끝나는 ID 의 자릿수 나머지 편향을 없앤다.
pub fn hash_bucket(key: &str, buckets: u64) -> u64 {
    debug_assert!(buckets > 0);
    let h = Md5::digest(key.as_bytes());
    let hi = u64::from_be_bytes([h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]]);
    hi % buckets
}

fn bucket_mod_name(prefix: char, b: u64, part: usize) -> String {
    if part == 0 {
        format!("{}{:03}", prefix, b)
    } else {
        format!("{}{:03}_{:02}", prefix, b, part)
    }
}

fn pack_law_files<'a>(
    lb: &BTreeMap<u64, Vec<(&'a str, &'a str)>>,
    max_bytes: usize,
) -> (Vec<(String, String)>, HashMap<&'a str, Vec<String>>, Vec<String>) {
    let mut law_files: Vec<(String, String)> = Vec::new();
    let mut law_mods_of: HashMap<&'a str, Vec<String>> = HashMap::new();
    // 단일 법령 조각 하나가 상한을 넘어 더 쪼갤 수 없을 때의 경고(조용히 넘기지 않는다).
    let mut warnings: Vec<String> = Vec::new();
    for (&b, entries) in lb {
        let mut part = 0usize;
        let mut mod_name = bucket_mod_name('B', b, part);
        let mut s = String::from(LAW_HEAD);
        let mut in_part = 0usize;
        for &(key, chunk) in entries {
            if in_part > 0 && s.len() + 1 + chunk.len() + LAW_TAIL.len() > max_bytes {
                s.push_str(LAW_TAIL);
                law_files.push((mod_name, s));
                part += 1;
                mod_name = bucket_mod_name('B', b, part);
                s = String::from(LAW_HEAD);
                in_part = 0;
            }
            s.push('\n');
            s.push_str(chunk);
            in_part += 1;
            if in_part == 1 && s.len() + LAW_TAIL.len() > max_bytes {
                warnings.push(format!(
                    "Laws/{}.lean: 법령 {} 조각 하나가 상한 {}바이트를 넘는다 ({}바이트, 조각 분할 불가)",
                    mod_name,
                    key,
                    max_bytes,
                    s.len() + LAW_TAIL.len()
                ));
            }
            let slots = law_mods_of.entry(key).or_default();
            if slots.last().map_or(true, |last| last != &mod_name) {
                slots.push(mod_name.clone());
            }
        }
        if in_part > 0 {
            s.push_str(LAW_TAIL);
            law_files.push((mod_name, s));
        }
    }
    (law_files, law_mods_of, warnings)
}

fn flush_ref_part(
    b: u64,
    part: usize,
    deps: &BTreeSet<&str>,
    chunks: &[String],
) -> (String, String) {
    let mod_name = bucket_mod_name('R', b, part);
    let mut s = String::from(REF_HEAD_PRE);
    for d in deps {
        s.push_str("\nimport KLawC.Laws.");
        s.push_str(d);
    }
    s.push_str(REF_HEAD_SUF);
    for c in chunks {
        s.push('\n');
        s.push_str(c);
    }
    s.push_str(REF_TAIL);
    (mod_name, s)
}

/// 법령 하나의 `Refs` 조각을 Lean 문장으로 만든다.
/// 인용 묶음은 `REF_CHUNK_GROUPS` 개씩 묶어 `checkRefChunk_sound` 한 정리로 닫고(`#456` GPU-D),
/// 구조 결함은 개별 정리로 남긴다.
fn render_ref_item(item: &RefBucketItem) -> String {
    let mut s = String::new();
    if !item.groups.is_empty() {
        for (ci, chunk) in item.groups.chunks(REF_CHUNK_GROUPS).enumerate() {
            let exprs: Vec<&str> = chunk.iter().map(|(g, _)| g.as_str()).collect();
            let total_refs: usize = chunk.iter().map(|(_, cnt)| *cnt).sum();
            s.push_str(&format!(
                "\n/-- 유효 인용 묶음 {ident}#{ci} (법령 쌍 {}개, 인용 {total_refs}건): 정렬-병합 단일 패스(`checkRefChunk_sound`)로 전체 목록 명세(`Ref.spec`)를 일괄 증명한다. -/\nnoncomputable def {ident}_rg_{ci} : List RefGroup :=\n  {}\ntheorem {ident}_refs_chunk_{ci}_ok : ∀ g ∈ {ident}_rg_{ci}, ∀ r ∈ mkRefs g.src g.dst g.rs, r.spec = true :=\n  checkRefChunk_sound {ident}_rg_{ci} (by decide +kernel)\n",
                chunk.len(),
                emit_list_rg(&exprs),
                ident = item.ident
            ));
        }
    }
    if !item.fault_text.is_empty() {
        s.push('\n');
        s.push_str(&item.fault_text);
    }
    s
}

fn pack_ref_files<'a>(
    rbk: &BTreeMap<u64, Vec<&'a RefBucketItem>>,
    law_mods_of: &'a HashMap<&'a str, Vec<String>>,
    max_bytes: usize,
) -> (Vec<(String, String)>, Vec<String>) {
    let base_bytes = REF_HEAD_PRE.len() + REF_HEAD_SUF.len() + REF_TAIL.len();
    let import_prefix_len = "\nimport KLawC.Laws.".len();
    let mut ref_files: Vec<(String, String)> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    for (&b, items) in rbk {
        let mut part = 0usize;
        let mut cur_deps: BTreeSet<&'a str> = BTreeSet::new();
        let mut cur_chunks: Vec<String> = Vec::new();
        let mut cur_bytes = base_bytes;

        for item in items {
            let mut item_mods: Vec<&'a str> = Vec::new();
            for k in &item.deps {
                if let Some(ms) = law_mods_of.get(k.as_str()) {
                    for m in ms {
                        if !item_mods.contains(&m.as_str()) {
                            item_mods.push(m.as_str());
                        }
                    }
                }
            }
            let added_import_bytes: usize = item_mods
                .iter()
                .filter(|&&m| !cur_deps.contains(m))
                .map(|m| import_prefix_len + m.len())
                .sum();
            let chunk = render_ref_item(item);
            let added_chunk_bytes = 1 + chunk.len();

            if !cur_chunks.is_empty() && cur_bytes + added_import_bytes + added_chunk_bytes > max_bytes {
                let flushed = flush_ref_part(b, part, &cur_deps, &cur_chunks);
                debug_assert_eq!(flushed.1.len(), cur_bytes);
                ref_files.push(flushed);
                part += 1;
                cur_deps.clear();
                cur_chunks.clear();
                cur_bytes = base_bytes;
                let fresh_import_bytes: usize = item_mods
                    .iter()
                    .map(|m| import_prefix_len + m.len())
                    .sum();
                for m in item_mods {
                    cur_deps.insert(m);
                }
                cur_bytes += fresh_import_bytes + added_chunk_bytes;
                cur_chunks.push(chunk);
            } else {
                for m in item_mods {
                    cur_deps.insert(m);
                }
                cur_bytes += added_import_bytes + added_chunk_bytes;
                cur_chunks.push(chunk);
            }
            if cur_chunks.len() == 1 && cur_bytes > max_bytes {
                warnings.push(format!(
                    "Refs/{}.lean: 조각 하나가 상한 {}바이트를 넘는다 ({}바이트, 조각 분할 불가)",
                    bucket_mod_name('R', b, part),
                    max_bytes,
                    cur_bytes
                ));
            }
        }
        if !cur_chunks.is_empty() {
            let flushed = flush_ref_part(b, part, &cur_deps, &cur_chunks);
            debug_assert_eq!(flushed.1.len(), cur_bytes);
            ref_files.push(flushed);
        }
    }
    (ref_files, warnings)
}

/// `emit(laws, refs, faults, out)`. 입력은 JSONL 파일 셋(파이썬 dict 를 json.dumps 한 줄들)이다.
pub fn emit(laws: &Path, refs: &Path, faults: &Path, out: &Path, kernel_src: &Path) -> R<Stats> {
    let lean = out.join("lean");
    let laws_dir = lean.join("KLawC").join("Laws");
    let refs_dir = lean.join("KLawC").join("Refs");
    let mk = |d: &Path| fs::create_dir_all(d).map_err(|e| format!("{}: {}", d.display(), e));
    mk(&laws_dir)?;
    mk(&refs_dir)?;
    let mut written = 0usize;
    let mut unchanged = 0usize;
    let mut count = |w: bool| if w { written += 1 } else { unchanged += 1 };
    count(write_if_changed(&lean.join("lakefile.toml"), LAKEFILE)?);
    count(write_if_changed(&lean.join("lean-toolchain"), TOOLCHAIN)?);
    count(write_if_changed(&lean.join("lake-manifest.json"), LAKE_MANIFEST)?);
    for (rel, text) in kernel_tree(kernel_src)? {
        count(write_if_changed(&lean.join("KLawC").join(rel), &text)?);
    }

    // 인용(status ok)과 결함: needed, by_src, fault_by_src
    let mut needed: HashSet<String> = HashSet::new();
    let mut by_src: HashMap<String, Vec<Ref>> = HashMap::new();
    let parse_ref = |line: &String| -> R<Option<(String, Ref)>> {
        let r = pyval::parse_json_skip(line, REF_SKIP)?;
        if !matches!(r.get("status"), Some(V::Str(s)) if s == "ok") {
            return Ok(None);
        }
        let dst = r.at("dst")?.clone();
        let zero = V::Int("0".into());
        let s_art = r.at("src_art")?;
        let d_art = r.at("dst_art")?;
        let d_para = r.at("dst_para")?;
        let d_item = r.at("dst_item")?;
        let d_mok = r.get("dst_mok").unwrap_or(&zero);
        let mut r5 = String::new();
        for (i, v) in [s_art, d_art, d_para, d_item, d_mok].into_iter().enumerate() {
            if i > 0 {
                r5.push(' ');
            }
            nat(&mut r5, v)?;
        }
        let sort_key = [
            nat_sort_key(d_art),
            nat_sort_key(s_art),
            nat_sort_key(d_para),
            nat_sort_key(d_item),
            nat_sort_key(d_mok),
        ];
        Ok(Some((r.at("src")?.key()?, Ref { dst, sort_key, r5 })))
    };
    let mut rwin: Vec<String> = Vec::with_capacity(WINDOW * 16);
    let mut flush_refs = |rwin: &mut Vec<String>, needed: &mut HashSet<String>| -> R<()> {
        let got: Vec<R<Option<(String, Ref)>>> = rwin.par_iter().map(parse_ref).collect();
        for g in got {
            if let Some((src, r)) = g? {
                needed.insert(r.dst.key()?);
                by_src.entry(src).or_default().push(r);
            }
        }
        rwin.clear();
        Ok(())
    };
    for_lines(refs, |line| {
        rwin.push(line);
        if rwin.len() >= WINDOW * 16 {
            flush_refs(&mut rwin, &mut needed)?;
        }
        Ok(())
    })?;
    flush_refs(&mut rwin, &mut needed)?;
    let mut fault_by_src: HashMap<String, Vec<V>> = HashMap::new();
    // 달력에 없는 날짜(#142): {tuple(f["date"]) for f in faults if f["kind"] == "invalidDate"}
    let mut dates: Vec<V> = Vec::new();
    // 시행일·유효기간(#221)
    let mut pfs: Vec<V> = Vec::new();
    for_lines(faults, |line| {
        let f = pyval::parse_json(&line)?;
        let kind_s = match f.at("kind")? {
            V::Str(k) => k.as_str(),
            _ => "",
        };
        if kind_s == "invalidDate" {
            let d = f.at("date")?;
            d.as_list()?;
            dates.push(d.clone());
        }
        if kind_s == "validityExpired"
            || kind_s == "provisionExpired"
            || (kind_s == "effectiveDate" && matches!(f.get("form"), Some(V::Str(fm)) if fm == "elapsed"))
        {
            pfs.push(f.clone());
        }
        if let Some(d) = f.get("dst") {
            if d.truthy() {
                needed.insert(d.key()?);
            }
        }
        if matches!(f.at("grade")?, V::Str(s) if s == "A") || f.get("kernel").map_or(false, |v| v.truthy()) {
            fault_by_src.entry(f.at("law")?.key()?).or_default().push(f);
        }
        Ok(())
    })?;

    // 법령: 창 단위로 병렬 처리, 입력 순서대로 모은다
    let mut outs: Vec<LawOut> = Vec::new();
    let mut win: Vec<String> = Vec::with_capacity(WINDOW);
    let empty_r: Vec<Ref> = Vec::new();
    let empty_f: Vec<V> = Vec::new();
    let process = |win: &mut Vec<String>, needed: &mut HashSet<String>, outs: &mut Vec<LawOut>| -> R<()> {
        // 이 창에서 문맥 전용이 아닌 법령은 먼저 needed 에 넣을 수 없다(파싱 전) → 창 안에서는 파싱 뒤 판단
        let parsed: Vec<R<(V, String, String, String, String, bool)>> = win
            .par_iter()
            .map(|line| {
                let l = pyval::parse_json_skip(line, LAW_SKIP)?;
                let id = l.at("id")?;
                let key = id.key()?;
                let id_str = id.to_py_str();
                let kind = match l.get("kind") {
                    Some(V::Str(s)) => s.trim().to_string(),
                    _ => String::new(),
                };
                let num = numeric_of(id)?;
                let ctx = l.get("context").map_or(false, |c| c.truthy());
                Ok((l, key, id_str, kind, num, ctx))
            })
            .collect();
        let mut parsed: Vec<(V, String, String, String, String, bool)> = parsed.into_iter().collect::<R<_>>()?;
        for p in &parsed {
            if !p.5 {
                needed.insert(p.1.clone());
            }
        }
        let needed_r: &HashSet<String> = needed;
        let res: Vec<R<LawOut>> = parsed
            .par_drain(..)
            .map(|(l, key, id_str, kind, num, is_ctx)| {
                let bucket = hash_bucket(&key, LAW_BUCKETS);
                let ref_bucket = hash_bucket(&key, REF_BUCKETS);
                let rs = by_src.get(&key).unwrap_or(&empty_r);
                let fs = fault_by_src.get(&key).unwrap_or(&empty_f);
                let ref_chunk = if !rs.is_empty() || !fs.is_empty() {
                    let mut deps = vec![key.clone()];
                    for r in rs {
                        deps.push(r.dst.key()?);
                    }
                    for f in fs {
                        if let Some(d) = f.get("dst") {
                            if d.truthy() {
                                deps.push(d.key()?);
                            }
                        }
                    }
                    let (ident, groups, fault_text) = ref_chunk(&l, rs, fs)?;
                    Some(RefBucketItem { ident, groups, fault_text, deps })
                } else {
                    None
                };
                let (chunk, pending) = if needed_r.contains(&key) { (Some(law_chunk(&l, &num)?), None) } else { (None, Some(strip_law(l, num))) };
                Ok(LawOut { key, id_str, kind, is_ctx, bucket, chunk, pending, ref_bucket, ref_chunk })
            })
            .collect();
        for r in res {
            outs.push(r?);
        }
        win.clear();
        Ok(())
    };
    for_lines(laws, |line| {
        win.push(line);
        if win.len() >= WINDOW {
            process(&mut win, &mut needed, &mut outs)?;
        }
        Ok(())
    })?;
    process(&mut win, &mut needed, &mut outs)?;
    // 동일 (id, kind) 중복 입력 정규화: 비문맥(!is_ctx) 우선, 같은 성격이면 후행 레코드 유지 (#535, #631)
    let mut deduped: Vec<LawOut> = Vec::with_capacity(outs.len());
    let mut seen_pair: HashMap<(String, String), usize> = HashMap::with_capacity(outs.len());
    for o in outs {
        let pk = (o.key.clone(), o.kind.clone());
        if let Some(&idx) = seen_pair.get(&pk) {
            if !o.is_ctx || deduped[idx].is_ctx {
                deduped[idx] = o;
            }
        } else {
            seen_pair.insert(pk, deduped.len());
            deduped.push(o);
        }
    }
    // 서로 다른 법종(kind)이 같은 id 를 공유하는 경우 덮어쓰지 않고 #410 규칙으로 결정적 분리한다 (#631).
    let mut kinds_by_key: BTreeMap<String, (String, BTreeSet<String>)> = BTreeMap::new();
    for o in &deduped {
        kinds_by_key
            .entry(o.key.clone())
            .or_insert_with(|| (o.id_str.clone(), BTreeSet::new()))
            .1
            .insert(o.kind.clone());
    }
    let mut used_ids: HashSet<String> = deduped.iter().map(|o| o.id_str.clone()).collect();
    let mut remap: HashMap<(String, String), String> = HashMap::new();
    for (raw_key, (raw_id_str, kinds)) in &kinds_by_key {
        if kinds.len() <= 1 {
            continue;
        }
        let min_p = kinds.iter().map(|k| emit_kind_priority(k)).min().unwrap_or(2);
        let top: Vec<&String> = kinds.iter().filter(|k| emit_kind_priority(k) == min_p).collect();
        let winner: Option<&str> = if min_p < 2 && top.len() == 1 {
            Some(top[0].as_str())
        } else {
            None
        };
        for k in kinds {
            if winner == Some(k.as_str()) {
                continue;
            }
            let new_id = disambiguate_emit_id(raw_id_str, k, &used_ids);
            used_ids.insert(new_id.clone());
            remap.insert((raw_key.clone(), k.clone()), new_id);
        }
    }
    if !remap.is_empty() {
        // 충돌 분리된 레코드만 원본 laws.jsonl 에서 다시 읽어 새 id 로 Lean 정의를 재구성한다.
        let mut raw_by_pair: HashMap<(String, String), (V, bool)> = HashMap::new();
        for_lines(laws, |line| {
            let l = pyval::parse_json_skip(&line, LAW_SKIP)?;
            let key = l.at("id")?.key()?;
            let kind = match l.get("kind") {
                Some(V::Str(s)) => s.trim().to_string(),
                _ => String::new(),
            };
            let pk = (key, kind);
            if remap.contains_key(&pk) {
                let is_ctx = l.get("context").map_or(false, |c| c.truthy());
                if let Some((_, prev_ctx)) = raw_by_pair.get(&pk) {
                    if !is_ctx || *prev_ctx {
                        raw_by_pair.insert(pk, (l, is_ctx));
                    }
                } else {
                    raw_by_pair.insert(pk, (l, is_ctx));
                }
            }
            Ok(())
        })?;
        for o in &mut deduped {
            let pk = (o.key.clone(), o.kind.clone());
            if let Some(new_id) = remap.get(&pk) {
                let (mut l, _) = raw_by_pair
                    .remove(&pk)
                    .ok_or_else(|| format!("충돌 분리 대상 법령을 다시 읽지 못함: {}:{}", pk.0, pk.1))?;
                rewrite_law_id(&mut l, new_id);
                let new_v = V::Str(new_id.clone());
                let new_key = new_v.key()?;
                let num = numeric_of(&new_v)?;
                o.id_str = new_id.clone();
                o.key = new_key;
                o.bucket = hash_bucket(&o.key, LAW_BUCKETS);
                o.ref_bucket = hash_bucket(&o.key, REF_BUCKETS);
                if !o.is_ctx {
                    needed.insert(o.key.clone());
                }
                let rs = by_src.get(&o.key).unwrap_or(&empty_r);
                let fs = fault_by_src.get(&o.key).unwrap_or(&empty_f);
                o.ref_chunk = if !rs.is_empty() || !fs.is_empty() {
                    let mut deps = vec![o.key.clone()];
                    for r in rs {
                        deps.push(r.dst.key()?);
                    }
                    for f in fs {
                        if let Some(d) = f.get("dst") {
                            if d.truthy() {
                                deps.push(d.key()?);
                            }
                        }
                    }
                    let (ident, groups, fault_text) = ref_chunk(&l, rs, fs)?;
                    Some(RefBucketItem { ident, groups, fault_text, deps })
                } else {
                    None
                };
                if needed.contains(&o.key) {
                    o.chunk = Some(law_chunk(&l, &num)?);
                    o.pending = None;
                } else {
                    o.chunk = None;
                    o.pending = Some(strip_law(l, num));
                }
            }
        }
    }
    let seen_keys: HashSet<&str> = deduped.iter().map(|o| o.key.as_str()).collect();
    for src in by_src.keys() {
        if !seen_keys.contains(src.as_str()) {
            return Err(format!("refs 의 원본 법령 정의가 laws 에 없음: {src}"));
        }
    }
    for src in fault_by_src.keys() {
        if !seen_keys.contains(src.as_str()) {
            return Err(format!("faults 의 원본 법령 정의가 laws 에 없음: {src}"));
        }
    }
    let mut outs = deduped;
    for o in &outs {
        if o.is_ctx && o.ref_chunk.is_some() {
            return Err(format!("문맥 전용 법령은 원본 인용·결함 정리를 가질 수 없음: {}", o.key));
        }
    }
    // 나중에 필요해진 법령(뒤에 같은 id 의 비문맥 법령이 온 경우)
    outs.par_iter_mut()
        .map(|o| -> R<()> {
            if o.chunk.is_none() && needed.contains(&o.key) {
                let l = o.pending.take().unwrap();
                let num = match l.get("\u{0}numeric") {
                    Some(V::Int(s)) => s.clone(),
                    _ => unreachable!(),
                };
                o.chunk = Some(law_chunk(&l, &num)?);
            }
            o.pending = None;
            Ok(())
        })
        .collect::<R<Vec<()>>>()?;
    let n_laws = outs.len();

    let mut mods: Vec<String> = vec!["KLawC.Core".into(), "KLawC.Theories".into()];

    // Laws/B*.lean (128 해시 버킷 + 2 MiB 바이트 상한 보조 분할, #549)
    let mut lb: BTreeMap<u64, Vec<(&str, &str)>> = BTreeMap::new();
    for o in &outs {
        if let Some(c) = &o.chunk {
            lb.entry(o.bucket).or_default().push((o.key.as_str(), c.as_str()));
        }
    }
    let (law_files, law_mods_of, law_warnings) = pack_law_files(&lb, MAX_LAW_BUCKET_BYTES);
    for w in &law_warnings {
        eprintln!("klaw-emit: 경고: {}", w);
    }
    for o in &outs {
        if let Some(rc) = &o.ref_chunk {
            for k in &rc.deps {
                if !law_mods_of.contains_key(k.as_str()) {
                    return Err(format!("참조 대상 법령 정의가 laws 에 없음: {k}"));
                }
            }
        }
    }

    // Refs/R*.lean: 정렬-병합 단일 패스 청크 묶음 정리(`checkRefChunk_sound`, #456 GPU-D)
    // + 실제 참조하는 Laws 하위 모듈만 정밀 import 하고 2 MiB 상한으로 보조 분할한다 (#549).
    let mut rbk: BTreeMap<u64, Vec<&RefBucketItem>> = BTreeMap::new();
    for o in &outs {
        if let Some(rc) = &o.ref_chunk {
            rbk.entry(o.ref_bucket).or_default().push(rc);
        }
    }
    let (ref_files, ref_warnings) = pack_ref_files(&rbk, &law_mods_of, MAX_REF_BUCKET_BYTES);
    for w in &ref_warnings {
        eprintln!("klaw-emit: 경고: {}", w);
    }

    let res: Vec<R<bool>> = law_files
        .par_iter()
        .map(|(n, t)| write_if_changed(&laws_dir.join(format!("{}.lean", n)), t))
        .chain(ref_files.par_iter().map(|(n, t)| write_if_changed(&refs_dir.join(format!("{}.lean", n)), t)))
        .collect();
    for r in res {
        count(r?);
    }
    let keep_l: HashSet<String> = law_files.iter().map(|(n, _)| format!("{}.lean", n)).collect();
    prune_stale_lean(&laws_dir, &keep_l);
    let keep_r: HashSet<String> = ref_files.iter().map(|(n, _)| format!("{}.lean", n)).collect();
    prune_stale_lean(&refs_dir, &keep_r);
    mods.extend(law_files.iter().map(|(n, _)| format!("KLawC.Laws.{}", n)));
    mods.extend(ref_files.iter().map(|(n, _)| format!("KLawC.Refs.{}", n)));
    // KLawC/Dates.lean: 날짜마다 Calendar.Date.valid 가 false 임을 decide 로 닫는다
    let mut err = None;
    dates.sort_by(|a, b| py_cmp(a, b).unwrap_or_else(|e| {
        err.get_or_insert(e);
        std::cmp::Ordering::Equal
    }));
    if let Some(e) = err {
        return Err(e);
    }
    dates.dedup_by(|a, b| py_eq(a, b));
    let dpath = lean.join("KLawC").join("Dates.lean");
    if !dates.is_empty() {
        let mut s = String::from("import KLawC.Core.Calendar\nset_option linter.all false\n\n/-! 원문에 나온, 달력에 없는 날짜. 생성됨: 손으로 고치지 말 것. 어느 조문인지는 faults.jsonl 의 invalidDate. -/\nnamespace KLawC.Dates\nopen KLawC.Calendar\n");
        for d in &dates {
            let ymd = d.as_list()?;
            if ymd.len() != 3 {
                return Err(format!("ValueError: 날짜가 세 수가 아니다: {}", d.to_py_str()));
            }
            let y = nat_text(&ymd[0], "date.year")?;
            let m = nat_text(&ymd[1], "date.month")?;
            let dd = nat_text(&ymd[2], "date.day")?;
            s.push_str(&format!("\ntheorem invalid_{y}_{m}_{dd} : Date.valid {y} {m} {dd} = false := by decide +kernel\n"));
        }
        s.push_str("\nend KLawC.Dates\n");
        count(write_if_changed(&dpath, &s)?);
        mods.push("KLawC.Dates".into());
    } else if dpath.exists() {
        fs::remove_file(&dpath).map_err(|e| format!("{}: {}", dpath.display(), e))?;
    }
    // KLawC/Periods.lean (#221)
    let ppath = lean.join("KLawC").join("Periods.lean");
    if !pfs.is_empty() {
        let day = |v: &V| -> R<String> {
            let a = v.as_list()?;
            if a.len() != 3 {
                return Err(format!("ValueError: 날짜가 세 수가 아니다: {}", v.to_py_str()));
            }
            Ok(format!(
                "⟨{}, {}, {}⟩",
                nat_text(&a[0], "date.year")?,
                nat_text(&a[1], "date.month")?,
                nat_text(&a[2], "date.day")?
            ))
        };
        let mut s = String::from(
            "import KLawC.Core.Period\nset_option linter.all false\n\n/-! 부칙 시행일 조항·유효기간 조항의 날짜 계산(민법 제157조·제159조·제160조). 생성됨: 손으로 고치지 말 것.\n    어느 법령인지는 faults.jsonl 의 effectiveDate·validityExpired·provisionExpired. -/\nnamespace KLawC.Periods\nopen KLawC.Period\n",
        );
        let mut seen: HashMap<String, u32> = HashMap::new();
        for f in &pfs {
            let lname = lean_doc_text(&f.at("law_name")?.to_py_str());
            let msg = lean_doc_text(&f.at("msg")?.to_py_str());
            s.push_str(&format!("\n/-- {}: {} -/", lname, msg));
            let kind_s = match f.at("kind")? {
                V::Str(k) => k.as_str(),
                _ => "",
            };
            let prop = if kind_s == "effectiveDate" {
                let mut p = format!(
                    "elapsedDay {} {} .{} ≠ {}",
                    day(f.at("prom")?)?,
                    nat_text(f.at("n")?, "n")?,
                    span_unit_text(f.at("unit")?)?,
                    day(f.at("eff")?)?
                );
                if f.get("first_day_counted").map_or(false, |v| v.truthy()) {
                    p.push_str(&format!(
                        " ∧ succ (expiry {} {} .{}) = {}",
                        day(f.at("prom")?)?,
                        nat_text(f.at("n")?, "n")?,
                        span_unit_text(f.at("unit")?)?,
                        day(f.at("eff")?)?
                    ));
                }
                p
            } else if kind_s == "provisionExpired" {
                let mut p = format!(
                    "Day.valid {} = true ∧ before {} {} = true",
                    day(f.at("expires")?)?,
                    day(f.at("expires")?)?,
                    day(f.at("basis")?)?
                );
                if let Some(m) = f.get("mark") {
                    if m.truthy() {
                        p.push_str(&format!(
                            " ∧ before {} {} = false",
                            day(f.at("prom")?)?,
                            day(m)?
                        ));
                    }
                }
                p
            } else {
                format!(
                    "∀ z : Bool, before (lastDay {} {} .{} z) {} = true",
                    day(f.at("start")?)?,
                    nat_text(f.at("n")?, "n")?,
                    span_unit_text(f.at("unit")?)?,
                    day(f.at("basis")?)?
                )
            };
            let law_ident = lean_ident(f.at("law")?);
            let law_suf = law_ident
                .strip_prefix('L')
                .filter(|x| !x.is_empty())
                .unwrap_or("0");
            s.push_str(&format!(
                "\ntheorem p_{}_{} : {} := by decide +kernel\n",
                law_suf,
                fault_key(f, &mut seen),
                prop
            ));
        }
        s.push_str("\nend KLawC.Periods\n");
        count(write_if_changed(&ppath, &s)?);
        mods.push("KLawC.Periods".into());
    } else if ppath.exists() {
        fs::remove_file(&ppath).map_err(|e| format!("{}: {}", ppath.display(), e))?;
    }
    Ok(Stats { mods, written, unchanged, laws: n_laws })
}

/// 아직 필요한지 모르는 법령: (본문을 건너뛰고 읽은) dict 에 numeric 을 붙여 들고 있는다.
fn strip_law(mut l: V, num: String) -> V {
    if let V::Dict(kv) = &mut l {
        kv.push(("\u{0}numeric".into(), V::Int(num)));
    }
    l
}

pub fn mods_json(mods: &[String]) -> String {
    let mut s = String::from("[");
    for (i, m) in mods.iter().enumerate() {
        if i > 0 {
            s.push_str(", ");
        }
        json_str(&mut s, m);
    }
    s.push(']');
    s
}

// ------------------------------------------------------------ 벌칙이 인용한 조·항의 양상 (#141)

/// `_LEAN_MOD.get(m, "none")`
fn lean_mod(m: &V) -> R<&'static str> {
    match m {
        V::Str(s) => Ok(match s.as_str() {
            "OBL" => "some .obl",
            "PROH" => "some .proh",
            "PERM" => "some .perm",
            "NOPOWER" => "some .nopower",
            _ => "none",
        }),
        V::List(_) | V::Dict(_) => Err(format!("TypeError: unhashable type: '{}'", m.type_name())),
        _ => Ok("none"),
    }
}

pub struct PenaltyStats {
    pub mods: Vec<String>,
    pub rows: usize,
    pub written: bool,
}

/// `emit_penalty_targets(rows, out, write_if_changed)`: rows 는 `penalty_targets(...)` 의 첫 반환값을 한 줄에 하나씩 쓴 JSONL.
/// 한 줄씩 읽어 바로 Lean 줄로 바꾼다(행 dict 는 들고 있지 않는다).
pub fn emit_penalty_targets(rows: &Path, out: &Path) -> R<PenaltyStats> {
    let path = out.join("lean").join("KLawC").join("PenaltyTargets.lean");
    let mut s = String::from(
        "import KLawC.Core.Deontic\nset_option linter.all false\n\n/-! 벌칙이 인용한 조·항의 양상 목록. 생성됨: 손으로 고치지 말 것. 어느 조문인지는 penalty_targets.jsonl. -/\nnamespace KLawC.PenaltyTargets\nopen KLawC.Deontic\n\ndef noDuty (ms : List (Option Mod)) : Bool := ms.all (fun m => m != some .obl && m != some .proh)\n",
    );
    let mut n = 0usize;
    for_lines(rows, |line| {
        let r = pyval::parse_json(&line)?;
        let ms: Vec<&str> = r.at("target_mods")?.as_list()?.iter().map(lean_mod).collect::<R<_>>()?;
        s.push_str(&format!(
            "\n/-- 「{}」 {}: {} -/\ntheorem target_{} : noDuty ([{}] : List (Option Mod)) = true := by decide +kernel\n",
            lean_doc(Some(r.at("law_name")?))?,
            artlabel(r.at("art")?)?,
            lean_doc(Some(r.at("msg")?))?,
            n,
            ms.join(", ")
        ));
        n += 1;
        Ok(())
    })?;
    if n == 0 {
        if path.exists() {
            fs::remove_file(&path).map_err(|e| format!("{}: {}", path.display(), e))?;
        }
        return Ok(PenaltyStats { mods: vec![], rows: 0, written: false });
    }
    s.push_str("\nend KLawC.PenaltyTargets\n");
    let written = write_if_changed(&path, &s)?;
    Ok(PenaltyStats { mods: vec!["KLawC.PenaltyTargets".into()], rows: n, written })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lean_ident_keeps_ascii_and_separates_non_ascii_collisions() {
        assert_eq!(lean_ident(&V::Str("001234".into())), "L001234");
        assert_eq!(lean_ident(&V::Str("001234_k1a2b3c4d".into())), "L001234_k1a2b3c4d");
        assert_eq!(lean_ident(&V::Str("DETC123".into())), "LDETC123");

        let a = lean_ident(&V::Str("법률:001234".into()));
        let b = lean_ident(&V::Str("훈령:001234".into()));
        let c = lean_ident(&V::Str("고시:001234".into()));
        assert_ne!(a, b);
        assert_ne!(b, c);
        assert_ne!(a, c);
        assert!(a.starts_with("L___001234_h"));
    }

    #[test]
    fn periods_theorem_ident_normalizes_special_chars_and_preserves_digits() {
        let plain = lean_ident(&V::Str("000091".into()));
        assert_eq!(plain.strip_prefix('L'), Some("000091"));

        let special = lean_ident(&V::Str("SCHOOL:001-2".into()));
        let suf = special.strip_prefix('L').unwrap();
        assert!(suf.starts_with("SCHOOL_001_2_h"));
        assert!(suf.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
    }

    #[test]
    fn hash_bucket_distributes_first_of_month_effective_dates_across_mod4_classes() {
        let mut mod4 = [0usize; 4];
        let mut used = HashSet::new();
        for i in 1..=512u32 {
            let key = format!("sEFLAW_{:06}_2026{:02}01", i, (i % 12) + 1);
            let b = hash_bucket(&key, LAW_BUCKETS);
            assert!(b < LAW_BUCKETS);
            mod4[(b % 4) as usize] += 1;
            used.insert(b);
        }
        for c in mod4 {
            assert!(c >= 90, "expected balanced mod-4 residue classes, got {:?}", mod4);
        }
        assert!(used.len() >= 110, "expected wide spread across 128 buckets, got {}", used.len());
    }

    #[test]
    fn pack_buckets_splits_on_byte_cap_and_maps_exact_law_submodule_imports() {
        let c1 = "noncomputable def L1 : Nat := 1\n".repeat(12);
        let c2 = "noncomputable def L2 : Nat := 2\n".repeat(12);
        let c3 = "noncomputable def L3 : Nat := 3\n".repeat(12);
        let mut lb: BTreeMap<u64, Vec<(&str, &str)>> = BTreeMap::new();
        lb.insert(5, vec![("s1", c1.as_str()), ("s2", c2.as_str()), ("s3", c3.as_str())]);

        // c1+c2 는 한 모듈에 들어가고 c3 에서 보조 모듈 B005_01 로 넘어가는 상한 설정
        let cap_law = LAW_HEAD.len() + LAW_TAIL.len() + 2 + c1.len() + c2.len() + 16;
        let (law_files, law_mods_of, law_warnings) = pack_law_files(&lb, cap_law);
        assert!(law_warnings.is_empty(), "정상 분할에서는 경고가 없어야 함: {:?}", law_warnings);
        assert_eq!(law_files.len(), 2);
        assert_eq!(law_files[0].0, "B005");
        assert_eq!(law_files[1].0, "B005_01");
        assert!(law_files[0].1.len() <= cap_law);
        assert!(law_files[1].1.len() <= cap_law);
        assert_eq!(law_mods_of.get("s1").unwrap(), &vec!["B005".to_string()]);
        assert_eq!(law_mods_of.get("s2").unwrap(), &vec!["B005".to_string()]);
        assert_eq!(law_mods_of.get("s3").unwrap(), &vec!["B005_01".to_string()]);

        let r_item1 = RefBucketItem {
            ident: "l1".into(),
            groups: Vec::new(),
            fault_text: "theorem r1 : True := trivial\n".repeat(10),
            deps: vec!["s1".to_string()],
        };
        let r_item2 = RefBucketItem {
            ident: "l3".into(),
            groups: Vec::new(),
            fault_text: "theorem r3 : True := trivial\n".repeat(10),
            deps: vec!["s3".to_string()],
        };
        let mut rbk: BTreeMap<u64, Vec<&RefBucketItem>> = BTreeMap::new();
        rbk.insert(9, vec![&r_item1, &r_item2]);

        let cap_ref = REF_HEAD_PRE.len() + REF_HEAD_SUF.len() + REF_TAIL.len() + 30 + render_ref_item(&r_item1).len();
        let (ref_files, ref_warnings) = pack_ref_files(&rbk, &law_mods_of, cap_ref);
        assert!(ref_warnings.is_empty(), "정상 분할에서는 경고가 없어야 함: {:?}", ref_warnings);
        assert_eq!(ref_files.len(), 2);
        assert_eq!(ref_files[0].0, "R009");
        assert_eq!(ref_files[1].0, "R009_01");
        assert!(ref_files[0].1.contains("\nimport KLawC.Laws.B005\n"));
        assert!(!ref_files[0].1.contains("B005_01"));
        assert!(ref_files[1].1.contains("\nimport KLawC.Laws.B005_01\n"));
        assert!(!ref_files[1].1.contains("\nimport KLawC.Laws.B005\n"));
    }

    #[test]
    fn pack_warns_when_a_single_chunk_exceeds_byte_cap() {
        // 법령 조각 하나만으로 상한을 넘으면 더 쪼갤 수 없으므로 조용히 넘기지 않고 경고한다.
        let big_law = "noncomputable def Lbig : Nat := 0\n".repeat(20);
        let mut lb: BTreeMap<u64, Vec<(&str, &str)>> = BTreeMap::new();
        lb.insert(7, vec![("big-law", big_law.as_str()), ("ok-law", "noncomputable def Lok : Nat := 1\n")]);
        let cap = 300;
        let (law_files, _mods, warnings) = pack_law_files(&lb, cap);
        assert_eq!(warnings.len(), 1, "상한 초과 단일 조각은 경고 한 번: {:?}", warnings);
        assert!(warnings[0].contains("big-law") && warnings[0].contains("B007"), "{}", warnings[0]);
        assert!(law_files[0].1.len() > cap, "분할 불가한 조각은 상한을 넘는다");
        assert_eq!(law_files.len(), 2, "다음 법령은 새 조각으로 간다");

        let big_ref = RefBucketItem {
            ident: "lbig".into(),
            groups: Vec::new(),
            fault_text: "theorem r1 : True := trivial\n".repeat(10),
            deps: Vec::new(),
        };
        let mut rbk: BTreeMap<u64, Vec<&RefBucketItem>> = BTreeMap::new();
        rbk.insert(3, vec![&big_ref]);
        let (ref_files, warnings) = pack_ref_files(&rbk, &HashMap::new(), 64);
        assert_eq!(ref_files.len(), 1);
        assert_eq!(warnings.len(), 1, "상한 초과 단일 인용 조각은 경고: {:?}", warnings);
        assert!(warnings[0].contains("R003") && warnings[0].contains("64"), "{}", warnings[0]);
        assert!(ref_files[0].1.len() > 64);
    }

    #[test]
    fn emit_writes_lake_manifest_matching_kernel_project() {
        let dir = std::env::temp_dir().join(format!("klaw_emit_manifest_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let laws = dir.join("laws.jsonl");
        let refs = dir.join("refs.jsonl");
        let faults = dir.join("faults.jsonl");
        let out = dir.join("out");
        fs::write(&laws, "").unwrap();
        fs::write(&refs, "").unwrap();
        fs::write(&faults, "").unwrap();
        let kernel = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../lean/KLawC");
        let st = emit(&laws, &refs, &faults, &out, &kernel).unwrap();
        assert_eq!(st.mods, vec!["KLawC.Core", "KLawC.Theories"]);
        let written_manifest = fs::read_to_string(out.join("lean/lake-manifest.json")).unwrap();
        let root_manifest = fs::read_to_string(kernel.parent().unwrap().join("lake-manifest.json")).unwrap();
        assert_eq!(written_manifest.trim(), root_manifest.trim());
        let st2 = emit(&laws, &refs, &faults, &out, &kernel).unwrap();
        assert_eq!(st2.written, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn emit_deduplicates_duplicate_law_ids_preferring_non_context() {
        let dir = std::env::temp_dir().join(format!("klaw_emit_dup_id_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let laws_p = dir.join("laws.jsonl");
        let refs_p = dir.join("refs.jsonl");
        let faults_p = dir.join("faults.jsonl");
        let out_dir = dir.join("out");
        let kernel_src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../lean/KLawC");
        fs::write(
            &laws_p,
            concat!(
                r#"{"id":"001234","name":"시험법","kind":"법률","level":1,"sha256":"aaaa1111bbbb2222","effective":"20260101","context":true,"articles":[{"code":1000,"deleted":false,"paras":[]}],"annexes":[]}"#,
                "\n",
                r#"{"id":"001234","name":"시험법","kind":"법률","level":1,"sha256":"cccc3333dddd4444","effective":"20260101","context":false,"articles":[{"code":1000,"deleted":false,"paras":[]},{"code":2000,"deleted":false,"paras":[]}],"annexes":[]}"#,
                "\n",
                r#"{"id":"001234","name":"시험법","kind":"법률","level":1,"sha256":"cccc3333dddd4444","effective":"20260101","context":false,"articles":[{"code":1000,"deleted":false,"paras":[]},{"code":2000,"deleted":false,"paras":[]}],"annexes":[]}"#,
                "\n"
            ),
        )
        .unwrap();
        fs::write(&refs_p, "").unwrap();
        fs::write(&faults_p, "").unwrap();
        let st = emit(&laws_p, &refs_p, &faults_p, &out_dir, &kernel_src).unwrap();
        assert_eq!(st.laws, 1, "동일 ID 법령은 1건으로 정규화되어야 함");
        let b_dir = out_dir.join("lean").join("KLawC").join("Laws");
        let mut def_count = 0usize;
        for ent in fs::read_dir(&b_dir).unwrap().flatten() {
            let txt = fs::read_to_string(ent.path()).unwrap();
            def_count += txt.matches("def L001234 :").count();
            if txt.contains("def L001234 :") {
                assert!(txt.contains("2000"), "비문맥 레코드의 조문(2000)이 유지되어야 함");
            }
        }
        assert_eq!(def_count, 1, "def L001234 는 정확히 1회만 출력되어야 함");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn emit_rejects_orphan_src_missing_dst_and_context_src_theorems() {
        let dir = std::env::temp_dir().join(format!("klaw_emit_590_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let laws_p = dir.join("laws.jsonl");
        let refs_p = dir.join("refs.jsonl");
        let faults_p = dir.join("faults.jsonl");
        let out_dir = dir.join("out");
        let kernel_src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../lean/KLawC");

        // 1. 고아 원본 인용 (laws 에 없는 src)
        fs::write(
            &laws_p,
            "{\"id\":\"000001\",\"name\":\"대상법\",\"kind\":\"법률\",\"sha256\":\"1111222233334444\",\"effective\":\"20260101\",\"context\":false,\"articles\":[{\"code\":1000,\"deleted\":false,\"paras\":[]}],\"annexes\":[]}\n",
        )
        .unwrap();
        fs::write(
            &refs_p,
            "{\"status\":\"ok\",\"src\":\"999999\",\"src_art\":1000,\"dst\":\"000001\",\"dst_name\":\"대상법\",\"dst_art\":1000,\"dst_para\":0,\"dst_item\":0}\n",
        )
        .unwrap();
        fs::write(&faults_p, "").unwrap();
        assert!(emit(&laws_p, &refs_p, &faults_p, &out_dir, &kernel_src).is_err());

        // 2. 없는 대상 법령(dst)을 참조하는 인용
        fs::write(
            &refs_p,
            "{\"status\":\"ok\",\"src\":\"000001\",\"src_art\":1000,\"dst\":\"888888\",\"dst_name\":\"없는법\",\"dst_art\":1000,\"dst_para\":0,\"dst_item\":0}\n",
        )
        .unwrap();
        assert!(emit(&laws_p, &refs_p, &faults_p, &out_dir, &kernel_src).is_err());

        // 3. 정의 없는 문맥 법령(context: true)을 원본으로 하는 정리
        fs::write(
            &laws_p,
            concat!(
                "{\"id\":\"000001\",\"name\":\"대상법\",\"kind\":\"법률\",\"sha256\":\"1111222233334444\",\"effective\":\"20260101\",\"context\":false,\"articles\":[{\"code\":1000,\"deleted\":false,\"paras\":[]}],\"annexes\":[]}\n",
                "{\"id\":\"000002\",\"name\":\"문맥원본법\",\"kind\":\"법률\",\"sha256\":\"5555666677778888\",\"effective\":\"20260101\",\"context\":true,\"articles\":[{\"code\":1000,\"deleted\":false,\"paras\":[]}],\"annexes\":[]}\n",
            ),
        )
        .unwrap();
        fs::write(
            &refs_p,
            "{\"status\":\"ok\",\"src\":\"000002\",\"src_art\":1000,\"dst\":\"000001\",\"dst_name\":\"대상법\",\"dst_art\":1000,\"dst_para\":0,\"dst_item\":0}\n",
        )
        .unwrap();
        assert!(emit(&laws_p, &refs_p, &faults_p, &out_dir, &kernel_src).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn emit_separates_same_id_across_different_kinds_without_overwriting() {
        let dir = std::env::temp_dir().join(format!("klaw_emit_631_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let laws_p = dir.join("laws.jsonl");
        let refs_p = dir.join("refs.jsonl");
        let faults_p = dir.join("faults.jsonl");
        let out_dir = dir.join("out");
        let kernel_src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../lean/KLawC");

        fs::write(
            &laws_p,
            concat!(
                "{\"id\":\"001234\",\"name\":\"갑법\",\"kind\":\"법률\",\"sha256\":\"1111222233334444\",\"effective\":\"20260101\",\"context\":false,\"articles\":[{\"code\":1000,\"deleted\":false,\"paras\":[]}],\"annexes\":[]}\n",
                "{\"id\":\"001234\",\"name\":\"갑조례\",\"kind\":\"조례\",\"sha256\":\"5555666677778888\",\"effective\":\"20260101\",\"context\":false,\"articles\":[{\"code\":1000,\"deleted\":false,\"paras\":[]}],\"annexes\":[]}\n",
            ),
        )
        .unwrap();
        fs::write(&refs_p, "").unwrap();
        fs::write(&faults_p, "").unwrap();

        let st = emit(&laws_p, &refs_p, &faults_p, &out_dir, &kernel_src).unwrap();
        assert_eq!(st.laws, 2, "법률과 조례가 같은 id 를 써도 둘 다 보존되어야 함 (#631)");
        let laws_dir = out_dir.join("lean/KLawC/Laws");
        let mut all_text = String::new();
        for ent in fs::read_dir(&laws_dir).unwrap() {
            let p = ent.unwrap().path();
            if p.extension().and_then(|x| x.to_str()) == Some("lean") {
                all_text.push_str(&fs::read_to_string(&p).unwrap());
            }
        }
        assert!(all_text.contains("def L001234 :"), "우선순위 높은 법률은 L001234 유지");
        assert!(all_text.contains("def L001234_k"), "조례는 해시 접미사로 분리 생성");
        let _ = fs::remove_dir_all(&dir);
    }
}

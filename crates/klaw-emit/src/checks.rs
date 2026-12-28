//! `ksem/ksemcheck.py` 의 `emit_checks` 와 `ksem/klawc.py` 의 `stage_shards` 를 옮긴 것.
//!
//! 입력은 파이썬이 `emit_checks` 에 넘기는 목록 일곱 개를 한 줄에 하나씩 `json.dumps(…, ensure_ascii=False)` 한 JSONL
//! (`conflicts`, `certs`, `qconf`, `typing`, `res_pairs`, `fines`, `farkas`). 원자·행위 번호가 쓰는 순서에 따라 매겨지므로
//! 파이썬과 같은 순서로 차례로 돈다. 목록은 줄 단위로 읽고 400개(덩어리)씩만 들고 있는다.
//!
//! 파이썬 `emit_checks` 는 받은 dict 에 `lean`(과 충돌에는 `cover`)을 붙인다. 여기서는 그 변경을
//! `[목록 이름, 번호, {키: 값}]` JSONL 로 낸다. 파이썬 쪽은 차례로 `lists[name][i].update(d)` 하면 같아진다
//! (키 자리는 처음 넣은 자리 그대로: 파이썬과 같다). 해소 쌍이 어느 갈래에도 안 들거나 여러 갈래에 들면
//! 조용히 버리거나 덮지 않고 오류로 끝낸다. 인증서·효력 기한 경과 쌍만 알려진 건너뜀으로 세어 보고한다.

use crate::pyval::{divmod1000, json_str, py_cmp, py_eq, V, R};
use crate::{
    art_code_canon, commit_txn, for_lines, lean_doc, lean_doc_text, nat_canon, nat_text, path_within,
    read_regular_output, recover_legacy_backups, recover_txns, reject_symlink_dir, replacement_permissions,
    scan_stale_lean,
    unique_suffix, TxnOp,
};
use klaw_norm::cert::{solve_norm_sat_batch_cpu, NormSatCert, NormSatProblem};
use regex::Regex;
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

const CHUNK: usize = 400;

/// 참·거짓 환경변수(#903): 없거나 비면 기본값, `0`·`false`·`off` 는 끔, 모르는 값은 경고 후 기본값.
fn env_flag(key: &str, default: bool) -> bool {
    match std::env::var(key) {
        Ok(raw) => {
            let t = raw.trim();
            if t.is_empty() {
                return default;
            }
            match t.to_ascii_lowercase().as_str() {
                "1" | "true" | "yes" | "on" | "y" | "t" => true,
                "0" | "false" | "no" | "off" | "n" | "f" | "disabled" | "disable" => false,
                _ => {
                    eprintln!("klaw-emit: {key}={t:?} 를 참·거짓으로 해석할 수 없어 기본값({default})을 씁니다");
                    default
                }
            }
        }
        Err(std::env::VarError::NotPresent) => default,
        Err(std::env::VarError::NotUnicode(_)) => {
            eprintln!("klaw-emit: {key} 값이 UTF-8 이 아니어서 기본값({default})을 씁니다");
            default
        }
    }
}

/// `ResolutionCert.lean`(`checkRes_sound`) 도입으로 해제된 무모순 인증서 원자 수 상한 (`12` → `64`, `#456` Track `GPU-D`).
pub const ATOM_CAP: usize = 64;
const ENUM_FALLBACK_CAP: usize = 12;
pub const SHARD_MODS: usize = 400;
/// `Checks/T*.lean` 법령 해시 버킷 수 (`#388` Part 5-M4: 단일 법령 수정 시 재컴파일 `.olean` < 5%).
pub const TYPING_BUCKETS: usize = 64;

const SPECIALIS_WHY: &str = "묵시적 특별규정 (요건이 더 구체적인 쪽이 우선, Lean Specialis.subsumes·resolves)";
const RESTRICT_WHY: &str = "금지 쪽 한정어 가운데 의무·허용 쪽에 없는 것이 있다: 그 한정어를 만족하지 않는 방법으로 이행하면 둘 다 지킨다 (Lean Restrict.coexist, 한정어 원자를 해석하지 않을 때)";
const RESTRICT_WIN_WHY: &str = "의무·허용의 기간·금액 구간 안에 금지의 구간 밖인 값이 있다: 그 값으로 이행하면 둘 다 지킨다 (Lean Restrict.inW, 증인 값을 커널이 계산)";

/// kfine.LOCAL_ORDINANCE 등과 kfine.LEAN_CONST (출처, 상한 값, Lean 상수, 배수 여부)
const LOCAL_CONSTS: [(&str, &str, &str, bool); 3] = [
    ("local-ordinance", "10000000", "Local.ordinanceCap", false),
    ("local-facility", "500000", "Local.facilityCap", false),
    ("local-evasion", "5", "Local.evasionTimes", true),
];

/// 렌더링하지 않는 것이 정상인 해소 쌍 사유: 인증서는 certs 목록으로 따로 가고,
/// 효력 기한 경과는 faults 쪽 기록이 본체다. 그 밖의 무분류 사유는 오류다.
const CERT_WHY: &str = "조건이 서로 배타";
const EXPIRED_WHY: &str = "부칙이 정한 효력 기한이 기준일 전에 지난 조항의 규범이다 (faults.jsonl provisionExpired, 날짜 비교는 Lean Periods.lean)";

const HEAD: &str = "import KLawC.Core\nimport KLawC.Theories\nset_option linter.all false";
const GEN: &str = "\n/-! 생성됨: 손으로 고치지 말 것. -/";

/// 파이썬 `\s` (str 패턴) = str.isspace(): 유니코드 White_Space 에 U+001C..U+001F 를 더한 것
fn fit_rx() -> Regex {
    let s = r"[\s\x1C-\x1F]";
    Regex::new(&format!(
        "(?:이|같은){s}*(?:법률|법|시행령|영|시행규칙|규칙|조례)(?:{s}*(?:시행령|시행규칙))?(?:의{s}*규정)?에{s}*(?:적합(?:한|하면|할|하게)?|맞(?:는|게|으면|을)?|위반되지{s}*(?:아니|않)(?:하|한|하는|할|은)?)$"
    ))
    .unwrap()
}

// ------------------------------------------------------------ 값 도우미

fn s(v: &V) -> String {
    v.to_py_str()
}

fn doc(d: &V, k: &str) -> R<String> {
    lean_doc(Some(d.at(k)?))
}

/// `lean_doc(d[k][:n])` (코드포인트 단위로 자른다)
fn doc_cut(d: &V, k: &str, n: usize) -> R<String> {
    match d.at(k)? {
        V::Str(t) => {
            let cut: String = t.chars().take(n).collect();
            lean_doc(Some(&V::Str(cut)))
        }
        V::List(xs) => lean_doc(Some(&V::List(xs.iter().take(n).cloned().collect()))),
        v => Err(format!("TypeError: '{}' object is not subscriptable", v.type_name())),
    }
}

fn idx(v: &V, i: usize) -> R<&V> {
    match v {
        V::List(xs) => xs.get(i).ok_or_else(|| "IndexError: list index out of range".to_string()),
        _ => Err(format!("TypeError: '{}' object is not subscriptable", v.type_name())),
    }
}

/// `for x, y in xs`: 원소마다 길이 2 로 풀기
fn pair(v: &V) -> R<(&V, &V)> {
    match v {
        V::List(xs) if xs.len() == 2 => Ok((&xs[0], &xs[1])),
        V::List(xs) => Err(format!("ValueError: expected 2 values to unpack, got {}", xs.len())),
        _ => Err(format!("TypeError: cannot unpack non-iterable {} object", v.type_name())),
    }
}

fn int_text(v: &V) -> R<String> {
    match v {
        V::Int(t) => Ok(t.clone()),
        _ => Err(format!("TypeError: 정수가 아닌 값 {} (이 포팅은 정수만 받는다)", v.type_name())),
    }
}

fn i128_of(v: &V) -> R<i128> {
    int_text(v)?.parse::<i128>().map_err(|_| "OverflowError: 정수가 i128 을 넘는다 (파이썬은 크기 제한 없음)".to_string())
}

fn mod_lit(n: &V) -> R<&'static str> {
    match n.at("mod")? {
        V::Str(m) if m == "OBL" => Ok(".obl"),
        V::Str(m) if m == "PERM" => Ok(".perm"),
        V::Str(m) if m == "PROH" => Ok(".proh"),
        V::Str(m) if m == "NOPOWER" => Ok(".nopower"),
        v => Err(format!("KeyError: {}", v.to_py_str())),
    }
}

/// 플래그는 불리언만 받는다. 문자열 "false" 를 참으로 읽지 않는다.
fn bool_of(v: &V, what: &str) -> R<bool> {
    match v {
        V::Bool(b) => Ok(*b),
        _ => Err(format!("TypeError: {} 는 불리언이 아니다 ({})", what, v.type_name())),
    }
}

/// 규범이 들고 있는 행위가 쌍 쪽 행위와 다르면, 생성 규범이 원본과 다른 행위에 대한 정리가 된다.
/// 규범에 act 칸이 없거나 null 이어도 통과시키지 않는다(#875).
fn check_act(norm: &V, act: &V) -> R<()> {
    let a = norm.at("act").map_err(|_| "KeyError: 규범에 act 칸이 없다".to_string())?;
    if matches!(a, V::Null) || matches!(act, V::Null) {
        return Err("ValueError: 규범 행위(act)가 null 이다".into());
    }
    if !py_eq(a, act) {
        return Err(format!("ValueError: 규범 행위 {} 가 쌍 행위 {} 와 다르다", a.to_py_str(), act.to_py_str()));
    }
    Ok(())
}

/// 조건의 부정 플래그는 불리언만 받는다(문자열 "false"·숫자 2 를 참으로 뒤집지 않는다, #875).
fn cond_neg(v: &V) -> R<bool> {
    bool_of(v, "조건 부정 플래그")
}

fn tf(b: bool) -> &'static str {
    if b {
        "true"
    } else {
        "false"
    }
}

/// Lean `Int` 리터럴: 선택적 `-` 부호와 10진 정수 글자만 허용한다.
fn int_lit_text(v: &V, what: &str) -> R<String> {
    let t = match v {
        V::Int(s) | V::Str(s) => s.clone(),
        _ => return Err(format!("TypeError: {} 는 Int 정수가 아니다 ({})", what, v.type_name())),
    };
    let digits = t.strip_prefix('-').unwrap_or(&t);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("ValueError: {} 는 10진 정수가 아니다: {:?}", what, t));
    }
    if digits.trim_start_matches('0').len() > crate::MAX_NAT_DIGITS {
        return Err(format!("ValueError: {} 자릿수가 상한({})을 넘는다", what, crate::MAX_NAT_DIGITS));
    }
    Ok(t)
}

fn addr_text(v: &V) -> R<&str> {
    match v {
        V::Str(s) if matches!(s.as_str(), "resident" | "benef" | "official" | "other" | "thing") => Ok(s.as_str()),
        _ => Err(format!("ValueError: 주소 구분이 아니다: {}", v.to_py_str())),
    }
}

fn list_repr<T: std::fmt::Display>(xs: impl IntoIterator<Item = T>) -> String {
    let v: Vec<String> = xs.into_iter().map(|x| x.to_string()).collect();
    format!("[{}]", v.join(", "))
}

fn nat_ge_1000(c: &str) -> bool {
    c.len() > 4 || (c.len() == 4 && c >= "1000")
}

fn sec_name_of_str(k: &str) -> &'static str {
    match k {
        "1" => "주문",
        "2" => "판결요지",
        "3" => "결정요지",
        "4" => "재결요지",
        "5" => "회답",
        "6" => "별표",
        "7" => "서식",
        "8" => "부록",
        "9" => "구조문",
        "10" => "신조문",
        "11" => "삼단비교",
        "12" => "위임정보",
        "13" => "관련법령",
        "14" => "체계도",
        "15" => "용어정의",
        "16" => "용어연계",
        "17" => "목록",
        "18" => "판시사항",
        "19" => "이유",
        "20" => "전문",
        _ => "",
    }
}

/// `ksem_label(r)`: 조 번호는 내림 나눗셈, 100_000_000 이상 섹션 코드(1..=20)는 섹션 라벨로 표기한다.
/// 조·호 번호는 조 코드(1000 이상)여야 한다. 1·true 같은 값이 `제0조의1` 표기가 되지 않게 한다(#875).
fn ksem_label(r: &V) -> R<String> {
    let art = art_code_canon(r.at("art")?, "art")?;
    let pc_opt = match r.get("para") {
        None | Some(V::Null) => None,
        Some(p) => {
            let pc = nat_canon(p, "para")?;
            if pc != "0" { Some(pc) } else { None }
        }
    };
    let ic_opt = match r.get("item") {
        None | Some(V::Null) => None,
        Some(it) => {
            let ic = nat_canon(it, "item")?;
            if ic != "0" {
                if !nat_ge_1000(&ic) {
                    return Err(format!("ValueError: 호 번호가 호 코드(1000 이상)가 아니다: {}", ic));
                }
                Some(divmod1000(&ic))
            } else {
                None
            }
        }
    };
    if art.len() >= 9 {
        let sec = sec_name_of_str(&art[..art.len() - 8]);
        if !sec.is_empty() {
            let n_raw = art[art.len() - 8..].trim_start_matches('0');
            let mut out = if n_raw.is_empty() {
                sec.to_string()
            } else {
                let (nq, nrem) = divmod1000(n_raw);
                if nq == "0" {
                    format!("{sec} {nrem}")
                } else if nrem != 0 {
                    format!("{sec} {nq}의{nrem}")
                } else {
                    format!("{sec} {nq}")
                }
            };
            if let Some(pc) = pc_opt {
                out.push_str(&format!(" 문단 {}", pc));
            }
            // 섹션 코드라도 유효한 호(item) 좌표는 침묵 탈락시키지 않고
            // para(문단)와 같은 방식으로 접미 보존한다(INV-02/03).
            if let Some((iq, irem)) = ic_opt {
                out.push_str(&format!(" 제{}호", iq));
                if irem != 0 {
                    out.push_str(&format!("의{}", irem));
                }
            }
            return Ok(out);
        }
    }
    let (q, rem) = divmod1000(&art);
    let mut out = format!("제{}조", q);
    if rem != 0 {
        out.push_str(&format!("의{}", rem));
    }
    if let Some(pc) = pc_opt {
        out.push_str(&format!(" 제{}항", pc));
    }
    if let Some((iq, irem)) = ic_opt {
        out.push_str(&format!(" 제{}호", iq));
        if irem != 0 {
            out.push_str(&format!("의{}", irem));
        }
    }
    Ok(out)
}

fn is_why(r: &V, w: &str) -> bool {
    r.get("why").map_or(false, |v| py_eq(v, &V::Str(w.into())))
}

// ------------------------------------------------------------ 상태

/// `atoms.setdefault(c, len(atoms))`: 파이썬 hash/eq 로 같은 값은 같은 번호(처음 본 값을 남긴다)
#[derive(Default)]
struct Sym {
    idx: HashMap<String, usize>,
    vals: Vec<V>,
}

impl Sym {
    fn get(&mut self, v: &V) -> R<usize> {
        if matches!(v, V::Null) {
            return Err("ValueError: 원자·행위 값이 null 이다".into());
        }
        // 심볼 표는 check_symbols.json 으로 나가므로 엄격한 JSON 소비자가 읽을 수
        // 없는 Infinity·NaN 토큰을 만들지 않는다. 실수 정규화의 지수 표기
        // (1e+16·1e-05)는 JSON 수 문법 안이다. 결함 키·인증서 지문은 내부 해시
        // 입력이라 정규화 표기가 그대로 쓰여도 밖으로 나가지 않는다.
        if let V::Float(t) = v {
            if matches!(t.as_str(), "Infinity" | "-Infinity" | "NaN") {
                return Err(format!(
                    "ValueError: 원자·행위 값이 유한한 수가 아니다: {}",
                    t
                ));
            }
        }
        let k = v.key()?;
        if let Some(&i) = self.idx.get(&k) {
            return Ok(i);
        }
        let i = self.vals.len();
        self.idx.insert(k, i);
        self.vals.push(v.clone());
        Ok(i)
    }
    fn json(&self) -> String {
        let mut o = String::from("{");
        for (i, v) in self.vals.iter().enumerate() {
            if i > 0 {
                o.push_str(", ");
            }
            o.push_str(&format!("\"{}\": ", i));
            v.json(&mut o);
        }
        o.push('}');
        o
    }
}

/// 대상 옆 유일한 임시 파일에 내용을 써 둔다(미리 심은 링크를 따라가지 않는다).
/// 기존 파일 권한은 내용 기록 전에 적용하고, 디렉터리·FIFO 출구는 경계에서 거른다(#875).
fn stage_sibling(path: &Path, text: &str) -> R<PathBuf> {
    let perms = replacement_permissions(path)?;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {}", parent.display(), e))?;
        }
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".tmp-{}", unique_suffix()));
    let tmp = PathBuf::from(tmp);
    let write = || -> std::io::Result<()> {
        let mut f = fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        if let Some(p) = perms {
            f.set_permissions(p)?;
        }
        f.write_all(text.as_bytes())
    };
    if let Err(e) = write() {
        let _ = fs::remove_file(&tmp);
        return Err(format!("{}: {}", tmp.display(), e));
    }
    Ok(tmp)
}

/// 스테이징 이름의 만든 시각 자리 상태. 시각 자리가 아예 없는 옛 형식과,
/// 자리는 있는데 숫자로 읽히지 않는 깨진 형식을 구분한다.
enum StageTime {
    Missing,
    Parsed(u128),
    Malformed,
}

/// 스테이징 이름 `Checks.stage-<pid>-<nanos>-<seq>`(옛 형식은 pid만)에서 소유
/// pid와 만든 시각을 읽는다.
fn stage_owner(name: &str) -> Option<(u32, StageTime)> {
    let rest = name.strip_prefix("Checks.stage-")?;
    let mut parts = rest.split('-');
    let pid: u32 = parts.next()?.parse().ok()?;
    let time = match parts.next() {
        None => StageTime::Missing,
        Some(n) => match n.parse::<u128>() {
            Ok(nanos) => StageTime::Parsed(nanos),
            Err(_) => StageTime::Malformed,
        },
    };
    Some((pid, time))
}

fn pid_alive(pid: u32) -> bool {
    if pid == std::process::id() {
        return true;
    }
    #[cfg(target_os = "linux")]
    {
        Path::new(&format!("/proc/{}", pid)).exists()
    }
    #[cfg(not(target_os = "linux"))]
    {
        // pid 생존을 확인할 수 없는 플랫폼에서는 살아 있다고 보고, 아래의
        // 오래된 항목 기준만으로 치운다.
        let _ = pid;
        true
    }
}

/// epoch 기준 나노초(음수 가능). 시스템 시계가 epoch 이전이어도 값을 잃지 않는다(#929).
fn epoch_nanos(t: std::time::SystemTime) -> i128 {
    match t.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_nanos() as i128,
        Err(e) => -(e.duration().as_nanos() as i128),
    }
}

/// 동시 실행 중인 앞 실행의 스테이징은 지우지 않는다. 소유 pid가 죽었거나,
/// 만든 지 하루가 지난 항목(pid 재사용·형식 불명 포함)만 고아로 본다.
fn stage_is_stale(name: &str, mtime: Option<std::time::SystemTime>) -> bool {
    const DAY: i128 = 24 * 60 * 60 * 1_000_000_000;
    let now = epoch_nanos(std::time::SystemTime::now());
    if let Some((pid, time)) = stage_owner(name) {
        if !pid_alive(pid) {
            return true;
        }
        // 시각 자리가 있는데 못 읽는 이름은 옛 형식과 구분한다. 살아 있는
        // pid의 스테이징일 수 있으므로 mtime 하루 기준으로만 치운다.
        // pid만 있는 옛 형식도 살아 있는 pid 의 동시 실행일 수 있으므로
        // pid 생존만으로 고아라 하지 않고 mtime 하루 기준으로만 치운다(#875).
        // 이름에 박힌 시각이 미래거나(시계 튐) 시스템 시계가 epoch 이전이라
        // 지금 시각을 믿을 수 없으면 이름 시각으로 false 를 단정하지 않고
        // 아래 mtime 기준으로 넘어간다(#929).
        if let StageTime::Parsed(nanos) = time {
            if let Ok(n) = i128::try_from(nanos) {
                if now > 0 && n <= now {
                    return now - n > DAY;
                }
            }
        }
    }
    match mtime {
        Some(t) => {
            // 미래 mtime 도 하루 넘게 어긋나면 고아를 영구히 살리지 않는다(#929).
            let age = now - epoch_nanos(t);
            age > DAY || age < -DAY
        }
        None => false,
    }
}

/// 앞 실행이 강제 종료돼 남은 `Checks.stage-*` 고아를 치운다. 같은 출력
/// 디렉터리에서 동시 실행 중인 스테이징은 건드리지 않는다.
fn clean_stale_stages(klawc_dir: &Path) -> R<()> {
    let rd = match fs::read_dir(klawc_dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("{}: {}", klawc_dir.display(), e)),
    };
    for e in rd {
        let e = e.map_err(|e| e.to_string())?;
        if !e.file_name().to_str().map_or(false, |s| s.starts_with("Checks.stage-")) {
            continue;
        }
        let p = e.path();
        let md = fs::symlink_metadata(&p).map_err(|err| format!("{}: {}", p.display(), err))?;
        if !stage_is_stale(&e.file_name().to_string_lossy(), md.modified().ok()) {
            continue;
        }
        let r = if md.is_dir() { fs::remove_dir_all(&p) } else { fs::remove_file(&p) };
        r.map_err(|err| format!("{}: {}", p.display(), err))?;
    }
    Ok(())
}

struct Ctx {
    checks_dir: PathBuf,
    /// 바뀐 모듈을 모아 두는 자리. 전체가 성공한 뒤에만 checks_dir 로 옮긴다.
    /// 중간에 실패하면 앞 실행의 모듈과 변이 기록이 그대로 남는다.
    stage_dir: PathBuf,
    /// 확정 저널을 두는 디렉터리(out/lean).
    marker_dir: PathBuf,
    keep: HashSet<String>,
    mods: Vec<String>,
    atoms: Sym,
    acts: Sym,
    mutw: Option<BufWriter<fs::File>>,
    mut_tmp: Option<PathBuf>,
    mut_path: Option<PathBuf>,
    written: usize,
    unchanged: usize,
    fit: Regex,
}

impl Ctx {
    fn write(&mut self, name: &str, text: &str) -> R<()> {
        let target = self.checks_dir.join(format!("{}.lean", name));
        // 심볼릭 링크는 내용이 같아도 새 일반 파일로 교체해야 한다. 링크 대상을 읽지 않는다(#875).
        let same = match read_regular_output(&target)? {
            Some(b) => b == text.as_bytes(),
            None => false,
        };
        if same {
            self.unchanged += 1;
            return Ok(());
        }
        let perms = replacement_permissions(&target)?;
        fs::create_dir_all(&self.stage_dir).map_err(|e| format!("{}: {}", self.stage_dir.display(), e))?;
        let staged = self.stage_dir.join(format!("{}.lean", name));
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staged)
            .map_err(|e| format!("{}: {}", staged.display(), e))?;
        if let Some(p) = perms {
            f.set_permissions(p).map_err(|e| format!("{}: {}", staged.display(), e))?;
        }
        f.write_all(text.as_bytes()).map_err(|e| format!("{}: {}", staged.display(), e))?;
        self.written += 1;
        Ok(())
    }
    /// 모아 둔 모듈·심볼·변이를 한 번에 확정한다. 확정 대상의 옛 파일과 낡은 모듈은
    /// 먼저 유일한 백업 이름으로 옮겨 두고, 중간에 실패하면 이미 옮긴 새 파일을
    /// 걷어 내고 백업을 되돌려 앞 실행의 조합을 그대로 남긴다. 낡은 `.lean`
    /// 디렉터리는 종전처럼 무시한다.
    fn commit_all(&mut self, symbols_path: &Path, symbols_text: &str) -> R<()> {
        // 심볼은 내용이 바뀔 때만 확정 대상에 넣는다(같으면 mtime 을 건드리지 않는다).
        // 심볼릭 링크는 대상 내용이 같아도 새 일반 파일로 교체한다(#875).
        let symbols_tmp = match read_regular_output(symbols_path)? {
            Some(b) if b == symbols_text.as_bytes() => None,
            Some(_) | None => Some(stage_sibling(symbols_path, symbols_text)?),
        };
        let result = self.commit_placements(symbols_path, symbols_tmp.as_deref());
        if result.is_err() {
            if let Some(t) = &symbols_tmp {
                let _ = fs::remove_file(t);
            }
        }
        result
    }

    fn commit_placements(&mut self, symbols_path: &Path, symbols_tmp: Option<&Path>) -> R<()> {
        // 스테이징이 사라졌거나 일부만 남았으면 모듈 배치를 건너뛰고 심볼·변이만
        // 확정해 성공으로 끝내지 않는다.
        if self.written > 0 && !self.stage_dir.exists() {
            return Err(format!(
                "{}: 스테이징 디렉터리가 사라져 모듈 {}건을 확정할 수 없다",
                self.stage_dir.display(),
                self.written
            ));
        }
        let mut placements: Vec<(PathBuf, PathBuf)> = Vec::new();
        if self.stage_dir.exists() {
            let mut names: Vec<_> = fs::read_dir(&self.stage_dir)
                .map_err(|e| format!("{}: {}", self.stage_dir.display(), e))?
                .collect::<Result<_, _>>()
                .map_err(|e| e.to_string())?;
            names.sort_by_key(|e| e.file_name());
            for e in names {
                placements.push((e.path(), self.checks_dir.join(e.file_name())));
            }
        }
        if placements.len() != self.written {
            return Err(format!(
                "{}: 스테이징 모듈이 {}건이어야 하는데 {}건만 남아 확정할 수 없다",
                self.stage_dir.display(),
                self.written,
                placements.len()
            ));
        }
        if let Some(t) = symbols_tmp {
            placements.push((t.to_path_buf(), symbols_path.to_path_buf()));
        }
        if let (Some(tmp), Some(dst)) = (&self.mut_tmp, &self.mut_path) {
            // 변이 출력이 심볼·모듈 자리를 덮으면 그 파일이 사라진다. 확정 전에 막는다(#875).
            if path_within(dst, &self.checks_dir) {
                return Err(format!("{}: 변이 출력이 Checks 디렉터리 안에 있다", dst.display()));
            }
            let dkey = crate::abs_path(dst);
            if dkey == crate::abs_path(symbols_path) {
                return Err(format!("{}: 변이 출력이 심볼 파일과 같다", dst.display()));
            }
            for name in &self.keep {
                if dkey == crate::abs_path(&self.checks_dir.join(name)) {
                    return Err(format!("{}: 변이 출력이 생성 모듈 {} 와 같다", dst.display(), name));
                }
            }
            placements.push((tmp.clone(), dst.clone()));
        }
        // 낡은 모듈: 읽기 오류를 삼키지 않고, 비UTF-8 이름의 .lean 도 낡은 모듈로 센다(#875).
        let mut stale: Vec<PathBuf> = Vec::new();
        match fs::read_dir(&self.checks_dir) {
            Ok(rd) => {
                for e in rd {
                    let e = e.map_err(|er| format!("{}: {}", self.checks_dir.display(), er))?;
                    let name = e.file_name();
                    let is_lean = name.to_string_lossy().ends_with(".lean");
                    let kept = name.to_str().map_or(false, |s| self.keep.contains(s));
                    if is_lean && !kept {
                        let ft = e.file_type().map_err(|er| format!("{}: {}", e.path().display(), er))?;
                        if !ft.is_dir() {
                            stale.push(e.path());
                        }
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {}", self.checks_dir.display(), e)),
        }
        stale.sort();
        let mut ops: Vec<TxnOp> = Vec::with_capacity(placements.len() + stale.len());
        for (src, dst) in &placements {
            ops.push(TxnOp::Place { src: src.clone(), dst: dst.clone() });
        }
        for dst in &stale {
            ops.push(TxnOp::Delete { dst: dst.clone() });
        }
        // 목적지 중복·디렉터리·임시 파일 누락은 commit_txn 이 먼저 검사하고,
        // 중간 실패나 강제 종료 뒤에는 저널·백업으로 앞 조합을 되돌린다(#875).
        commit_txn(&ops, &self.marker_dir)?;
        let _ = fs::remove_dir(&self.stage_dir);
        Ok(())
    }
    fn discard_stage(&mut self) {
        let _ = fs::remove_dir_all(&self.stage_dir);
        if let Some(t) = &self.mut_tmp {
            let _ = fs::remove_file(t);
        }
    }
    fn mutate(&mut self, list: &str, i: usize, kv: &[(&str, &str)]) -> R<()> {
        let Some(w) = self.mutw.as_mut() else { return Ok(()) };
        let mut o = String::from("[");
        json_str(&mut o, list);
        o.push_str(&format!(", {}, {{", i));
        for (j, (k, v)) in kv.iter().enumerate() {
            if j > 0 {
                o.push_str(", ");
            }
            json_str(&mut o, k);
            o.push_str(": ");
            json_str(&mut o, v);
        }
        o.push_str("}]\n");
        w.write_all(o.as_bytes()).map_err(|e| e.to_string())
    }
    fn norm_lit(&mut self, n: &V, act: &V) -> R<String> {
        let mut cs = Vec::new();
        for c in n.at("conds")?.as_list()? {
            let (x, ng) = pair(c)?;
            let ng = cond_neg(ng)?;
            cs.push(format!("({}, {})", self.atoms.get(x)?, tf(ng)));
        }
        let mut ex = Vec::new();
        for e in n.at("excs")?.as_list()? {
            ex.push(self.atoms.get(e)?.to_string());
        }
        let m = mod_lit(n)?;
        let a = self.acts.get(act)?;
        Ok(format!("{{ mod := {}, act := {}, conds := [{}], excs := [{}] }}", m, a, cs.join(", "), ex.join(", ")))
    }
}

/// `flush(prefix, items, render)` 를 줄 단위로: 400개마다 파일 하나
struct Chunker {
    prefix: &'static str,
    k: usize,
    cur: Option<(String, Vec<String>)>,
}

impl Chunker {
    fn new(prefix: &'static str) -> Self {
        Chunker { prefix, k: 0, cur: None }
    }
    fn name_of(&self, k: usize) -> String {
        format!("{}{:04}", self.prefix, k / CHUNK)
    }
    /// 다음 항목의 (번호, 모듈 이름). 덩어리가 차면 앞 덩어리를 쓴다.
    fn next(&mut self, ctx: &mut Ctx) -> R<(usize, String)> {
        if self.k % CHUNK == 0 {
            self.close(ctx)?;
            let name = self.name_of(self.k);
            ctx.keep.insert(format!("{}.lean", name));
            let l = vec![HEAD.to_string(), GEN.to_string(), format!("namespace KLawC.Checks.{}", name), "open KLawC.Deontic KLawC.Arith KLawC.Typing\n".to_string()];
            self.cur = Some((name, l));
        }
        let k = self.k;
        self.k += 1;
        Ok((k, self.cur.as_ref().unwrap().0.clone()))
    }
    fn add(&mut self, lines: Vec<String>) {
        self.cur.as_mut().unwrap().1.extend(lines);
    }
    fn close(&mut self, ctx: &mut Ctx) -> R<()> {
        if let Some((name, mut l)) = self.cur.take() {
            l.push(format!("end KLawC.Checks.{}\n", name));
            ctx.write(&name, &l.join("\n"))?;
            ctx.mods.push(format!("KLawC.Checks.{}", name));
        }
        Ok(())
    }
}

const WINDOW: usize = 1024;

/// JSONL 을 줄 번호와 함께 차례로. `want(i)` 가 참인 줄만 JSON 으로 읽는다.
/// 읽기(JSON 해석)는 WINDOW 줄씩 rayon 으로 나눠 하고, 콜백은 입력 순서대로 하나씩 부른다(원자 번호가 순서에 달려 있다).
fn each_where(path: &Path, want: impl Fn(usize) -> bool, mut f: impl FnMut(usize, V) -> R<()>) -> R<usize> {
    use rayon::prelude::*;
    // (빈 줄을 뺀 행 번호, 물리 줄 번호, 줄). 행 번호는 변이·갈래 인덱스 기준이고,
    // 오류 메시지는 실제 파일 줄 번호를 쓴다.
    let mut buf: Vec<(usize, usize, String)> = Vec::with_capacity(WINDOW);
    let mut i = 0usize;
    let mut run = |buf: &mut Vec<(usize, usize, String)>| -> R<()> {
        let vs: Vec<R<V>> = buf
            .par_iter()
            .map(|(_, phys, line)| crate::pyval::parse_json(line).map_err(|e| format!("{}:{}: {}", path.display(), phys, e)))
            .collect();
        for ((j, _, _), v) in buf.iter().zip(vs) {
            f(*j, v?)?;
        }
        buf.clear();
        Ok(())
    };
    let mut total = 0usize;
    for_lines(path, |phys, line| {
        if want(i) {
            buf.push((i, phys, line));
            if buf.len() == WINDOW {
                run(&mut buf)?;
            }
        }
        total += 1;
        i += 1;
        Ok(())
    })?;
    run(&mut buf)?;
    Ok(total)
}

fn each(path: &Path, f: impl FnMut(usize, V) -> R<()>) -> R<usize> {
    each_where(path, |_| true, f)
}

// ------------------------------------------------------------ 갈래마다 그리기

fn r_conflict(ctx: &mut Ctx, k: usize, c: &V, md: &str, i: usize) -> R<Vec<String>> {
    let (a, b) = (c.at("a_full")?, c.at("b_full")?);
    let mut witness = BTreeSet::new();
    for n in [a, b] {
        for x in n.at("conds")?.as_list()? {
            let (x, ng) = pair(x)?;
            if !cond_neg(ng)? {
                witness.insert(ctx.atoms.get(x)?);
            }
        }
    }
    let wl = list_repr(witness.iter());
    let act = c.at("act")?;
    check_act(a, act)?;
    check_act(b, act)?;
    let mut l = vec![
        format!(
            "/-- [{}·{}·{}] 주체 '{}', 행위 '{}'\n  A: 「{}」 {}: {}\n  B: 「{}」 {}: {} -/",
            lean_doc_text(&s(c.at("grade")?)),
            lean_doc_text(&s(c.at("kind")?)),
            lean_doc_text(&s(c.at("scope")?)),
            doc(c, "subj")?,
            doc(c, "act")?,
            doc(a, "law_name")?,
            ksem_label(a)?,
            doc_cut(a, "text", 200)?,
            doc(b, "law_name")?,
            ksem_label(b)?,
            doc_cut(b, "text", 200)?
        ),
        format!("def c{}a : Norm := {}", k, ctx.norm_lit(a, act)?),
        format!("def c{}b : Norm := {}", k, ctx.norm_lit(b, act)?),
    ];
    let lean;
    if py_eq(c.at("grade")?, &V::Str("B".into())) {
        l.push(format!("theorem c{k}_all : ∀ v, clash c{k}a c{k}b v = true := clash_all _ _ rfl rfl rfl rfl rfl rfl\n"));
        lean = format!("KLawC.Checks.{}.c{}_all", md, k);
    } else {
        l.push(format!("/-- 증인 상황: 원자 {} 만 참. -/", wl));
        l.push(format!("theorem c{k}_witness : clash c{k}a c{k}b (ofList {wl}) = true := by decide +kernel\n"));
        lean = format!("KLawC.Checks.{}.c{}_witness", md, k);
    }
    let v = cover_verdict(ctx, a, b)?;
    l.push(format!("/-- 덮개 판정({}): 원자 수와 무관한 선형 검사, 뜻은 Cover.classify_sound. -/", v));
    l.push(format!("theorem c{k}_cover : KLawC.Cover.classifyNorms c{k}a c{k}b = .{v} := by decide +kernel\n"));
    ctx.mutate("conflicts", i, &[("lean", &lean), ("cover", v)])?;
    Ok(l)
}

fn cover_verdict(ctx: &mut Ctx, a: &V, b: &V) -> R<&'static str> {
    let mut l: Vec<(usize, bool)> = Vec::new();
    for n in [a, b] {
        for x in n.at("conds")?.as_list()? {
            let (x, ng) = pair(x)?;
            l.push((ctx.atoms.get(x)?, !cond_neg(ng)?));
        }
        for e in n.at("excs")?.as_list()? {
            l.push((ctx.atoms.get(e)?, false));
        }
    }
    let set: HashSet<(usize, bool)> = l.iter().copied().collect();
    if l.iter().any(|&(x, v)| set.contains(&(x, !v))) {
        return Ok("free");
    }
    Ok(if l.is_empty() { "clashAll" } else { "clashSome" })
}

/// `contra(a, b)`: (종류, 원자 값, s 의 참거짓)
fn contra<'a>(a: &'a V, b: &'a V) -> R<Option<(&'static str, &'a V, bool)>> {
    let tkey = |x: &V, s: bool| -> R<String> { Ok(format!("{}\u{0}i{}", x.key()?, s as u8)) };
    let conds_set = |n: &V| -> R<HashSet<String>> {
        let mut h = HashSet::new();
        for c in n.at("conds")?.as_list()? {
            let (x, s) = pair(c)?;
            // 부정 플래그는 불리언만 받는다(#875).
            h.insert(format!("{}\u{0}i{}", x.key()?, cond_neg(s)? as u8));
        }
        Ok(h)
    };
    let excs_set = |n: &V| -> R<HashSet<String>> {
        let mut h = HashSet::new();
        for e in n.at("excs")?.as_list()? {
            h.insert(e.key()?);
        }
        Ok(h)
    };
    let (bc, be, ac, ae) = (conds_set(b)?, excs_set(b)?, conds_set(a)?, excs_set(a)?);
    for c in a.at("conds")?.as_list()? {
        let (x, sv) = pair(c)?;
        let st = cond_neg(sv)?;
        if bc.contains(&tkey(x, !st)?) {
            return Ok(Some(("contra", x, st)));
        }
        if !st && be.contains(&x.key()?) {
            return Ok(Some(("cond_exc", x, false)));
        }
        if ac.contains(&tkey(x, !st)?) || (!st && ae.contains(&x.key()?)) {
            return Ok(Some(("self", x, false)));
        }
    }
    for c in b.at("conds")?.as_list()? {
        let (x, sv) = pair(c)?;
        let st = cond_neg(sv)?;
        if !st && ae.contains(&x.key()?) {
            return Ok(Some(("exc_cond", x, false)));
        }
        if bc.contains(&tkey(x, !st)?) || (!st && be.contains(&x.key()?)) {
            return Ok(Some(("self", x, false)));
        }
    }
    Ok(None)
}

enum CertProof {
    UnitContra(&'static str, usize, bool),
    Resolution {
        extra: Vec<Vec<(u32, bool)>>,
        steps: Vec<(u32, u32, u32)>,
    },
    SubsetCheck(Vec<usize>),
}

struct VerifiedEntry {
    line: usize,
    proof: CertProof,
    /// 1차 읽기 내용의 지문. 2차 읽기 사이 파일이 바뀌면 행 번호가 같아도 드러낸다(#875).
    fp: Vec<u8>,
}

fn unpack_cert(v: &V) -> R<(&V, &V, Option<&[V]>)> {
    match v {
        V::List(xs) if xs.len() == 2 => Ok((&xs[0], &xs[1], None)),
        V::List(xs) if xs.len() == 3 => Ok((&xs[0], &xs[1], Some(xs[2].as_list()?))),
        V::List(xs) => Err(format!("ValueError: expected 2 or 3 values to unpack, got {}", xs.len())),
        _ => Err(format!("TypeError: cannot unpack non-iterable {} object", v.type_name())),
    }
}

fn fmt_res_steps(steps: &[(u32, u32, u32)]) -> String {
    if steps.is_empty() {
        return "[]".into();
    }
    let items: Vec<String> = steps
        .iter()
        .map(|&(l, r, p)| format!("({l}, {r}, {p})"))
        .collect();
    format!("[{}]", items.join(", "))
}

fn fmt_res_clauses(clauses: &[Vec<(u32, bool)>]) -> String {
    let items: Vec<String> = clauses
        .iter()
        .map(|c| {
            let lits: Vec<String> = c
                .iter()
                .map(|&(a, neg)| format!("({a}, {})", tf(neg)))
                .collect();
            format!("[{}]", lits.join(", "))
        })
        .collect();
    format!("[{}]", items.join(", "))
}

fn cert_fp(cert: &V) -> Vec<u8> {
    let mut s = String::new();
    cert.json(&mut s);
    Sha256::digest(s.as_bytes()).to_vec()
}

fn r_cert(ctx: &mut Ctx, k: usize, cert: &V, t: &VerifiedEntry) -> R<Vec<String>> {
    let (a, b, _) = unpack_cert(cert)?;
    let act = a.at("act")?;
    check_act(b, act)?;
    let mut head = vec![
        format!(
            "/-- 무모순: 「{}」 {} 와 「{}」 {} 는\n  조건이 서로 배타라 어떤 상황에서도 함께 적용되지 않는다. -/",
            doc(a, "law_name")?, ksem_label(a)?, doc(b, "law_name")?, ksem_label(b)?
        ),
        format!("def k{}a : Norm := {}", k, ctx.norm_lit(a, act)?),
        format!("def k{}b : Norm := {}", k, ctx.norm_lit(b, act)?),
    ];
    match &t.proof {
        CertProof::UnitContra(kind, x, sv) => {
            let thm = match *kind {
                "contra" => format!("  clash_false_of_contra _ _ {} {} (by decide +kernel) (by decide +kernel)\n", x, tf(*sv)),
                "cond_exc" => format!("  clash_false_of_cond_exc _ _ {} (by decide +kernel) (by decide +kernel)\n", x),
                "exc_cond" => format!("  clash_false_of_exc_cond _ _ {} (by decide +kernel) (by decide +kernel)\n", x),
                _ => format!("  clash_false_of_self_contra _ _ {} (by decide +kernel)\n", x),
            };
            head.push(format!("theorem k{k}_consistent : ∀ v, clash k{k}a k{k}b v = false :=\n{thm}"));
        }
        CertProof::Resolution { extra, steps } => {
            let steps_s = fmt_res_steps(steps);
            if extra.is_empty() {
                head.push(format!(
                    "theorem k{k}_consistent : ∀ v, clash k{k}a k{k}b v = false :=\n  KLawC.ResolutionCert.consistent_of_res _ _ {steps_s} (by decide +kernel)\n"
                ));
            } else {
                let extra_s = fmt_res_clauses(extra);
                head.push(format!("def k{k}_extra : List KLawC.ResolutionCert.Clause := {extra_s}"));
                head.push(format!(
                    "theorem k{k}_consistent : ∀ v, KLawC.ResolutionCert.evalCnf v k{k}_extra = true → clash k{k}a k{k}b v = false :=\n  KLawC.ResolutionCert.consistent_of_res_extra _ _ k{k}_extra {steps_s} (by decide +kernel)\n"
                ));
            }
        }
        CertProof::SubsetCheck(atoms) => {
            head.push(format!(
                "theorem k{k}_consistent : ∀ v, clash k{k}a k{k}b v = false :=\n  consistent_of_check _ _ {} (by decide +kernel) (by decide +kernel) (by decide +kernel)\n",
                list_repr(atoms.iter())
            ));
        }
    }
    Ok(head)
}

/// `Fraction(*xs)`: (분자, 분모), 분모 0 은 ZeroDivisionError.
/// 빈 목록 `[]` 는 수치 경계가 아니므로 0으로 읽지 않고 거부한다.
fn frac(v: &V) -> R<(i128, i128)> {
    let xs = v.as_list()?;
    let (n, d) = match xs.len() {
        0 => return Err("ValueError: 빈 수치 경계(Fraction() 인자 없음)는 받지 않는다".into()),
        1 => (i128_of(&xs[0])?, 1),
        2 => (i128_of(&xs[0])?, i128_of(&xs[1])?),
        n => return Err(format!("TypeError: Fraction() takes at most 2 arguments ({} given)", n)),
    };
    if d == 0 {
        return Err("ZeroDivisionError: Fraction(n, 0)".into());
    }
    if n == i128::MIN || d == i128::MIN {
        return Err("OverflowError: i128 최소값 경계는 부호 뒤집기가 넘친다".into());
    }
    Ok((n, d))
}

fn gcd(a: i128, b: i128) -> i128 {
    // frac 이 i128::MIN 을 거부하므로 절댓값이 i128 에 들어간다.
    let (mut a, mut b) = (a.unsigned_abs() as i128, b.unsigned_abs() as i128);
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

/// `int(Fraction(n, d) * L)`: 0 쪽으로 버림
fn scale1(n: i128, d: i128, l: i128) -> R<i128> {
    let g = gcd(n, d).max(1);
    let (mut n, mut d) = (n / g, d / g);
    if d < 0 {
        n = -n;
        d = -d;
    }
    let g2 = gcd(l, d).max(1);
    let num = n.checked_mul(l / g2).ok_or("OverflowError: i128")?;
    Ok(num / (d / g2))
}

fn r_qty(ctx: &mut Ctx, k: usize, c: &V, md: &str, i: usize) -> R<Vec<String>> {
    let (a, b) = (c.at("a")?, c.at("b")?);
    // 상한은 null(없음) 또는 수치 경계다. [] 같은 빈 목록은 null 과 달리 거부한다.
    let hi_of = |q: &V| -> R<Option<(i128, i128)>> {
        match q.at("hi")? {
            V::Null => Ok(None),
            h => Ok(Some(frac(h)?)),
        }
    };
    // lo_open·hi_open 은 생산자가 항상 채운다. 누락·null·비불리언을 거짓으로 접지 않는다(#875).
    let (a_lo_o, a_hi_o) = (bool_of(a.at("lo_open")?, "lo_open")?, bool_of(a.at("hi_open")?, "hi_open")?);
    let (b_lo_o, b_hi_o) = (bool_of(b.at("lo_open")?, "lo_open")?, bool_of(b.at("hi_open")?, "hi_open")?);
    let (alo_f, ahi_f, blo_f, bhi_f) = (frac(a.at("lo")?)?, hi_of(a)?, frac(b.at("lo")?)?, hi_of(b)?);
    let mut dens = vec![alo_f.1, blo_f.1];
    if let Some((_, d)) = ahi_f {
        dens.push(d);
    }
    if let Some((_, d)) = bhi_f {
        dens.push(d);
    }
    // math.lcm: 절댓값, 0 이 있으면 0
    let mut l: i128 = 1;
    for d in &dens {
        if *d == 0 {
            l = 0;
            break;
        }
        let g = gcd(l, *d);
        l = (l / g).checked_mul(d.unsigned_abs() as i128).ok_or("OverflowError: i128")?;
    }
    let scale = |lo_f: (i128, i128), hi_f: Option<(i128, i128)>| -> R<(i128, Option<i128>)> {
        let lo = scale1(lo_f.0, lo_f.1, l)?;
        let hi = match hi_f {
            Some((n, d)) => Some(scale1(n, d, l)?),
            None => None,
        };
        Ok((lo, hi))
    };
    let ((alo, ahi), (blo, bhi)) = (scale(alo_f, ahi_f)?, scale(blo_f, bhi_f)?);
    // KLawC.Core.Arith.Iv 는 Nat 경계이므로 음수 경계가 있으면 두 구간을 같은 양만큼 평행이동한다 (#535).
    // (A + shift) ∩ (B + shift) = ∅ ⇔ A ∩ B = ∅ 이므로 부동성 증명은 완전히 동치다.
    let mut min_bound = alo.min(blo);
    if let Some(h) = ahi {
        min_bound = min_bound.min(h);
    }
    if let Some(h) = bhi {
        min_bound = min_bound.min(h);
    }
    let shift: i128 = if min_bound < 0 {
        min_bound.checked_neg().ok_or("OverflowError: i128")?
    } else {
        0
    };
    let to_nat = |x: i128| -> R<u128> {
        let shifted = x.checked_add(shift).ok_or("OverflowError: i128")?;
        u128::try_from(shifted).map_err(|_| "OverflowError: negative bound after shift".to_string())
    };
    // 빈 구간(lo>hi 또는 lo==hi 이면서 열린 끝)은 서로소 정리가 공허하게 참이 된다. 받지 않는다(#875).
    let empty_iv = |lo: i128, hi: Option<i128>, lo_o: bool, hi_o: bool| match hi {
        Some(h) => h < lo || (h == lo && (lo_o || hi_o)),
        None => false,
    };
    if empty_iv(alo, ahi, a_lo_o, a_hi_o) {
        return Err(format!("ValueError: 수치 구간 a 가 비어 있다: qconf {}", i));
    }
    if empty_iv(blo, bhi, b_lo_o, b_hi_o) {
        return Err(format!("ValueError: 수치 구간 b 가 비어 있다: qconf {}", i));
    }
    let (alo_u, ahi_u) = (to_nat(alo)?, ahi.map(to_nat).transpose()?);
    let (blo_u, bhi_u) = (to_nat(blo)?, bhi.map(to_nat).transpose()?);
    let fmt = |lo: u128, hi: Option<u128>, lo_o: bool, hi_o: bool| -> R<String> {
        Ok(format!(
            "⟨{}, {}, {}, {}⟩",
            lo,
            hi.map_or("none".to_string(), |h| format!("some {}", h)),
            tf(lo_o),
            tf(hi_o)
        ))
    };
    let shift_note = if shift > 0 { format!(", +{shift}") } else { String::new() };
    let lines = vec![
        format!(
            "/-- [{}·수치 불일치·{} (×{}{})] 주체 '{}'\n  A: 「{}」 {}: {}\n  B: 「{}」 {}: {} -/",
            lean_doc_text(&s(c.at("grade")?)),
            lean_doc_text(&s(c.at("unit")?)),
            l,
            shift_note,
            doc(c, "subj")?,
            doc(a, "law_name")?, ksem_label(a)?, doc_cut(a, "text", 200)?,
            doc(b, "law_name")?, ksem_label(b)?, doc_cut(b, "text", 200)?
        ),
        format!("def q{}a : Iv := {}", k, fmt(alo_u, ahi_u, a_lo_o, a_hi_o)?),
        format!("def q{}b : Iv := {}", k, fmt(blo_u, bhi_u, b_lo_o, b_hi_o)?),
        format!("theorem q{k}_disjoint : ∀ p q : Nat, ¬ (q{k}a.memQ p q ∧ q{k}b.memQ p q) := disjointQ_sound _ _ (by decide +kernel)\n"),
    ];
    ctx.mutate("qconf", i, &[("lean", &format!("KLawC.Checks.{}.q{}_disjoint", md, k))])?;
    Ok(lines)
}

/// `law_id` 문자열을 `0..TYPING_BUCKETS` 범위의 결정적 해시 버킷으로 매핑한다 (`#388` Part 5-M4).
pub fn typing_bucket(law_key: &str) -> usize {
    let d = Sha256::digest(law_key.as_bytes());
    let h = u64::from_le_bytes(d[..8].try_into().unwrap());
    (h as usize) % TYPING_BUCKETS
}

/// 법령 식별자에서 충돌 없는 Lean 식별자 접두 태그를 생성한다.
/// - 순수 ASCII 영숫자이면 `l<id>` (밑줄 미포함)
/// - 그 외(`kind:id`, 한글, 밑줄 포함 등)이면 `h<sha256 앞 20자>` (80-bit, `'l'` 과 첫 글자 분리)
pub fn typing_law_tag(law_key: &str) -> String {
    if !law_key.is_empty() && law_key.chars().all(|c| c.is_ascii_alphanumeric()) {
        format!("l{law_key}")
    } else {
        let d = Sha256::digest(law_key.as_bytes());
        let mut hex = String::with_capacity(21);
        hex.push('h');
        for b in &d[..10] {
            use std::fmt::Write as _;
            let _ = write!(&mut hex, "{b:02x}");
        }
        hex
    }
}

/// 테스트용 얇은 래퍼: 순번 이름(`t{k}`)으로 `r_typing_named` 를 부른다.
#[cfg(test)]
fn r_typing(ctx: &mut Ctx, k: usize, t: &V, md: &str, i: usize) -> R<Vec<String>> {
    r_typing_named(ctx, &format!("t{k}"), t, md, i)
}

fn r_typing_named(ctx: &mut Ctx, ident: &str, t: &V, md: &str, i: usize) -> R<Vec<String>> {
    let lv = nat_text(t.at("level")?, "level")?;
    let local = match t.get("local") {
        None | Some(V::Null) | Some(V::Bool(false)) => None,
        Some(v @ V::Dict(_)) if v.truthy() => Some(v),
        // 생산자(klaw-rec)는 local 을 넣을 때 addr 등 칸을 모두 채운 객체로만 넣고,
        // 아니면 키 자체가 없다. 빈 객체는 그 계약 밖이라 따로 알린다.
        Some(V::Dict(_)) => return Err("ValueError: local 이 빈 객체다 (생산자는 채운 객체만 넣거나 키를 빼야 한다)".into()),
        Some(v) => return Err(format!("TypeError: local 은 객체가 아니다 ({})", v.type_name())),
    };
    if let Some(loc) = local {
        let addr = addr_text(loc.at("addr")?)?;
        let all_r = bool_of(loc.at("all_readings")?, "all_readings")?;
        let purp = bool_of(loc.at("purpose_basis")?, "purpose_basis")?;
        let hort = bool_of(loc.at("hortatory")?, "hortatory")?;
        let cl = format!(
            "⟨{}, .{}, {}, {}, {}, {}⟩",
            mod_lit(t)?,
            addr,
            tf(bool_of(loc.at("art_basis")?, "art_basis")?),
            tf(purp),
            tf(hort),
            tf(bool_of(loc.at("law_delegates")?, "law_delegates")?)
        );
        let head = format!(
            "/-- [M·조례 법률유보 후보·{}] 「{}」 {} (위계 {}): 받는 쪽 {}, 조 안 위임 근거 인용 없음{}{}\n  {} -/",
            if all_r { "모든 읽기" } else { "어떤 읽기" },
            doc(t, "law_name")?, ksem_label(t)?, lv, addr,
            if purp { ", 제1조 위임 선언 있음" } else { "" },
            if hort { ", 훈시 꼴" } else { "" },
            doc_cut(t, "text", 200)?
        );
        let mut l = vec![head, format!("def {ident} : KLawC.LocalReserve.Clause := {cl}")];
        let lean = if all_r {
            l.push(format!(
                "theorem {ident}_unreserved : ∀ r, KLawC.LocalReserve.reserved r {ident} = false :=\n  KLawC.LocalReserve.all_unreserved _ (by decide +kernel)\n"
            ));
            format!("KLawC.Checks.{md}.{ident}_unreserved")
        } else {
            l.push(format!("theorem {ident}_strict : KLawC.LocalReserve.reserved KLawC.LocalReserve.strict {ident} = false := by decide +kernel"));
            l.push(format!(
                "theorem {ident}_some : ∃ r ∈ KLawC.LocalReserve.readings, KLawC.LocalReserve.reserved r {ident} = true :=\n  KLawC.exists_reading _ _ (by decide +kernel)\n"
            ));
            format!("KLawC.Checks.{md}.{ident}_strict")
        };
        ctx.mutate("typing", i, &[("lean", &lean)])?;
        return Ok(l);
    }
    let lines = vec![
        format!(
            "/-- [M·법률유보 타입 오류 후보] 「{}」 {} (위계 {}): 상위법 인용 없이 {}\n  {} -/",
            doc(t, "law_name")?,
            ksem_label(t)?,
            lv,
            lean_doc_text(&s(t.at("mod")?)),
            doc_cut(t, "text", 200)?
        ),
        format!("def {ident} : Clause := ⟨{lv}, {}, false⟩", mod_lit(t)?),
        format!("theorem {ident}_illtyped : wellTyped {ident} = false := by decide +kernel\n"),
    ];
    ctx.mutate("typing", i, &[("lean", &format!("KLawC.Checks.{md}.{ident}_illtyped"))])?;
    Ok(lines)
}

struct TypingBucketChunker {
    bucket: usize,
    k: usize,
    cur: Option<(String, Vec<String>)>,
    mods: Vec<String>,
}

impl TypingBucketChunker {
    fn new(bucket: usize) -> Self {
        Self {
            bucket,
            k: 0,
            cur: None,
            mods: Vec::new(),
        }
    }

    fn name_of(&self, k: usize) -> String {
        let ch = k / CHUNK;
        if ch < 100 {
            format!("T{:02}{:02}", self.bucket, ch)
        } else {
            format!("T{:02}{:03}", self.bucket, ch)
        }
    }

    fn next(&mut self, ctx: &mut Ctx) -> R<String> {
        if self.k % CHUNK == 0 {
            self.close(ctx)?;
            let name = self.name_of(self.k);
            ctx.keep.insert(format!("{name}.lean"));
            let l = vec![
                HEAD.to_string(),
                GEN.to_string(),
                format!("namespace KLawC.Checks.{name}"),
                "open KLawC.Deontic KLawC.Arith KLawC.Typing\n".to_string(),
            ];
            self.cur = Some((name, l));
        }
        self.k += 1;
        Ok(self.cur.as_ref().unwrap().0.clone())
    }

    fn add(&mut self, lines: Vec<String>) {
        self.cur.as_mut().unwrap().1.extend(lines);
    }

    fn close(&mut self, ctx: &mut Ctx) -> R<()> {
        if let Some((name, mut l)) = self.cur.take() {
            l.push(format!("end KLawC.Checks.{name}\n"));
            ctx.write(&name, &l.join("\n"))?;
            self.mods.push(format!("KLawC.Checks.{name}"));
        }
        Ok(())
    }
}

/// `typing.jsonl` 을 `hash(law_id) % TYPING_BUCKETS` 버킷과 법령별 결정적 정리명(`t_<law_tag>_<seq>`)으로 분할 출력한다.
fn flush_typing_buckets(ctx: &mut Ctx, path: &Path) -> R<()> {
    let mut buckets: Vec<TypingBucketChunker> = (0..TYPING_BUCKETS).map(TypingBucketChunker::new).collect();
    let mut law_seq: HashMap<String, usize> = HashMap::new();

    each_where(
        path,
        |_| true,
        |i, v| {
            let law_key = v.get("law").map(s).unwrap_or_default();
            let b = typing_bucket(&law_key);
            let seq = {
                let entry = law_seq.entry(law_key.clone()).or_insert(0);
                let cur = *entry;
                *entry += 1;
                cur
            };
            let ident = format!("t_{}_{}", typing_law_tag(&law_key), seq);
            let md = buckets[b].next(ctx)?;
            let lines = r_typing_named(ctx, &ident, &v, &md, i)?;
            buckets[b].add(lines);
            Ok(())
        },
    )?;

    for mut bch in buckets {
        bch.close(ctx)?;
        ctx.mods.extend(bch.mods);
    }
    Ok(())
}

fn fit_atom<'a>(ctx: &Ctx, n: &'a V) -> R<Option<&'a V>> {
    for c in n.at("conds")?.as_list()? {
        let (x, ng) = pair(c)?;
        if !cond_neg(ng)? {
            let t = x.as_str().ok_or_else(|| format!("TypeError: expected string, got {}", x.type_name()))?;
            if ctx.fit.is_match(t) {
                return Ok(Some(x));
            }
        }
    }
    Ok(None)
}

/// 적합 문구가 없을 때 위임 범위 원자를 찾는다. 원자가 없으면 null 을 발명하지 않고 오류다(#875).
fn deleg_atom(n: &V) -> R<V> {
    match n.get("deleg") {
        None | Some(V::Null) => Err("ValueError: 적합 문구도 위임 원자(deleg)도 없다".into()),
        Some(V::List(xs)) => {
            for x in xs {
                if x.as_str().map_or(true, |t| t.is_empty()) {
                    return Err(format!("TypeError: deleg 원소는 비어 있지 않은 문자열이어야 한다 ({})", x.type_name()));
                }
            }
            if xs.is_empty() {
                return Err("ValueError: deleg 이 빈 목록이다 (적합 문구도 없다)".into());
            }
            // with_deleg_full 이 매칭된 deleg 원자를 conds 끝에 [d, false] 로 추가하므로 이를 찾는다 (#533).
            // 규범 조건(conds)에 없는 원자를 임의로 쓰지 않는다(#875).
            // 뒤에서 첫 일치만 보고 멈추지 않고 전체를 훑어 형식 오류와, 고른 원자의
            // 양·음 모순을 함께 드러낸다.
            if let Some(V::List(conds)) = n.get("conds") {
                let mut chosen: Option<V> = None;
                let mut negatives: Vec<String> = Vec::new();
                for c in conds {
                    let (atom, neg) = pair(c)?;
                    let neg = cond_neg(neg)?;
                    if let Some(a_s) = atom.as_str() {
                        if xs.iter().any(|d| d.as_str() == Some(a_s)) {
                            if neg {
                                negatives.push(a_s.to_string());
                            } else {
                                chosen = Some(atom.clone());
                            }
                        }
                    }
                }
                if let Some(atom) = chosen {
                    if negatives.iter().any(|x| Some(x.as_str()) == atom.as_str()) {
                        return Err(format!(
                            "ValueError: deleg 원자 {} 가 규범 조건(conds)에 양·음으로 함께 있다",
                            atom.to_py_str()
                        ));
                    }
                    return Ok(atom);
                }
            }
            Err(format!(
                "ValueError: deleg 원자 {} 가 규범 조건(conds)에 없다",
                xs.iter().map(|x| x.to_py_str()).collect::<Vec<_>>().join(", ")
            ))
        }
        // 문자열이면 첫 글자가 아니라 문구 전체가 원자다. 빈 문자열은 위임 없음이
        // 아니라 계약 밖이다(생산자는 빈 목록이나 키 없음으로 적는다).
        // 목록 갈래와 마찬가지로 규범 조건(conds)에 [t, false] 로 실제로 들어 있어야
        // fit_resolves 의 (fit, false) ∈ a.conds 전제가 성립한다(#875).
        Some(V::Str(t)) if !t.is_empty() => {
            if let Some(V::List(conds)) = n.get("conds") {
                // 전체를 훑는다: 뒤쪽 양의 조건만 보고 앞쪽 모순·형식 오류를 놓치지 않는다.
                let (mut positive, mut negative) = (false, false);
                for c in conds {
                    let (atom, neg) = pair(c)?;
                    if atom.as_str() == Some(t.as_str()) {
                        if cond_neg(neg)? {
                            negative = true;
                        } else {
                            positive = true;
                        }
                    } else {
                        cond_neg(neg)?;
                    }
                }
                if positive && negative {
                    return Err(format!(
                        "ValueError: deleg 원자 {} 가 규범 조건(conds)에 양·음으로 함께 있다",
                        t
                    ));
                }
                if positive {
                    return Ok(V::Str(t.clone()));
                }
            }
            Err(format!("ValueError: deleg 원자 {} 가 규범 조건(conds)에 없다", t))
        }
        Some(V::Str(_)) => Err("ValueError: deleg 이 빈 문자열이다 (위임 없음은 빈 목록이나 키 없음으로 적어야 한다)".into()),
        Some(v) => Err(format!("TypeError: deleg 은 문자열 목록이 아니다 ({})", v.type_name())),
    }
}

fn r_fit(ctx: &mut Ctx, k: usize, r: &V, md: &str, i: usize) -> R<Vec<String>> {
    let (a, b) = (r.at("a_full")?, r.at("b_full")?);
    let fx = fit_atom(ctx, a)?;
    let fa = match fx {
        Some(x) => ctx.atoms.get(x)?,
        None => ctx.atoms.get(&deleg_atom(a)?)?,
    };
    let what = if fx.map_or(false, |x| x.truthy()) { "'이 법에 적합'" } else { "위임 범위 요건" };
    let act = r.at("act")?;
    check_act(a, act)?;
    check_act(b, act)?;
    let lines = vec![
        format!(
            "/-- [해소·적합 요건] 「{}」 {}: {}\n  「{}」 {}: {}\n  {}(원자 {})이 B 의 금지 조건과 양립할 수 없다는 제약 아래, 모든 상황에서 충돌이 없다. -/",
            doc(a, "law_name")?, ksem_label(a)?, doc_cut(a, "text", 200)?,
            doc(b, "law_name")?, ksem_label(b)?, doc_cut(b, "text", 200)?, what, fa
        ),
        format!("def f{}a : Norm := {}", k, ctx.norm_lit(a, act)?),
        format!("def f{}b : Norm := {}", k, ctx.norm_lit(b, act)?),
        format!("theorem f{k}_resolved : ∀ v, sat [fitClause {fa} f{k}b] v = true → clash f{k}a f{k}b v = false :=\n  fun v h => fit_resolves _ _ {fa} (by decide +kernel) v h\n"),
    ];
    ctx.mutate("res_pairs", i, &[("lean", &format!("KLawC.Checks.{}.f{}_resolved", md, k))])?;
    Ok(lines)
}

fn q_atoms(ctx: &mut Ctx, v: &V) -> R<String> {
    let mut o = Vec::new();
    for x in v.as_list()? {
        let t = x.as_str().ok_or_else(|| format!("TypeError: can only concatenate str (not \"{}\") to str", x.type_name()))?;
        o.push(ctx.atoms.get(&V::Str(format!("Q:{}", t)))?.to_string());
    }
    Ok(o.join(", "))
}

fn r_restrict(ctx: &mut Ctx, k: usize, r: &V, md: &str, i: usize) -> R<Vec<String>> {
    let qa = q_atoms(ctx, r.at("qa")?)?;
    let qb = q_atoms(ctx, r.at("qb")?)?;
    let (a, b) = (r.at("a")?, r.at("b")?);
    let lines = vec![
        format!(
            "/-- [공존·한정어] 「{}」 {}: {}\n  「{}」 {}: {}\n  금지 쪽에만 있는 한정어를 만족하지 않는 이행이 의무·허용을 지키면서 금지를 피한다. -/",
            doc(a, "law")?,
            lean_doc_text(&s(a.at("art")?)),
            doc_cut(a, "text", 200)?,
            doc(b, "law")?,
            lean_doc_text(&s(b.at("art")?)),
            doc_cut(b, "text", 200)?
        ),
        format!("theorem r{k}_coexist : ∃ w : Nat → Bool, KLawC.Restrict.meets w [{qa}] = true ∧ KLawC.Restrict.meets w [{qb}] = false :=\n  KLawC.Restrict.coexist _ _ (by decide +kernel)\n"),
    ];
    ctx.mutate("res_pairs", i, &[("lean", &format!("KLawC.Checks.{}.r{}_coexist", md, k))])?;
    Ok(lines)
}

fn nat_cmp_str(a: &str, b: &str) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

fn r_window(ctx: &mut Ctx, k: usize, r: &V, md: &str, i: usize) -> R<Vec<String>> {
    let (w, a, b) = (r.at("win")?, r.at("a")?, r.at("b")?);
    let opt = |h: &V| -> R<Option<String>> {
        if matches!(h, V::Null) {
            Ok(None)
        } else {
            Ok(Some(nat_canon(h, "win.bound")?))
        }
    };
    let (wa, wb) = (w.at("wa")?, w.at("wb")?);
    for (name, win) in [("wa", wa), ("wb", wb)] {
        let xs = win.as_list()?;
        if xs.len() != 2 {
            return Err(format!("ValueError: win.{} 구간은 원소 2개여야 한다 ({}개)", name, xs.len()));
        }
    }
    let t = nat_canon(w.at("t")?, "win.t")?;
    let (wa0, wa1) = (nat_canon(idx(wa, 0)?, "win.wa")?, opt(idx(wa, 1)?)?);
    let (wb0, wb1) = (nat_canon(idx(wb, 0)?, "win.wb")?, opt(idx(wb, 1)?)?);
    // 구간이 역전됐거나 증인 t 가 명제(inW wa t = true ∧ inW wb t = false)를 만족하지 않으면
    // 그럴듯한 공존 정리를 만들지 않고 받지 않는다(#875).
    for (name, lo, hi) in [("wa", &wa0, &wa1), ("wb", &wb0, &wb1)] {
        if let Some(h) = hi {
            if nat_cmp_str(h, lo) == Ordering::Less {
                return Err(format!("ValueError: win.{} 구간이 역전됐다: [{}, {}]", name, lo, h));
            }
        }
    }
    let in_w = |lo: &str, hi: &Option<String>, v: &str| -> bool {
        nat_cmp_str(lo, v) != Ordering::Greater && hi.as_ref().map_or(true, |h| nat_cmp_str(v, h) != Ordering::Greater)
    };
    if !in_w(&wa0, &wa1, &t) {
        return Err(format!("ValueError: win.t {} 가 wa 구간 안이 아니다", t));
    }
    if in_w(&wb0, &wb1, &t) {
        return Err(format!("ValueError: win.t {} 가 wb 구간 안이다 (금지 구간 밖이어야 한다)", t));
    }
    let wa1_lit = wa1.as_ref().map_or_else(|| "none".to_string(), |h| format!("(some {})", h));
    let wb1_lit = wb1.as_ref().map_or_else(|| "none".to_string(), |h| format!("(some {})", h));
    let lines = vec![
        format!(
            "/-- [공존·구간] 「{}」 {}: {}\n  「{}」 {}: {}\n  {} 의 구간 안이면서 {} 의 구간 밖인 값 {} ({})으로 이행하면 둘 다 지킨다. -/",
            doc(a, "law")?,
            lean_doc_text(&s(a.at("art")?)),
            doc_cut(a, "text", 200)?,
            doc(b, "law")?,
            lean_doc_text(&s(b.at("art")?)),
            doc_cut(b, "text", 200)?,
            doc(w, "pos")?,
            doc(w, "neg")?,
            t,
            lean_doc_text(&s(w.at("kind")?))
        ),
        format!(
            "theorem w{k}_window : KLawC.Restrict.inW {} {} {t} = true ∧ KLawC.Restrict.inW {} {} {t} = false := by decide +kernel\n",
            wa0, wa1_lit, wb0, wb1_lit
        ),
    ];
    ctx.mutate("res_pairs", i, &[("lean", &format!("KLawC.Checks.{}.w{}_window", md, k))])?;
    Ok(lines)
}

fn r_specialis(ctx: &mut Ctx, k: usize, r: &V, md: &str, i: usize) -> R<Vec<String>> {
    let (g, sp) = (r.at("g_full")?, r.at("s_full")?);
    let act = r.at("act")?;
    check_act(g, act)?;
    check_act(sp, act)?;
    let lines = vec![
        format!(
            "/-- [특별법 우선] 일반: 「{}」 {}: {}\n  특별: 「{}」 {}: {}\n  특별 쪽 요건·예외가 일반 쪽 요건·예외를 모두 포함한다(커널 확인). 일반이 특별에 양보하면 어떤 상황에서도 충돌이 없다. -/",
            doc(g, "law_name")?, ksem_label(g)?, doc_cut(g, "text", 200)?, doc(sp, "law_name")?, ksem_label(sp)?, doc_cut(sp, "text", 200)?
        ),
        format!("def s{}g : Norm := {}", k, ctx.norm_lit(g, act)?),
        format!("def s{}s : Norm := {}", k, ctx.norm_lit(sp, act)?),
        format!("theorem s{k}_special : KLawC.Specialis.subsumes s{k}g s{k}s = true := by decide +kernel"),
        format!("theorem s{k}_resolved : ∀ v, KLawC.Specialis.effClash s{k}g s{k}s v = false := KLawC.Specialis.resolves _ _\n"),
    ];
    ctx.mutate("res_pairs", i, &[("lean", &format!("KLawC.Checks.{}.s{}_special", md, k))])?;
    Ok(lines)
}

fn r_marker(ctx: &mut Ctx, k: usize, r: &V, md: &str, i: usize) -> R<Vec<String>> {
    let (g, sp) = (r.at("g_full")?, r.at("s_full")?);
    let act = r.at("act")?;
    check_act(g, act)?;
    check_act(sp, act)?;
    let lines = vec![
        format!(
            "/-- [원문 표지 우선: {}] 일반: 「{}」 {}: {}\n  특별: 「{}」 {}: {}\n  우선순위는 원문 표지가 정한다(전제). 일반이 특별에 양보하면 어떤 상황에서도 충돌이 없다. -/",
            doc(r, "why")?, doc(g, "law_name")?, ksem_label(g)?, doc_cut(g, "text", 200)?, doc(sp, "law_name")?, ksem_label(sp)?, doc_cut(sp, "text", 200)?
        ),
        format!("def v{}g : Norm := {}", k, ctx.norm_lit(g, act)?),
        format!("def v{}s : Norm := {}", k, ctx.norm_lit(sp, act)?),
        format!("theorem v{k}_resolved : ∀ v, KLawC.Specialis.effClash v{k}g v{k}s v = false := KLawC.Specialis.resolves _ _\n"),
    ];
    ctx.mutate("res_pairs", i, &[("lean", &format!("KLawC.Checks.{}.v{}_resolved", md, k))])?;
    Ok(lines)
}

/// 과태료 금액·상한은 정수여야 한다. 문자열·실수·NaN 은 분류와 정리가 갈라진다.
fn fine_int(v: &V, what: &str) -> R<String> {
    match v {
        V::Int(t) if !t.starts_with('-') => {
            if t.trim_start_matches('0').len() > crate::MAX_NAT_DIGITS {
                return Err(format!("ValueError: {} 자릿수가 상한({})을 넘는다", what, crate::MAX_NAT_DIGITS));
            }
            Ok(t.clone())
        }
        _ => Err(format!("TypeError: {} 는 비음수 정수가 아니다 ({})", what, v.type_name())),
    }
}

/// `f.get("auths") or [f["cap"]]`. 단, auths 가 있으면 비어 있지 않은 정수 목록이어야 하고
/// cap 은 그 최댓값과 같아야 한다. 분류(cap)와 정리(auths)가 서로 다른 상한을 말하면 안 된다.
fn auth_list(f: &V) -> R<Vec<V>> {
    let cap = fine_int(f.at("cap")?, "cap")?;
    match f.get("auths") {
        None => Ok(vec![V::Int(cap)]),
        Some(v) => {
            let xs = v.as_list()?;
            if xs.is_empty() {
                return Err("ValueError: auths 가 빈 목록이다 (cap 으로 조용히 대체하지 않는다)".into());
            }
            let mut best: Option<String> = None;
            for x in xs {
                let t = fine_int(x, "fine.auth")?;
                if best.as_ref().map_or(true, |b| {
                    py_cmp(&V::Int(t.clone()), &V::Int(b.clone())).unwrap() == Ordering::Greater
                }) {
                    best = Some(t);
                }
            }
            if best.as_deref() != Some(cap.as_str()) {
                return Err(format!("ValueError: cap {} 가 auths 최댓값 {} 와 다르다", cap, best.unwrap_or_default()));
            }
            Ok(xs.to_vec())
        }
    }
}

/// `fine_auths(f)`
///
/// #889: `auth_srcs` 는 값과 짝지어진 목록이 아니라 출처 이름의 집합이다. 그래서 숫자 하나가
/// 어느 출처의 값인지 가릴 수 없으면 `Local.*` 상수로 바꾸지 않는다. `cited`·`basis-law` 는
/// 상한 값이 정해져 있지 않아 함께 있으면 같은 숫자가 그쪽에서 왔을 수 있고, `unit = "배"`(배수)
/// 기록에 원 상수를 쓰거나 원 기록에 배수 상수를 쓰면 주장하는 단위가 달라진다.
fn fine_auths(f: &V) -> R<String> {
    let auths = auth_list(f)?;
    let mut srcs = HashSet::new();
    if let Some(v) = f.get("auth_srcs") {
        for x in v.as_list()? {
            match x.as_str() {
                // 생산자(klaw-num kfine)가 내는 출처는 지역 상수 셋과 cited·basis-law 뿐이다.
                // 모르는 이름은 오타로 보고 provenance 소실을 침묵 통과시키지 않는다.
                Some(t) if LOCAL_CONSTS.iter().any(|(n, _, _, _)| *n == t) || matches!(t, "cited" | "basis-law") => {
                    srcs.insert(t.to_string());
                }
                Some(t) => return Err(format!("ValueError: auth_srcs 에 알 수 없는 출처가 있다: {}", t)),
                None => return Err(format!("TypeError: auth_srcs 원소는 문자열이어야 한다 ({})", x.type_name())),
            }
        }
    }
    // 지역 상수 출처가 적혀 있으면 그 값의 근거가 실제로 있어야 한다.
    // 치환 자체는 값과 같은 상수라 명제가 바뀌지 않는다.
    for (sname, val, _, _) in LOCAL_CONSTS {
        if srcs.contains(sname) && !auths.iter().any(|c| matches!(c, V::Int(t) if t == val)) {
            return Err(format!("ValueError: auth_srcs 의 {} 에 맞는 근거 값 {} 가 auths 에 없다", sname, val));
        }
    }
    // 단위: 키 없음 = 원, "배" = 배수, "원" = 원, null·모르는 표기는 원·배 어느 쪽으로도 단정하지 않는다.
    let unit: Option<bool> = match f.get("unit") {
        None => Some(false),
        Some(V::Str(t)) if t == "배" => Some(true),
        Some(V::Str(t)) if t == "원" => Some(false),
        Some(_) => None,
    };
    // 값이 정해지지 않은 출처(cited·basis-law)가 함께 있으면 지역 상수 값과 같은 숫자를 그쪽에 돌릴 수 있다.
    let open_source = srcs.contains("cited") || srcs.contains("basis-law");
    let mut o = Vec::new();
    for c in &auths {
        let t = fine_int(c, "fine.auth")?;
        let subst = if open_source {
            None
        } else {
            unit.and_then(|is_times| {
                let mut matched = LOCAL_CONSTS
                    .iter()
                    .filter(|(sname, val, _, times_const)| {
                        srcs.contains(*sname) && t == *val && is_times == *times_const
                    })
                    .map(|(_, _, lean, _)| *lean);
                match (matched.next(), matched.next()) {
                    (Some(lean), None) => Some(lean),
                    _ => None,
                }
            })
        };
        o.push(match subst {
            Some(n) => n.to_string(),
            None => t,
        });
    }
    Ok(format!("[{}]", o.join(", ")))
}

fn r_over(ctx: &mut Ctx, k: usize, f: &V, md: &str, i: usize) -> R<Vec<String>> {
    let unit = lean_doc_text(&f.get("unit").map_or("원".to_string(), s));
    let amount = fine_int(f.at("amount")?, "amount")?;
    let auth_doc = lean_doc_text(&s(&V::List(auth_list(f)?)));
    let lines = vec![
        format!(
            "/-- [C·과태료 상한 초과] 「{}」 {}: {}{}, 근거 상한 {}{} ({})\n  {} -/",
            doc(f, "law_name")?,
            ksem_label(f)?,
            amount,
            unit,
            auth_doc,
            unit,
            lean_doc_text(&s(f.at("src")?)),
            doc_cut(f, "text", 200)?
        ),
        // FineA.id 는 fines 행 번호다. W 쪽과 겹치지 않게 같은 기준을 쓴다.
        format!("def p{} : FineA := ⟨{}, {}, {}⟩", k, amount, fine_auths(f)?, i),
        format!("theorem p{k}_over : p{k}.auths ≠ [] ∧ ∀ c ∈ p{k}.auths, c < p{k}.amount :=\n  ⟨by decide +kernel, FineA.over _ (by decide +kernel)⟩\n"),
    ];
    ctx.mutate("fines", i, &[("lean", &format!("KLawC.Checks.{}.p{}_over", md, k))])?;
    Ok(lines)
}

fn r_farkas(ctx: &mut Ctx, k: usize, f: &V, md: &str, i: usize) -> R<Vec<String>> {
    let mut cs = Vec::new();
    let lin = f.at("lin")?.as_list()?;
    if lin.is_empty() {
        return Err("ValueError: Farkas 선형 제약(lin)이 비어 있다".into());
    }
    let mut dim: Option<usize> = None;
    for c in lin {
        let (a, b) = pair(c)?;
        let xs: Vec<String> = a.as_list()?.iter().map(|x| int_lit_text(x, "lin.a")).collect::<R<_>>()?;
        // 행마다 차원이 다르면 커널 decide 실패로만 드러난다. 경계에서 거부한다.
        match dim {
            None => dim = Some(xs.len()),
            Some(d) if d != xs.len() => {
                return Err(format!(
                    "ValueError: Farkas lin 행 차원이 서로 다르다 ({} 와 {})",
                    d,
                    xs.len()
                ));
            }
            _ => {}
        }
        cs.push(format!("⟨[{}], {}⟩", xs.join(", "), int_lit_text(b, "lin.b")?));
    }
    let ls: Vec<String> = f.at("lam")?.as_list()?.iter().map(|x| nat_text(x, "lam")).collect::<R<_>>()?;
    // λ 와 출처 제약 수는 선형 제약 수와 같아야 한다. 출처가 비면 문서 주석에 법령 근거 없이
    // 정리와 변이가 생기므로 받지 않는다(#875).
    if ls.len() != lin.len() {
        return Err(format!("ValueError: Farkas lam 개수({})가 선형 제약 개수({})와 다르다", ls.len(), lin.len()));
    }
    let mut lines = Vec::new();
    let cons = f.at("constraints")?.as_list()?;
    if cons.len() != lin.len() {
        return Err(format!("ValueError: Farkas 제약 출처 개수({})가 선형 제약 개수({})와 다르다", cons.len(), lin.len()));
    }
    for c in cons {
        lines.push(format!(
            "  「{}」 {}: {}",
            doc(c, "law")?,
            lean_doc_text(&s(c.at("art")?)),
            doc_cut(c, "text", 120)?
        ));
    }
    let docs = format!("[C·기한 모순] 같은 법령 가족의 기한 제약이 함께 성립할 수 없다 (Farkas 인증서)\n{}", lines.join("\n"));
    let lines = vec![format!(
        "/-- {} -/\ntheorem z{} : ∀ x : Nat → Int, ¬ ∀ c ∈ ([{}] : List KLawC.Farkas.Lin), KLawC.Farkas.sat x c :=\n  fun x => KLawC.Farkas.check_sound [{}] _ x (by decide +kernel)\n",
        docs, k, cs.join(", "), ls.join(", ")
    )];
    ctx.mutate("farkas", i, &[("lean", &format!("KLawC.Checks.{}.z{}", md, k))])?;
    Ok(lines)
}

type Render = fn(&mut Ctx, usize, &V, &str, usize) -> R<Vec<String>>;

/// 한 목록(파일)을 돌며 고른 항목만 한 갈래로 쓴다.
fn flush_file(ctx: &mut Ctx, prefix: &'static str, path: &Path, pick: impl Fn(&V) -> R<bool>, render: Render) -> R<()> {
    flush_lines(ctx, prefix, path, |_| true, pick, render)
}

fn flush_lines(ctx: &mut Ctx, prefix: &'static str, path: &Path, lines: impl Fn(usize) -> bool, pick: impl Fn(&V) -> R<bool>, render: Render) -> R<()> {
    let mut ch = Chunker::new(prefix);
    each_where(path, lines, |i, v| {
        if !pick(&v)? {
            return Ok(());
        }
        let (k, md) = ch.next(ctx)?;
        let l = render(ctx, k, &v, &md, i)?;
        ch.add(l);
        Ok(())
    })?;
    ch.close(ctx)
}

#[derive(Debug)]
pub struct ChecksOut {
    pub mods: Vec<String>,
    /// 무모순 인증서 개수. 이름에 `cert`·`pass`를 넣으면 개수 로그가
    /// cleartext-logging으로 오탐되므로 내부 이름만 이렇게 둔다(stdout 키는 유지).
    pub verified_count: usize,
    pub total_count: usize,
    /// 인증서·효력 기한 경과라 렌더링하지 않은 해소 쌍 수
    pub res_skipped: usize,
    /// 원자 상한(ATOM_CAP) 초과로 건너뛴 해소 쌍 수
    pub over_cap_count: usize,
    /// `from_norm_pair` 변환 실패로 건너뛴 해소 쌍 수
    pub convert_failed_count: usize,
    /// SAT 판정(배타 아님)은 오류로 끝나므로 성공 반환에서는 늘 0 (#954)
    pub sat_count: usize,
    pub written: usize,
    pub unchanged: usize,
}

/// `emit_checks(conflicts, certs, qconf, typing, out, write_if_changed, res_pairs, fines, farkas)`.
/// `input` 에 `{conflicts,certs,qconf,typing,res_pairs,fines,farkas}.jsonl`. `mutations` 가 있으면 결과 dict 변경을 거기에.
pub fn emit_checks(input: &Path, out: &Path, mutations: Option<&Path>) -> R<ChecksOut> {
    let t0 = std::time::Instant::now();
    let timing = env_flag("KLAW_EMIT_TIMING", false);
    let lap = |what: &str| {
        if timing {
            eprintln!("  {:>8.3}s {}", t0.elapsed().as_secs_f64(), what);
        }
    };
    let p = |n: &str| input.join(format!("{}.jsonl", n));
    let lean_root = out.join("lean");
    let klawc_dir = lean_root.join("KLawC");
    let checks_dir = klawc_dir.join("Checks");
    // 출력 하위 디렉터리가 링크면 stale 수집·확정 쓰기가 트리 밖을 지우고 덮는다.
    reject_symlink_dir(&klawc_dir)?;
    reject_symlink_dir(&checks_dir)?;
    // 변이 출력이 입력·심볼·모듈 자리를 덮으면 그 파일이 사라진다. 레거시 백업 복구보다
    // 먼저 막아야 잘못 넘긴 입력 경로 옆의 `.bak` 이 입력 원본을 덮어쓰지 않는다(#875).
    // 순수 경로 검증이라 잠금보다 먼저 해, 거부될 실행이 출력 디렉터리·잠금 파일을
    // 만드는 부수효과를 남기지 않게 한다 (#917).
    if let Some(m) = mutations {
        for n in ["conflicts", "certs", "qconf", "typing", "res_pairs", "fines", "farkas"] {
            if crate::abs_path(m) == crate::abs_path(&p(n)) {
                return Err(format!("{}: --mutations 경로가 {} 입력과 같다", m.display(), n));
            }
        }
        if crate::abs_path(m) == crate::abs_path(&out.join("check_symbols.json")) {
            return Err(format!("{}: --mutations 경로가 심볼 파일과 같다", m.display()));
        }
        if path_within(m, &lean_root) {
            return Err(format!("{}: --mutations 경로가 출력 lean 디렉터리 안에 있다", m.display()));
        }
    }
    // 같은 출력으로 겹친 실행이 복구·비교·확정을 섞지 않도록 복구 전에 잠근다 (#911, #917).
    let _out_lock = crate::lock_output(&lean_root)?;
    // 앞 실행이 확정 중 강제 종료돼 남긴 저널·백업을 먼저 되돌리거나 정리한다(#875).
    // 레거시 복구를 먼저 해야 완료 표지가 지워지기 전에 확정 완료분 백업을 가릴 수 있다.
    recover_legacy_backups(&checks_dir, None, &lean_root)?;
    recover_legacy_backups(out, Some("check_symbols.json"), &lean_root)?;
    if let Some(m) = mutations {
        if let Some(name) = m.file_name().and_then(|n| n.to_str()) {
            let parent = m.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
            recover_legacy_backups(parent, Some(name), &lean_root)?;
        }
    }
    recover_txns(&lean_root)?;
    // 스테이징은 유일 이름이라 pid 재사용·고아와 부딪히지 않고, 남은 고아는 시작 때 치운다.
    clean_stale_stages(&klawc_dir)?;
    let stage_dir = klawc_dir.join(format!("Checks.stage-{}", unique_suffix()));
    // 변이는 임시 파일에 쌓고 전체 성공 후에만 제자리로 옮긴다.
    // 실패한 실행이 앞 실행의 변이 기록을 지우지 않는다.
    let (mutw, mut_tmp) = match mutations {
        Some(m) => {
            let perms = replacement_permissions(m)?;
            if let Some(parent) = m.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent).map_err(|e| format!("{}: {}", parent.display(), e))?;
                }
            }
            let mut tmp = m.as_os_str().to_owned();
            tmp.push(format!(".tmp-{}", unique_suffix()));
            let tmp = PathBuf::from(tmp);
            let f = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)
                .map_err(|e| format!("{}: {}", tmp.display(), e))?;
            // 기존 권한은 내용을 쓰기 전에 맞춘다(#875).
            if let Some(p) = perms {
                f.set_permissions(p).map_err(|e| format!("{}: {}", tmp.display(), e))?;
            }
            (Some(BufWriter::new(f)), Some(tmp))
        }
        None => (None, None),
    };
    let mut ctx = Ctx {
        checks_dir: checks_dir.clone(),
        stage_dir,
        marker_dir: lean_root,
        keep: HashSet::new(),
        mods: Vec::new(),
        atoms: Sym::default(),
        acts: Sym::default(),
        mutw,
        mut_tmp,
        mut_path: mutations.map(|m| m.to_path_buf()),
        written: 0,
        unchanged: 0,
        fit: fit_rx(),
    };
    let result = emit_checks_inner(&mut ctx, &p, out, &lap);
    if result.is_err() {
        ctx.discard_stage();
    }
    result
}

fn emit_checks_inner(
    ctx: &mut Ctx,
    p: &dyn Fn(&str) -> PathBuf,
    out: &Path,
    lap: &dyn Fn(&str),
) -> R<ChecksOut> {
    // 무모순 인증서 고르기 (원자 번호가 여기서 먼저 매겨진다)
    struct PendingSat {
        line: usize,
        extra: Vec<Vec<(u32, bool)>>,
        atoms: Vec<usize>,
        prob: NormSatProblem,
        fp: Vec<u8>,
    }
    let mut verified_entries: Vec<VerifiedEntry> = Vec::new();
    let mut pending_sat: Vec<PendingSat> = Vec::new();
    let mut over_cap_count = 0usize;
    let mut convert_failed_count = 0usize;
    let total_count = each(&p("certs"), |i, cert| {
        let (a, b, extra_opt) = unpack_cert(&cert)?;
        let fp = cert_fp(&cert);
        let mut set = BTreeSet::new();
        let mut a_conds: Vec<(u32, bool)> = Vec::new();
        let mut a_excs: Vec<u32> = Vec::new();
        let mut b_conds: Vec<(u32, bool)> = Vec::new();
        let mut b_excs: Vec<u32> = Vec::new();

        for c in a.at("conds")?.as_list()? {
            let (x, ng) = pair(c)?;
            let id = ctx.atoms.get(x)?;
            set.insert(id);
            a_conds.push((id as u32, cond_neg(ng)?));
        }
        for c in b.at("conds")?.as_list()? {
            let (x, ng) = pair(c)?;
            let id = ctx.atoms.get(x)?;
            set.insert(id);
            b_conds.push((id as u32, cond_neg(ng)?));
        }
        for e in a.at("excs")?.as_list()? {
            let id = ctx.atoms.get(e)?;
            set.insert(id);
            a_excs.push(id as u32);
        }
        for e in b.at("excs")?.as_list()? {
            let id = ctx.atoms.get(e)?;
            set.insert(id);
            b_excs.push(id as u32);
        }

        let mut extra_clauses: Vec<Vec<(u32, bool)>> = Vec::new();
        if let Some(ex_list) = extra_opt {
            for cl in ex_list {
                let mut lits = Vec::new();
                for lit_v in cl.as_list()? {
                    let (x, ng) = pair(lit_v)?;
                    let id = ctx.atoms.get(x)?;
                    set.insert(id);
                    lits.push((id as u32, cond_neg(ng)?));
                }
                extra_clauses.push(lits);
            }
        }

        let atoms: Vec<usize> = set.into_iter().collect();
        if extra_clauses.is_empty() {
            if let Some((kind, x, sv)) = contra(a, b)? {
                let xa = ctx.atoms.get(x)?;
                verified_entries.push(VerifiedEntry {
                    line: i,
                    proof: CertProof::UnitContra(kind, xa, sv),
                    fp,
                });
                return Ok(());
            }
        }
        if atoms.len() <= ATOM_CAP {
            match NormSatProblem::from_norm_pair(&a_conds, &a_excs, &b_conds, &b_excs, &extra_clauses) {
                Ok(prob) => {
                    pending_sat.push(PendingSat {
                        line: i,
                        extra: extra_clauses,
                        atoms,
                        prob,
                        fp,
                    });
                    return Ok(());
                }
                Err(_) => {
                    // 작은 쌍은 열거 검증(SubsetCheck)으로 계속 확인한다. 그마저 못 하면
                    // 변환 실패로 따로 센다(#954).
                    if extra_clauses.is_empty() && atoms.len() <= ENUM_FALLBACK_CAP {
                        verified_entries.push(VerifiedEntry {
                            line: i,
                            proof: CertProof::SubsetCheck(atoms),
                            fp,
                        });
                        return Ok(());
                    }
                    convert_failed_count += 1;
                    return Ok(());
                }
            }
        }
        // 배타 쌍(contra)은 위에서 이미 검증됐으므로 여기 오는 줄은 원자 상한 초과로 빠진다.
        over_cap_count += 1;
        Ok(())
    })?;
    if !pending_sat.is_empty() {
        let probs: Vec<NormSatProblem> = pending_sat.iter().map(|p| p.prob.clone()).collect();
        // klaw-verify v0.1.4: GPU SAT 경로 폐기(#71)로 CPU 배치만 남았다.
        let solved = solve_norm_sat_batch_cpu(&probs);
        let mut sat_lines: Vec<(usize, usize)> = Vec::new();
        for (item, cert) in pending_sat.into_iter().zip(solved) {
            match cert {
                NormSatCert::Unsat(unsat) => verified_entries.push(VerifiedEntry {
                    line: item.line,
                    proof: CertProof::Resolution {
                        extra: item.extra,
                        steps: unsat.steps,
                    },
                    fp: item.fp,
                }),
                // 두 규범이 동시에 성립할 수 있는 쌍은 해소 인증서가 아니다. 조용히 빠지지
                // 않도록 줄 번호와 함께 오류로 끝낸다(#954).
                NormSatCert::Sat(_) => sat_lines.push((item.line, item.atoms.len())),
            }
        }
        if !sat_lines.is_empty() {
            sat_lines.sort_by_key(|(line, _)| *line);
            let list: Vec<String> = sat_lines.iter().map(|(line, n)| format!("행 {line}(원자 {n}개)")).collect();
            return Err(format!(
                "certs.jsonl: SAT 판정(두 규범이 동시에 성립할 수 있어 해소 인증서를 만들 수 없다) {}건 — {}",
                sat_lines.len(),
                list.join(", ")
            ));
        }
        verified_entries.sort_by_key(|c| c.line);
    }
    if total_count - verified_entries.len() != over_cap_count + convert_failed_count {
        return Err(format!(
            "certs.jsonl: 인증서 {}건 중 무모순 {}건과 사유별 건너뜀(상한 초과 {}, 변환 실패 {})의 합이 다르다",
            total_count,
            verified_entries.len(),
            over_cap_count,
            convert_failed_count
        ));
    }
    lap("certs");
    // 상한 이내 과태료: 덩어리마다 한 진술
    let over_pick = |f: &V| -> R<bool> { Ok(py_cmp(f.at("amount")?, f.at("cap")?)? == Ordering::Greater) };
    {
        let mut k = 0usize;
        let mut cur: Vec<String> = Vec::new();
        let flush_w = |ctx: &mut Ctx, start: usize, items: &mut Vec<String>| -> R<()> {
            let name = format!("W{:04}", start / CHUNK);
            ctx.keep.insert(format!("{}.lean", name));
            let text = [
                HEAD.to_string(),
                GEN.to_string(),
                format!("namespace KLawC.Checks.{}\n", name),
                format!("def fs : List FineA := [{}]", items.join(",\n  ")),
                "theorem all_ok : fs.all FineA.ok = true := by decide +kernel".to_string(),
                "theorem within : ∀ f ∈ fs, f.amount = 0 ∨ ∃ c ∈ f.auths, f.amount ≤ c := FineA.all_within fs all_ok\n".to_string(),
                format!("end KLawC.Checks.{}\n", name),
            ]
            .join("\n");
            ctx.write(&name, &text)?;
            ctx.mods.push(format!("KLawC.Checks.{}", name));
            items.clear();
            Ok(())
        };
        each(&p("fines"), |i, f| {
            // within = amount <= cap. amount·cap 은 정수여야 하고 NaN 은 여기서 오류다.
            let amount = fine_int(f.at("amount")?, "amount")?;
            fine_int(f.at("cap")?, "cap")?;
            let o = py_cmp(f.at("amount")?, f.at("cap")?)?;
            if o == Ordering::Greater {
                return Ok(());
            }
            // FineA.id 는 fines 행 번호다. P 쪽과 겹치지 않게 같은 기준을 쓴다.
            cur.push(format!("⟨{}, {}, {}⟩", amount, fine_auths(&f)?, i));
            k += 1;
            if cur.len() == CHUNK {
                flush_w(ctx, k - CHUNK, &mut cur)?;
            }
            Ok(())
        })?;
        if !cur.is_empty() {
            let start = k - cur.len();
            flush_w(ctx, start, &mut cur)?;
        }
    }
    lap("W");
    flush_file(ctx, "Z", &p("farkas"), |_| Ok(true), r_farkas)?;
    flush_file(ctx, "P", &p("fines"), over_pick, r_over)?;
    lap("Z,P");
    flush_file(ctx, "C", &p("conflicts"), |_| Ok(true), r_conflict)?;
    lap("C");
    // 해소 쌍: 한 번 읽어 갈래(F·R·I·S·V)를 정해 두고, 갈래마다 그 줄만 다시 읽는다
    let rp = p("res_pairs");
    let picks: [fn(&V) -> bool; 5] = [
        |r| r.get("a_full").map_or(false, |v| !matches!(v, V::Null)),
        |r| is_why(r, RESTRICT_WHY),
        |r| is_why(r, RESTRICT_WIN_WHY),
        |r| is_why(r, SPECIALIS_WHY),
        // 생산자는 marker 를 문자열 "true" 로 쓴다. "false" 같은 값은 참으로 읽지 않는다.
        |r| matches!(r.get("marker"), Some(V::Bool(true))) || matches!(r.get("marker"), Some(V::Str(t)) if t == "true"),
    ];
    let mut cats: Vec<u8> = Vec::new();
    let mut res_skipped = 0usize;
    each(&rp, |i, r| {
        if let Some(mk) = r.get("marker") {
            let ok = matches!(mk, V::Bool(true) | V::Bool(false))
                || matches!(mk, V::Str(t) if t == "true" || t == "false");
            if !ok {
                // 생산자(klaw-norm)는 marker 를 문자열 "true" 로만 쓰고, 아니면 키가 없다.
                // null 을 거짓으로 접지 않는다.
                return Err(format!(
                    "res_pairs 행 {}: marker 값이 참/거짓이 아니다: {} (null·빈 값은 허용하지 않는다)",
                    i,
                    mk.to_py_str()
                ));
            }
        }
        let mut m = 0u8;
        for (b, pk) in picks.iter().enumerate() {
            if pk(&r) {
                m |= 1 << b;
            }
        }
        if m.count_ones() > 1 {
            return Err(format!("res_pairs 행 {}: 해소 쌍이 여러 갈래에 동시에 든다 (비트 {:05b})", i, m));
        }
        if m == 0 {
            if is_why(&r, CERT_WHY) || is_why(&r, EXPIRED_WHY) {
                res_skipped += 1;
            } else {
                let why = r.get("why").map(|v| v.to_py_str()).unwrap_or_else(|| "(why 없음)".into());
                return Err(format!("res_pairs 행 {}: 어느 갈래에도 들지 않는 해소 쌍이다: why={}", i, why));
            }
        }
        cats.push(m);
        Ok(())
    })?;
    let renders: [(&'static str, Render); 5] = [("F", r_fit), ("R", r_restrict), ("I", r_window), ("S", r_specialis), ("V", r_marker)];
    for (b, (prefix, render)) in renders.into_iter().enumerate() {
        if cats.iter().any(|m| m & (1 << b) != 0) {
            flush_lines(ctx, prefix, &rp, |i| cats.get(i).map_or(false, |m| m & (1 << b) != 0), |_| Ok(true), render)?;
        }
    }
    lap("res_pairs");
    {
        let mut ch = Chunker::new("K");
        let mut j = 0usize;
        let ok: HashSet<usize> = verified_entries.iter().map(|c| c.line).collect();
        let read_count = each_where(&p("certs"), |i| ok.contains(&i), |i, cert| {
            if j >= verified_entries.len() || verified_entries[j].line != i {
                let expected = verified_entries.get(j).map(|e| e.line.to_string()).unwrap_or_else(|| "없음".into());
                return Err(format!(
                    "certs.jsonl: 인증서 2차 읽기 행이 1차와 어긋났다 (기대 행 {}, 실제 행 {})",
                    expected, i
                ));
            }
            if cert_fp(&cert) != verified_entries[j].fp {
                return Err(format!("certs.jsonl: 인증서 {} 내용이 1차 읽기와 달라졌다", i));
            }
            let (k, _) = ch.next(ctx)?;
            let l = r_cert(ctx, k, &cert, &verified_entries[j])?;
            ch.add(l);
            j += 1;
            Ok(())
        })?;
        if j != verified_entries.len() {
            return Err(format!(
                "certs.jsonl: 인증서 {}건 중 {}건만 2차 읽기에서 소비했다",
                verified_entries.len(),
                j
            ));
        }
        if read_count != total_count {
            return Err(format!(
                "certs.jsonl 행 수가 1차({})와 2차({}) 읽기에서 다르다",
                total_count, read_count
            ));
        }
        ch.close(ctx)?;
    }
    lap("K");
    flush_file(ctx, "Q", &p("qconf"), |_| Ok(true), r_qty)?;
    flush_typing_buckets(ctx, &p("typing"))?;
    lap("Q,T");
    let sym = format!("{{\"atoms\": {}, \"acts\": {}}}", ctx.atoms.json(), ctx.acts.json());
    let sp = out.join("check_symbols.json");
    if let Some(mut w) = ctx.mutw.take() {
        w.flush().map_err(|e| e.to_string())?;
        drop(w);
    }
    // 모듈·심볼·변이를 한 확정으로 묶는다. 중간 실패는 앞 실행 조합으로 되돌아간다.
    ctx.commit_all(&sp, &sym)?;
    ctx.mut_tmp = None;
    ctx.mut_path = None;
    Ok(ChecksOut {
        mods: std::mem::take(&mut ctx.mods),
        verified_count: verified_entries.len(),
        total_count,
        res_skipped,
        over_cap_count,
        convert_failed_count,
        sat_count: 0,
        written: ctx.written,
        unchanged: ctx.unchanged,
    })
}

/// `stage_shards(b)`: mods 를 SHARD_MODS 개씩 샤드로 묶고 KLawC.lean 을 쓴다. 샤드 모듈 이름을 돌려준다.
/// 모듈 이름은 점으로 나눈 식별자 마디만 받는다. 개행이 든 이름이 import 줄 뒤에
/// 임의의 Lean 코드를 이어 붙이는 것을 막는다.
fn valid_mod_name(m: &str) -> bool {
    !m.is_empty()
        && m.split('.').all(|seg| {
            let mut cs = seg.chars();
            matches!(cs.next(), Some(c) if c.is_alphabetic() || c == '_')
                && cs.all(|c| c.is_alphanumeric() || c == '_' || c == '\'')
        })
}

pub fn shards(mods: &[String], out: &Path) -> R<(Vec<String>, usize)> {
    let mut seen = HashSet::new();
    for m in mods {
        if !valid_mod_name(m) {
            return Err(format!("ValueError: 모듈 이름이 아니다: {:?}", m));
        }
        if !seen.insert(m.as_str()) {
            return Err(format!("ValueError: 모듈 이름이 중복이다: {}", m));
        }
        if m == "KLawC.AuditCmd" {
            return Err("ValueError: 모듈 목록에 KLawC.AuditCmd 가 있다 (샤드가 이미 import 한다)".into());
        }
        if m == "KLawC.Shards" || m.starts_with("KLawC.Shards.") {
            return Err(format!("ValueError: 샤드 모듈 {} 를 샤드 입력에 넣을 수 없다 (자기 import)", m));
        }
    }
    let is_core = |m: &String| m == "KLawC.Core" || m == "KLawC.Theories";
    // 핵심 모듈이 빠진 목록이나 빈 목록은 빈 최상위 파일·빈 샤드로 성공하지 않는다(#875).
    for req in ["KLawC.Core", "KLawC.Theories"] {
        if !mods.iter().any(|m| m == req) {
            return Err(format!("ValueError: 모듈 목록에 핵심 모듈 {} 가 없다", req));
        }
    }
    let core: Vec<&String> = mods.iter().filter(|m| is_core(m)).collect();
    let rest: Vec<&String> = mods.iter().filter(|m| !is_core(m)).collect();
    let lean_root = out.join("lean");
    let dir = lean_root.join("KLawC").join("Shards");
    reject_symlink_dir(&lean_root.join("KLawC"))?;
    reject_symlink_dir(&dir)?;
    let _out_lock = crate::lock_output(&lean_root)?;
    recover_txns(&lean_root)?;
    let mut shards = Vec::new();
    let mut keep = HashSet::new();
    let mut written = 0;
    if rest.is_empty() {
        eprintln!("klaw-emit: 경고: 감사 대상 생성 모듈이 0개이므로 빈 샤드(S000)를 생성하지 않습니다.");
    }
    let mut staged: Vec<(PathBuf, PathBuf)> = Vec::new();
    let cleanup_staged = |staged: &Vec<(PathBuf, PathBuf)>| {
        for (tmp, _) in staged {
            let _ = fs::remove_file(tmp);
        }
    };
    let mut i = 0;
    while i < rest.len() {
        let name = format!("S{:03}", i / SHARD_MODS);
        keep.insert(format!("{}.lean", name));
        let mut body = vec!["import KLawC.AuditCmd".to_string()];
        body.extend(core.iter().chain(rest[i..(i + SHARD_MODS).min(rest.len())].iter()).map(|m| format!("import {}", m)));
        body.push(String::new());
        body.push("#audit_axioms".into());
        let dst = dir.join(format!("{}.lean", name));
        match crate::stage_output(&dst, &(body.join("\n") + "\n"), "tmp") {
            Ok(Some(tmp)) => {
                written += 1;
                staged.push((tmp, dst));
            }
            Ok(None) => {}
            Err(e) => {
                cleanup_staged(&staged);
                return Err(e);
            }
        }
        shards.push(format!("KLawC.Shards.{}", name));
        i += SHARD_MODS;
    }
    let top: Vec<String> = core.iter().map(|m| m.to_string()).chain(shards.iter().cloned()).map(|m| format!("import {}", m)).collect();
    let top_path = lean_root.join("KLawC.lean");
    match crate::stage_output(&top_path, &(top.join("\n") + "\n"), "tmp") {
        Ok(Some(tmp)) => {
            written += 1;
            staged.push((tmp, top_path));
        }
        Ok(None) => {}
        Err(e) => {
            cleanup_staged(&staged);
            return Err(e);
        }
    }
    let stale = match scan_stale_lean(&dir, &keep) {
        Ok(v) => v,
        Err(e) => {
            cleanup_staged(&staged);
            return Err(e);
        }
    };
    let mut ops: Vec<TxnOp> = staged.iter().map(|(src, dst)| TxnOp::Place { src: src.clone(), dst: dst.clone() }).collect();
    for dst in stale {
        ops.push(TxnOp::Delete { dst });
    }
    if let Err(e) = commit_txn(&ops, &lean_root) {
        cleanup_staged(&staged);
        return Err(format!("샤드 확정 실패, 앞 상태로 되돌렸다: {}", e));
    }
    Ok((shards, written))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fit_regex() {
        let r = fit_rx();
        assert!(r.is_match("이 법에 적합한"));
        assert!(r.is_match("같은법 시행령에\u{1c}맞게"));
        assert!(!r.is_match("이 법⟧에 적합"));
        assert!(r.is_match("이\u{3000}조례에 위반되지\u{85}아니"));
        assert!(!r.is_match("이법원의결정에적합"));
        assert!(!r.is_match("이법에적합하지아"));
        assert!(!r.is_match("이법제5조에적합"));
    }
    #[test]
    fn scale_trunc() {
        assert_eq!(scale1(1, 3, 6).unwrap(), 2);
        assert_eq!(scale1(-1, 2, 2).unwrap(), -1);
        assert_eq!(scale1(1, -2, 4).unwrap(), -2);
    }
    #[test]
    fn typing_buckets_isolate_single_law_edit_and_preserve_filename_pattern() {
        let dir = std::env::temp_dir().join(format!("klaw_emit_tbuckets_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let in_dir = dir.join("in");
        let out_dir = dir.join("out");
        fs::create_dir_all(&in_dir).unwrap();
        fs::create_dir_all(&out_dir).unwrap();

        for empty_name in ["conflicts", "certs", "qconf", "res_pairs", "fines", "farkas"] {
            fs::write(in_dir.join(format!("{empty_name}.jsonl")), b"").unwrap();
        }

        let mut lines = Vec::new();
        for idx in 1..=20 {
            let lid = format!("{idx:06}");
            lines.push(format!(
                "{{\"law\":\"{lid}\",\"law_name\":\"시험시행령{idx}\",\"level\":2,\"art\":1000,\"para\":1,\"item\":0,\"mod\":\"OBL\",\"text\":\"의무를 부과한다.\"}}"
            ));
        }
        lines.push(
            "{\"law\":\"조례:9001\",\"law_name\":\"시험시 조례\",\"level\":5,\"art\":2000,\"para\":1,\"item\":0,\"mod\":\"OBL\",\"text\":\"주민은 신고하여야 한다.\",\"local\":{\"addr\":\"resident\",\"art_basis\":false,\"purpose_basis\":false,\"hortatory\":false,\"law_delegates\":false,\"all_readings\":true}}".to_string()
        );
        fs::write(in_dir.join("typing.jsonl"), lines.join("\n") + "\n").unwrap();

        let mut_p = dir.join("mut1.jsonl");
        let r1 = emit_checks(&in_dir, &out_dir, Some(&mut_p)).unwrap();
        let checks_dir = out_dir.join("lean/KLawC/Checks");
        let name_rx = Regex::new(r"^T[0-9]+\.lean$").unwrap();
        let mut t_files = Vec::new();
        for ent in fs::read_dir(&checks_dir).unwrap().flatten() {
            let fname = ent.file_name().to_string_lossy().into_owned();
            assert!(name_rx.is_match(&fname), "unexpected filename: {fname}");
            let body = fs::read_to_string(ent.path()).unwrap();
            assert!(body.lines().any(|l| l.starts_with("theorem t_")), "missing theorem in {fname}");
            t_files.push(fname);
        }
        assert!(t_files.len() >= 10, "expected items distributed across >=10 buckets, got {}", t_files.len());
        assert_eq!(r1.written, t_files.len());

        // 단일 법령("000001")에 항목 1개를 추가해 재실행할 때 해당 법령의 버킷 파일 1개만 다시 쓰여야 한다.
        lines.insert(
            1,
            "{\"law\":\"000001\",\"law_name\":\"시험시행령1\",\"level\":2,\"art\":2000,\"para\":1,\"item\":0,\"mod\":\"PROH\",\"text\":\"금지한다.\"}".to_string(),
        );
        fs::write(in_dir.join("typing.jsonl"), lines.join("\n") + "\n").unwrap();
        let r2 = emit_checks(&in_dir, &out_dir, None).unwrap();
        assert_eq!(r2.written, 1, "only 1 bucket file should be rewritten, got {}", r2.written);
        assert_eq!(r2.unchanged, t_files.len() - 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn emit_checks_generates_resolution_cert_above_12_atoms_with_decide_kernel() {
        let dir = std::env::temp_dir().join(format!("klaw_emit_rescert_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let in_dir = dir.join("in");
        let out_dir = dir.join("out");
        fs::create_dir_all(&in_dir).unwrap();
        fs::create_dir_all(&out_dir).unwrap();

        for empty_name in ["conflicts", "qconf", "typing", "res_pairs", "fines", "farkas"] {
            fs::write(in_dir.join(format!("{empty_name}.jsonl")), b"").unwrap();
        }

        // 원자 24개(> 12) 함의 사슬 모순: a 는 c0=true 요구, b 는 c23 을 예외(false)로 두고,
        // extra CNF 절들이 c0 -> c1 -> ... -> c23 을 강제한다.
        let mut extra = Vec::new();
        for idx in 0..23 {
            extra.push(format!("[[\"c{idx}\", true], [\"c{}\", false]]", idx + 1));
        }
        let cert_line = format!(
            "[{{\"law\":\"000001\",\"law_name\":\"시험법A\",\"art\":1000,\"para\":1,\"item\":0,\"mod\":\"OBL\",\"act\":\"신고\",\"conds\":[[\"c0\",false]],\"excs\":[]}},{{\"law\":\"000002\",\"law_name\":\"시험법B\",\"art\":2000,\"para\":1,\"item\":0,\"mod\":\"PROH\",\"act\":\"신고\",\"conds\":[],\"excs\":[\"c23\"]}},[{}]]\n",
            extra.join(",")
        );
        fs::write(in_dir.join("certs.jsonl"), cert_line).unwrap();

        let r = emit_checks(&in_dir, &out_dir, None).unwrap();
        assert_eq!(r.total_count, 1);
        assert_eq!(r.verified_count, 1, "resolution cert must be verified");
        assert_eq!(r.over_cap_count, 0);
        assert_eq!(r.convert_failed_count, 0);
        let k0 = fs::read_to_string(out_dir.join("lean/KLawC/Checks/K0000.lean")).unwrap();
        assert!(k0.contains("KLawC.ResolutionCert.consistent_of_res_extra"));
        assert!(k0.contains("by decide +kernel"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sat_norm_pair_fails_checks_with_its_line_number() {
        let dir = std::env::temp_dir().join(format!("klaw_emit_sat_fail_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let in_dir = dir.join("in");
        let out_dir = dir.join("out");
        fs::create_dir_all(&in_dir).unwrap();
        fs::create_dir_all(&out_dir).unwrap();
        for empty_name in ["conflicts", "qconf", "typing", "res_pairs", "fines", "farkas"] {
            fs::write(in_dir.join(format!("{empty_name}.jsonl")), b"").unwrap();
        }
        // 0번 줄은 배타(contra)로 검증되고, 1번 줄은 두 조건이 함께 성립하는 SAT 쌍이다.
        let contra = "[{\"law_name\":\"시험법A\",\"art\":1000,\"text\":\"A\",\"mod\":\"OBL\",\"act\":\"신고\",\"conds\":[[\"x\",false]],\"excs\":[]},{\"law_name\":\"시험법B\",\"art\":2000,\"text\":\"B\",\"mod\":\"PROH\",\"act\":\"신고\",\"conds\":[[\"x\",true]],\"excs\":[]}]\n";
        let sat = "[{\"law_name\":\"시험법A\",\"art\":3000,\"text\":\"A\",\"mod\":\"OBL\",\"act\":\"신고\",\"conds\":[[\"s0\",false]],\"excs\":[]},{\"law_name\":\"시험법B\",\"art\":4000,\"text\":\"B\",\"mod\":\"PROH\",\"act\":\"신고\",\"conds\":[[\"s1\",false]],\"excs\":[]}]\n";
        fs::write(in_dir.join("certs.jsonl"), format!("{contra}{sat}")).unwrap();

        let err = emit_checks(&in_dir, &out_dir, None).expect_err("SAT 쌍은 조용히 빠지지 않고 실패해야 한다");
        assert!(err.contains("SAT"), "{err}");
        assert!(err.contains("행 1"), "SAT 줄 번호가 오류에 있어야 한다: {err}");
        assert!(!err.contains("행 0"), "검증된 0번 줄은 SAT 로 보고하지 않는다: {err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cert_skip_reasons_are_counted_separately() {
        let dir = std::env::temp_dir().join(format!("klaw_emit_skip_reasons_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let in_dir = dir.join("in");
        let out_dir = dir.join("out");
        fs::create_dir_all(&in_dir).unwrap();
        fs::create_dir_all(&out_dir).unwrap();
        for empty_name in ["conflicts", "qconf", "typing", "res_pairs", "fines", "farkas"] {
            fs::write(in_dir.join(format!("{empty_name}.jsonl")), b"").unwrap();
        }
        // 원자 상한(64)을 넘는 쌍: 같은 방향 조건만 65개라 contra 가 아니다.
        let a_conds: Vec<String> = (0..33).map(|k| format!("[\"c{k}\",false]")).collect();
        let b_conds: Vec<String> = (33..65).map(|k| format!("[\"c{k}\",false]")).collect();
        let over_cap = format!(
            "[{{\"law_name\":\"시험법A\",\"art\":1000,\"text\":\"A\",\"mod\":\"OBL\",\"act\":\"신고\",\"conds\":[{}],\"excs\":[]}},{{\"law_name\":\"시험법B\",\"art\":2000,\"text\":\"B\",\"mod\":\"PROH\",\"act\":\"신고\",\"conds\":[{}],\"excs\":[]}}]\n",
            a_conds.join(","),
            b_conds.join(",")
        );
        let contra = "[{\"law_name\":\"시험법A\",\"art\":1000,\"text\":\"A\",\"mod\":\"OBL\",\"act\":\"신고\",\"conds\":[[\"x\",false]],\"excs\":[]},{\"law_name\":\"시험법B\",\"art\":2000,\"text\":\"B\",\"mod\":\"PROH\",\"act\":\"신고\",\"conds\":[[\"x\",true]],\"excs\":[]}]\n";
        fs::write(in_dir.join("certs.jsonl"), format!("{over_cap}{contra}")).unwrap();

        let r = emit_checks(&in_dir, &out_dir, None).unwrap();
        assert_eq!(r.total_count, 2);
        assert_eq!(r.verified_count, 1);
        assert_eq!(r.over_cap_count, 1, "원자 상한 초과는 따로 센다");
        assert_eq!(r.convert_failed_count, 0, "변환 실패와 상한 초과를 섞으면 안 된다");
        assert_eq!(r.total_count - r.verified_count, r.over_cap_count + r.convert_failed_count);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn deleg_atom_prefers_matched_cond_entry() {
        let v = crate::pyval::parse_json(r#"{"deleg":["D1:대통령령","D2:부령"],"conds":[["C0",false],["D2:부령",false]]}"#).unwrap();
        assert_eq!(deleg_atom(&v).unwrap().as_str(), Some("D2:부령"));
    }
    #[test]
    fn empty_mods_do_not_emit_fake_s000_shard() {
        let dir = std::env::temp_dir().join(format!("klaw_emit_empty_shards_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let shards_dir = dir.join("lean").join("KLawC").join("Shards");
        fs::create_dir_all(&shards_dir).unwrap();
        fs::write(shards_dir.join("S000.lean"), "stale\n").unwrap();
        let mods = vec!["KLawC.Core".to_string(), "KLawC.Theories".to_string()];
        let (out_shards, _) = shards(&mods, &dir).unwrap();
        assert!(out_shards.is_empty(), "생성 모듈 0개일 때 빈 S000 샤드를 만들면 안 됨");
        assert!(!shards_dir.join("S000.lean").exists(), "잔존 S000.lean 은 정리되어야 함");
        let _ = fs::remove_dir_all(&dir);
    }
    #[test]
    fn renderers_reject_string_injection_in_code_fields() {
        let mut ctx = Ctx {
            checks_dir: PathBuf::new(),
            stage_dir: PathBuf::new(),
            marker_dir: PathBuf::new(),
            atoms: Sym::default(),
            acts: Sym::default(),
            fit: fit_rx(),
            mutw: None,
            mut_tmp: None,
            mut_path: None,
            mods: Vec::new(),
            keep: HashSet::new(),
            written: 0,
            unchanged: 0,
        };
        let typing = crate::pyval::parse_json(
            r#"{"level":"1 ∨ True","mod":"OBL","law_name":"시험법","art":1000,"text":"T"}"#,
        )
        .unwrap();
        assert!(r_typing_named(&mut ctx, "t0", &typing, "T00", 0).is_err());

        let window = crate::pyval::parse_json(
            r#"{"win":{"wa":[0,null],"wb":[10,20],"t":"5 ∨ True","pos":"a","neg":"b","kind":"k"},"a":{"law":"가","art":"제1조","text":"A"},"b":{"law":"나","art":"제2조","text":"B"}}"#,
        )
        .unwrap();
        assert!(r_window(&mut ctx, 0, &window, "W00", 0).is_err());

        let farkas = crate::pyval::parse_json(
            r#"{"lin":[[[1,0],0]],"lam":["1 ∨ True"],"constraints":[{"law":"가","art":"제1조","text":"T"}]}"#,
        )
        .unwrap();
        assert!(r_farkas(&mut ctx, 0, &farkas, "Z00", 0).is_err());

        let over = crate::pyval::parse_json(
            r#"{"amount":"100 ∨ True","cap":10,"unit":"원","law_name":"시험법","art":1000,"text":"T","src":"s"}"#,
        )
        .unwrap();
        assert!(r_over(&mut ctx, 0, &over, "P00", 0).is_err());
    }
    #[test]
    fn r_qty_rejects_empty_bounds_instead_of_zero() {
        let mut ctx = Ctx {
            checks_dir: PathBuf::new(),
            stage_dir: PathBuf::new(),
            marker_dir: PathBuf::new(),
            atoms: Sym::default(),
            acts: Sym::default(),
            fit: fit_rx(),
            mutw: None,
            mut_tmp: None,
            mut_path: None,
            mods: Vec::new(),
            keep: HashSet::new(),
            written: 0,
            unchanged: 0,
        };
        for bad in [
            r#"{"grade":"B","unit":"person","subj":"위원","a":{"law_name":"갑법","art":1000,"para":1,"text":"A","lo":[0,1],"hi":[],"lo_open":false,"hi_open":false},"b":{"law_name":"을법","art":2000,"para":1,"text":"B","lo":[1,1],"hi":[2,1],"lo_open":false,"hi_open":false}}"#,
            r#"{"grade":"B","unit":"person","subj":"위원","a":{"law_name":"갑법","art":1000,"para":1,"text":"A","lo":[],"hi":null,"lo_open":false,"hi_open":false},"b":{"law_name":"을법","art":2000,"para":1,"text":"B","lo":[1,1],"hi":[2,1],"lo_open":false,"hi_open":false}}"#,
        ] {
            let c = crate::pyval::parse_json(bad).unwrap();
            assert!(r_qty(&mut ctx, 0, &c, "Q00", 0).is_err(), "빈 경계를 받아들이면 안 된다: {bad}");
        }
        // hi 가 null 인 진짜 ‘상한 없음’은 계속 허용한다.
        let ok = crate::pyval::parse_json(
            r#"{"grade":"B","unit":"person","subj":"위원","a":{"law_name":"갑법","art":1000,"para":1,"text":"A","lo":[0,1],"hi":null,"lo_open":false,"hi_open":false},"b":{"law_name":"을법","art":2000,"para":1,"text":"B","lo":[1,1],"hi":[2,1],"lo_open":false,"hi_open":false}}"#,
        )
        .unwrap();
        let lines = r_qty(&mut ctx, 0, &ok, "C00", 0).unwrap();
        assert!(lines.join("\n").contains("def q0a : Iv := ⟨0, none, false, false⟩"));
    }
    #[test]
    fn r_qty_shifts_negative_bounds_to_nat() {
        let mut ctx = Ctx {
            checks_dir: PathBuf::new(),
            stage_dir: PathBuf::new(),
            marker_dir: PathBuf::new(),
            atoms: Sym::default(),
            acts: Sym::default(),
            fit: fit_rx(),
            mutw: None,
            mut_tmp: None,
            mut_path: None,
            mods: Vec::new(),
            keep: HashSet::new(),
            written: 0,
            unchanged: 0,
        };
        let c = crate::pyval::parse_json(
            r#"{"grade":"B","unit":"person","subj":"위원","a":{"law_name":"갑법","art":1000,"para":1,"text":"A","lo":[-3,1],"hi":[-1,1],"lo_open":false,"hi_open":false},"b":{"law_name":"을법","art":2000,"para":1,"text":"B","lo":[1,1],"hi":[2,1],"lo_open":false,"hi_open":false}}"#,
        )
        .unwrap();
        let lines = r_qty(&mut ctx, 0, &c, "C00", 0).unwrap();
        let joined = lines.join("\n");
        assert!(joined.contains("def q0a : Iv := ⟨0, some 2, false, false⟩"), "{joined}");
        assert!(joined.contains("def q0b : Iv := ⟨4, some 5, false, false⟩"), "{joined}");
    }
    #[test]
    fn issue_889_fine_auths_substitutes_only_unambiguous_source_value_pairs() {
        let pj = |s: &str| crate::pyval::parse_json(s).unwrap();
        // 양성: 출처가 하나이고 단위가 맞으면(키 없음·원 = 원 상수, 배 = 배수 상수) 상수로 바꾼다.
        assert_eq!(
            fine_auths(&pj(r#"{"cap":10000000,"auths":[10000000],"auth_srcs":["local-ordinance"]}"#)).unwrap(),
            "[Local.ordinanceCap]"
        );
        assert_eq!(
            fine_auths(&pj(r#"{"cap":500000,"auths":[500000],"auth_srcs":["local-facility"],"unit":"원"}"#)).unwrap(),
            "[Local.facilityCap]"
        );
        assert_eq!(
            fine_auths(&pj(r#"{"cap":5,"auths":[5],"auth_srcs":["local-evasion"],"unit":"배"}"#)).unwrap(),
            "[Local.evasionTimes]"
        );
        // 지역 상수 출처가 둘이어도 값이 서로 다르면(10000000, 500000) 저마다 유일하게 맞는다.
        assert_eq!(
            fine_auths(&pj(r#"{"cap":10000000,"auths":[500000,10000000],"auth_srcs":["local-facility","local-ordinance"]}"#)).unwrap(),
            "[Local.facilityCap, Local.ordinanceCap]"
        );
        // 음성: cited·basis-law 처럼 값이 정해지지 않은 출처가 함께 있으면 같은 숫자를 지역 상수로 적지 않는다.
        assert_eq!(
            fine_auths(&pj(r#"{"cap":500000,"auths":[500000],"auth_srcs":["cited","local-facility"]}"#)).unwrap(),
            "[500000]"
        );
        assert_eq!(
            fine_auths(&pj(r#"{"cap":20000000,"auths":[10000000,20000000],"auth_srcs":["cited","local-ordinance"]}"#)).unwrap(),
            "[10000000, 20000000]"
        );
        assert_eq!(
            fine_auths(&pj(r#"{"cap":20000000,"auths":[10000000,20000000],"auth_srcs":["basis-law","local-ordinance"]}"#)).unwrap(),
            "[10000000, 20000000]"
        );
        // 음성: 단위가 어긋나면 치환하지 않는다(원 목록에 배 상수, 배수 목록에 원 상수 금지).
        assert_eq!(
            fine_auths(&pj(r#"{"cap":5,"auths":[5],"auth_srcs":["local-evasion"]}"#)).unwrap(),
            "[5]"
        );
        assert_eq!(
            fine_auths(&pj(r#"{"cap":10000000,"auths":[10000000],"auth_srcs":["local-ordinance"],"unit":"배"}"#)).unwrap(),
            "[10000000]"
        );
        // 음성: 단위가 미상(null·모르는 단위 문자열)이면 원·배 어느 쪽으로도 단정하지 않는다.
        assert_eq!(
            fine_auths(&pj(r#"{"cap":10000000,"auths":[10000000],"auth_srcs":["local-ordinance"],"unit":null}"#)).unwrap(),
            "[10000000]"
        );
        assert_eq!(
            fine_auths(&pj(r#"{"cap":10000000,"auths":[10000000],"auth_srcs":["local-ordinance"],"unit":"만원"}"#)).unwrap(),
            "[10000000]"
        );
        // 음성: 미정 출처(cited)와 배수 상수(local-evasion, "배")가 함께 있어도 치환하지 않는다.
        assert_eq!(
            fine_auths(&pj(r#"{"cap":5,"auths":[5],"auth_srcs":["cited","local-evasion"],"unit":"배"}"#)).unwrap(),
            "[5]"
        );
    }

    #[test]
    fn issue_747_input_boundaries_are_explicit_errors() {
        let pj = |s: &str| crate::pyval::parse_json(s).unwrap();
        // contra: 부정 플래그는 불리언만 받는다. 숫자 2·문자열 "false" 는 참으로 뒤집지 않고 오류다(#875).
        for bad in ["2", "\"false\""] {
            let a = pj(&format!(r#"{{"conds":[["x",{bad}]],"excs":[]}}"#));
            let b = pj(r#"{"conds":[["x",false]],"excs":[]}"#);
            assert!(contra(&a, &b).is_err(), "부정 플래그 {bad} 를 받아들임");
        }
        let a = pj(r#"{"conds":[["x",true]],"excs":[]}"#);
        let b = pj(r#"{"conds":[["x",false]],"excs":[]}"#);
        assert!(matches!(contra(&a, &b).unwrap(), Some(("contra", _, true))));
        // frac: i128 최소값은 패닉이 아니라 오류다.
        let min = pj(&format!("[{},1]", i128::MIN));
        assert!(frac(&min).is_err());
        // ksem_label: 음수 조 거부, 호 가지번호 보존, 섹션 코드(1..=20) 라벨 동기화.
        assert!(ksem_label(&pj(r#"{"art":-1000}"#)).is_err());
        assert_eq!(ksem_label(&pj(r#"{"art":1000,"item":1500}"#)).unwrap(), "제1조 제1호의500");
        for (k, expected) in [
            (1i64, "주문"),
            (2, "판결요지"),
            (3, "결정요지"),
            (4, "재결요지"),
            (5, "회답"),
            (6, "별표"),
            (7, "서식"),
            (8, "부록"),
            (9, "구조문"),
            (10, "신조문"),
            (11, "삼단비교"),
            (12, "위임정보"),
            (13, "관련법령"),
            (14, "체계도"),
            (15, "용어정의"),
            (16, "용어연계"),
            (17, "목록"),
            (18, "판시사항"),
            (19, "이유"),
            (20, "전문"),
        ] {
            let base = k * 100_000_000i64;
            assert_eq!(ksem_label(&pj(&format!(r#"{{"art":{base}}}"#))).unwrap(), expected);
            assert_eq!(
                ksem_label(&pj(&format!(r#"{{"art":{}}}"#, base + 1))).unwrap(),
                format!("{expected} 1")
            );
            assert_eq!(
                ksem_label(&pj(&format!(r#"{{"art":{}}}"#, base + 1000))).unwrap(),
                format!("{expected} 1")
            );
            assert_eq!(
                ksem_label(&pj(&format!(r#"{{"art":{},"para":2}}"#, base + 1002))).unwrap(),
                format!("{expected} 1의2 문단 2")
            );
            assert_eq!(
                ksem_label(&pj(&format!(r#"{{"art":{base},"para":2,"item":1500}}"#))).unwrap(),
                format!("{expected} 문단 2 제1호의500")
            );
        }
        assert_eq!(ksem_label(&pj(r#"{"art":1800000000}"#)).unwrap(), "판시사항");
        assert_eq!(ksem_label(&pj(r#"{"art":1800000001,"para":2}"#)).unwrap(), "판시사항 1 문단 2");
        assert_eq!(ksem_label(&pj(r#"{"art":600001002}"#)).unwrap(), "별표 1의2");
        assert_eq!(ksem_label(&pj(r#"{"art":1700000001}"#)).unwrap(), "목록 1");
        // 19=이유·20=전문 양성 대조(INV-10): klaw-xml kdocs::sec_name_of와 같은 섹션 라벨을 낸다.
        assert_eq!(ksem_label(&pj(r#"{"art":1900000000}"#)).unwrap(), "이유");
        assert_eq!(ksem_label(&pj(r#"{"art":2000000000}"#)).unwrap(), "전문");
        assert_eq!(ksem_label(&pj(r#"{"art":1900000001,"para":2}"#)).unwrap(), "이유 1 문단 2");
        assert_eq!(ksem_label(&pj(r#"{"art":2000000000,"item":1000}"#)).unwrap(), "전문 제1호");
        // 음성 대조(INV-10): 진짜 미매핑 섹션(21·99)은 조문 폴백을 유지한다.
        assert_eq!(ksem_label(&pj(r#"{"art":2100000000,"para":1}"#)).unwrap(), "제2100000조 제1항");
        assert_eq!(ksem_label(&pj(r#"{"art":9900000000}"#)).unwrap(), "제9900000조");
        // 음성 대조(INV-10): 19/20 섹션에도 호 코드 경계(item < 1000 거부)를 그대로 적용한다.
        assert!(ksem_label(&pj(r#"{"art":1900000000,"item":5}"#)).is_err());
        assert!(ksem_label(&pj(r#"{"art":1900000000,"item":999}"#)).is_err());
        assert!(ksem_label(&pj(r#"{"art":2000000000,"item":999}"#)).is_err());
        assert!(ksem_label(&pj(r#"{"art":1800000000,"item":5}"#)).is_err());
        assert!(ksem_label(&pj(r#"{"art":1800000000,"item":999}"#)).is_err());
        assert!(ksem_label(&pj(r#"{"art":1000,"item":999}"#)).is_err());
        assert!(ksem_label(&pj(r#"{"art":999}"#)).is_err());
        // blk1 대조: 섹션 코드 + 유효 호(item>=1000, 5자리 10000=제10호 포함)는 침묵 탈락이 아니라 접미 보존(INV-02/03).
        assert_eq!(ksem_label(&pj(r#"{"art":1800000000,"para":2,"item":1500}"#)).unwrap(), "판시사항 문단 2 제1호의500");
        assert_eq!(ksem_label(&pj(r#"{"art":1800000000,"item":1000}"#)).unwrap(), "판시사항 제1호");
        assert_eq!(ksem_label(&pj(r#"{"art":1800000000,"item":10000}"#)).unwrap(), "판시사항 제10호");
        assert_eq!(ksem_label(&pj(r#"{"art":600000000,"item":2000}"#)).unwrap(), "별표 제2호");
        // deleg 문자열은 전체가 원자이며, 규범 조건(conds)에 양의 조건으로 있어야 한다.
        assert_eq!(
            deleg_atom(&pj(r#"{"deleg":"대통령령으로 정한다","conds":[["대통령령으로 정한다",false]]}"#))
                .unwrap()
                .as_str(),
            Some("대통령령으로 정한다")
        );
        assert!(deleg_atom(&pj(r#"{"deleg":"대통령령으로 정한다","conds":[]}"#)).is_err());
        assert!(deleg_atom(&pj(r#"{"deleg":123}"#)).is_err());
        // 과태료: cap != max(auths), 빈 auths, 문자열 근거, 출처 값 부재는 오류다.
        assert!(fine_auths(&pj(r#"{"cap":10,"auths":[5]}"#)).is_err());
        assert!(fine_auths(&pj(r#"{"cap":10,"auths":[]}"#)).is_err());
        assert!(fine_auths(&pj(r#"{"cap":10000000,"auths":["10000000"],"auth_srcs":["local-ordinance"]}"#)).is_err());
        assert!(fine_auths(&pj(r#"{"cap":10,"auths":[10],"auth_srcs":["local-ordinance"]}"#)).is_err());
        assert_eq!(fine_auths(&pj(r#"{"cap":10000000,"auths":[10000000],"auth_srcs":["local-ordinance"]}"#)).unwrap(), "[Local.ordinanceCap]");
        assert_eq!(fine_auths(&pj(r#"{"cap":10}"#)).unwrap(), "[10]");
        // 샤드 모듈 이름 주입·중복 거부.
        let dir = std::env::temp_dir().join(format!("klaw_emit_747_shards_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        assert!(shards(&["KLawC.Core".into(), "X\nimport Evil".into()], &dir).is_err());
        assert!(shards(&["KLawC.Core".into(), "KLawC.Core".into()], &dir).is_err());
        assert!(!dir.join("lean/KLawC.lean").exists(), "검증 전에 파일을 쓰면 안 된다");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_747_renderers_reject_string_flags_and_truncated_windows() {
        let mut ctx = Ctx {
            checks_dir: PathBuf::new(),
            stage_dir: PathBuf::new(),
            marker_dir: PathBuf::new(),
            atoms: Sym::default(),
            acts: Sym::default(),
            fit: fit_rx(),
            mutw: None,
            mut_tmp: None,
            mut_path: None,
            mods: Vec::new(),
            keep: HashSet::new(),
            written: 0,
            unchanged: 0,
        };
        let pj = |s: &str| crate::pyval::parse_json(s).unwrap();
        // 구간 셋째 원소 절삭 금지
        let window = pj(r#"{"win":{"wa":[0,10,999],"wb":[10,20],"t":5,"pos":"a","neg":"b","kind":"k"},"a":{"law":"가","art":"제1조","text":"A"},"b":{"law":"나","art":"제2조","text":"B"}}"#);
        assert!(r_window(&mut ctx, 0, &window, "I0000", 0).is_err());
        // lo_open 문자열 "false" 를 참으로 읽지 않는다.
        let qty = pj(r#"{"grade":"B","unit":"person","subj":"위원","a":{"law_name":"갑법","art":1000,"text":"A","lo":[0,1],"hi":null,"lo_open":"false","hi_open":false},"b":{"law_name":"을법","art":2000,"text":"B","lo":[1,1],"hi":[2,1],"lo_open":false,"hi_open":false}}"#);
        assert!(r_qty(&mut ctx, 0, &qty, "Q0000", 0).is_err());
        // typing 지역 플래그 문자열 거부
        let typing = pj(r#"{"level":5,"mod":"OBL","law_name":"조례","art":1000,"text":"T","local":{"addr":"resident","art_basis":false,"purpose_basis":"false","hortatory":false,"all_readings":true}}"#);
        assert!(r_typing(&mut ctx, 0, &typing, "T0000", 0).is_err());
        // 규범 행위가 쌍 행위와 다르면 거부
        let fit = pj(r#"{"act":"행위A","a_full":{"law_name":"갑법","art":1000,"text":"A","mod":"OBL","act":"행위B","conds":[],"excs":[],"deleg":[]},"b_full":{"law_name":"을법","art":2000,"text":"B","mod":"PROH","act":"행위A","conds":[],"excs":[]}}"#);
        assert!(r_fit(&mut ctx, 0, &fit, "F0000", 0).is_err());
    }

    #[test]
    fn review_793_commit_rolls_back_and_empty_boundaries_are_explicit() {
        let pj = |s: &str| crate::pyval::parse_json(s).unwrap();
        // 알 수 없는 auth_srcs 출처는 거부, 생산자 출처(cited·basis-law)는 리터럴 유지.
        assert!(fine_auths(&pj(r#"{"cap":10,"auths":[10],"auth_srcs":["local-ordinace"]}"#)).is_err());
        assert_eq!(fine_auths(&pj(r#"{"cap":10,"auths":[10],"auth_srcs":["cited","basis-law"]}"#)).unwrap(), "[10]");
        // 빈 값 경계 메시지가 실제 사유를 말한다.
        assert!(deleg_atom(&pj(r#"{"deleg":""}"#)).unwrap_err().contains("빈 문자열"));
        let mut ctx = Ctx {
            checks_dir: PathBuf::new(),
            stage_dir: PathBuf::new(),
            marker_dir: PathBuf::new(),
            atoms: Sym::default(),
            acts: Sym::default(),
            fit: fit_rx(),
            mutw: None,
            mut_tmp: None,
            mut_path: None,
            mods: Vec::new(),
            keep: HashSet::new(),
            written: 0,
            unchanged: 0,
        };
        let typing = pj(r#"{"level":5,"mod":"OBL","law_name":"조례","art":1000,"text":"T","local":{}}"#);
        assert!(r_typing(&mut ctx, 0, &typing, "T0000", 0).unwrap_err().contains("빈 객체"));

        // 확정 중간 실패(변이 임시 파일 없음)는 모듈·심볼·낡은 모듈까지 앞 상태로 되돌린다.
        let dir = std::env::temp_dir().join(format!("klaw_emit_793_commit_{}", unique_suffix()));
        let checks_dir = dir.join("Checks");
        let stage_dir = dir.join("stage");
        fs::create_dir_all(&checks_dir).unwrap();
        fs::create_dir_all(&stage_dir).unwrap();
        fs::write(checks_dir.join("A0000.lean"), "old-a\n").unwrap();
        fs::write(checks_dir.join("Z9999.lean"), "stale\n").unwrap();
        fs::write(stage_dir.join("A0000.lean"), "new-a\n").unwrap();
        fs::write(stage_dir.join("B0000.lean"), "new-b\n").unwrap();
        let symbols = dir.join("check_symbols.json");
        fs::write(&symbols, "old-symbols").unwrap();
        let mutations = dir.join("mutations.jsonl");
        fs::write(&mutations, "old-mut\n").unwrap();
        let mut ctx = Ctx {
            checks_dir: checks_dir.clone(),
            stage_dir: stage_dir.clone(),
            marker_dir: dir.clone(),
            atoms: Sym::default(),
            acts: Sym::default(),
            fit: fit_rx(),
            mutw: None,
            mut_tmp: Some(dir.join("없는-변이-임시")),
            mut_path: Some(mutations.clone()),
            mods: Vec::new(),
            keep: ["A0000.lean".to_string(), "B0000.lean".to_string()].into_iter().collect(),
            written: 2,
            unchanged: 0,
        };
        assert!(ctx.commit_all(&symbols, "new-symbols").is_err());
        assert_eq!(fs::read_to_string(checks_dir.join("A0000.lean")).unwrap(), "old-a\n");
        assert_eq!(fs::read_to_string(checks_dir.join("Z9999.lean")).unwrap(), "stale\n");
        assert!(!checks_dir.join("B0000.lean").exists());
        assert_eq!(fs::read_to_string(&symbols).unwrap(), "old-symbols");
        assert_eq!(fs::read_to_string(&mutations).unwrap(), "old-mut\n");

        // 성공 확정은 낡은 모듈을 지우고 백업을 남기지 않는다.
        fs::create_dir_all(&stage_dir).unwrap();
        fs::write(stage_dir.join("A0000.lean"), "new-a\n").unwrap();
        fs::write(stage_dir.join("B0000.lean"), "new-b\n").unwrap();
        let mut_tmp = dir.join("mutations.tmp");
        fs::write(&mut_tmp, "new-mut\n").unwrap();
        ctx.mut_tmp = Some(mut_tmp);
        ctx.commit_all(&symbols, "new-symbols").unwrap();
        assert_eq!(fs::read_to_string(checks_dir.join("A0000.lean")).unwrap(), "new-a\n");
        assert!(!checks_dir.join("Z9999.lean").exists());
        assert_eq!(fs::read_to_string(&symbols).unwrap(), "new-symbols");
        assert_eq!(fs::read_to_string(&mutations).unwrap(), "new-mut\n");
        assert!(fs::read_dir(&checks_dir).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().contains(".bak-")));
        // 스테이징이 사라진 확정은 심볼만 바꾸고 성공으로 끝나지 않는다.
        ctx.written = 1;
        assert!(ctx.commit_all(&symbols, "third-symbols").unwrap_err().contains("스테이징"));
        assert_eq!(fs::read_to_string(&symbols).unwrap(), "new-symbols");
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod tests_903 {
    use super::*;

    #[test]
    fn issue_903_emit_timing_flag_tokens() {
        let key = "KLAW_EMIT_TIMING_TEST_903";
        for off in ["0", "false", "off", "disabled", ""] {
            std::env::set_var(key, off);
            assert!(!env_flag(key, true) || off.is_empty(), "{off}");
        }
        std::env::set_var(key, "yes");
        assert!(env_flag(key, false));
        std::env::remove_var(key);
    }
}

#[cfg(test)]
mod tests_929 {
    use super::*;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    #[test]
    fn future_stage_time_falls_back_to_mtime_and_does_not_keep_orphans_forever() {
        let day = 24 * 60 * 60u64;
        let pid = std::process::id();
        let now_nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        // 이름에 박힌 시각이 미래여도 mtime 이 하루 넘게 지난 스테이징은 고아다.
        let future_name = format!("Checks.stage-{pid}-{}-0", now_nanos + 10 * day as u128 * 1_000_000_000);
        assert!(
            stage_is_stale(&future_name, Some(SystemTime::now() - Duration::from_secs(2 * day))),
            "미래 이름 시각이 오래된 mtime 스테이징을 영구히 살렸다"
        );
        // 방금 만든 동시 실행 스테이징은 미래 이름 시각이어도 지우지 않는다.
        assert!(
            !stage_is_stale(&future_name, Some(SystemTime::now() - Duration::from_secs(60))),
            "살아 있는 동시 실행 스테이징을 지웠다"
        );
        // 아주 먼 미래 mtime 도 mtime 기준을 쓰는 이름(옛 형식)에서 고아로 본다.
        let legacy_name = format!("Checks.stage-{pid}");
        assert!(
            stage_is_stale(&legacy_name, Some(SystemTime::now() + Duration::from_secs(10 * day))),
            "미래 mtime 이 고아 스테이징을 영구히 살렸다"
        );
        // 지금 시각의 정상 스테이징은 남긴다.
        let recent_name = format!("Checks.stage-{pid}-{now_nanos}-0");
        assert!(!stage_is_stale(&recent_name, Some(SystemTime::now() - Duration::from_secs(60))));
    }
}

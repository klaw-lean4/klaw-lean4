//! `ksem/ksemcheck.py` 의 `emit_checks` 와 `ksem/klawc.py` 의 `stage_shards` 를 옮긴 것.
//!
//! 입력은 파이썬이 `emit_checks` 에 넘기는 목록 일곱 개를 한 줄에 하나씩 `json.dumps(…, ensure_ascii=False)` 한 JSONL
//! (`conflicts`, `certs`, `qconf`, `typing`, `res_pairs`, `fines`, `farkas`). 원자·행위 번호가 쓰는 순서에 따라 매겨지므로
//! 파이썬과 같은 순서로 차례로 돈다. 목록은 줄 단위로 읽고 400개(덩어리)씩만 들고 있는다.
//!
//! 파이썬 `emit_checks` 는 받은 dict 에 `lean`(과 충돌에는 `cover`)을 붙인다. 여기서는 그 변경을
//! `[목록 이름, 번호, {키: 값}]` JSONL 로 낸다. 파이썬 쪽은 차례로 `lists[name][i].update(d)` 하면 같아진다
//! (같은 해소 쌍이 여러 갈래에 들면 뒤의 줄이 덮는다. 키 자리는 처음 넣은 자리 그대로: 파이썬과 같다).

use crate::pyval::{divmod1000, json_str, py_cmp, py_eq, V, R};
use crate::{for_lines, lean_doc, lean_doc_text, nat_text, prune_stale_lean, write_if_changed};
use klaw_norm::cert::{solve_norm_sat_batch_auto, NormSatCert, NormSatProblem};
use regex::Regex;
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

const CHUNK: usize = 400;
/// `ResolutionCert.lean`(`checkRes_sound`) 도입으로 해제된 무모순 인증서 원자 수 상한 (`12` → `64`, `#456` Track `GPU-D`).
pub const ATOM_CAP: usize = 64;
const ENUM_FALLBACK_CAP: usize = 12;
pub const SHARD_MODS: usize = 400;
/// `Checks/T*.lean` 법령 해시 버킷 수 (`#388` Part 5-M4: 단일 법령 수정 시 재컴파일 `.olean` < 5%).
pub const TYPING_BUCKETS: usize = 64;

const SPECIALIS_WHY: &str = "묵시적 특별규정 (요건이 더 구체적인 쪽이 우선, Lean Specialis.subsumes·resolves)";
const RESTRICT_WHY: &str = "금지 쪽 한정어 가운데 의무·허용 쪽에 없는 것이 있다: 그 한정어를 만족하지 않는 방법으로 이행하면 둘 다 지킨다 (Lean Restrict.coexist, 한정어 원자를 해석하지 않을 때)";
const RESTRICT_WIN_WHY: &str = "의무·허용의 기간·금액 구간 안에 금지의 구간 밖인 값이 있다: 그 값으로 이행하면 둘 다 지킨다 (Lean Restrict.inW, 증인 값을 커널이 계산)";

/// kfine.LOCAL_ORDINANCE 등과 kfine.LEAN_CONST (출처, 상한 값, Lean 상수)
const LOCAL_CONSTS: [(&str, &str, &str); 3] = [
    ("local-ordinance", "10000000", "Local.ordinanceCap"),
    ("local-facility", "500000", "Local.facilityCap"),
    ("local-evasion", "5", "Local.evasionTimes"),
];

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
        V::Bool(b) => Ok(if *b { "1".into() } else { "0".into() }),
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

/// `ksem_label(r)`: 조 번호는 내림 나눗셈
fn ksem_label(r: &V) -> R<String> {
    let (q, rem) = divmod1000(&int_text(r.at("art")?)?);
    let mut out = format!("제{}조", q);
    if rem != 0 {
        out.push_str(&format!("의{}", rem));
    }
    if let Some(p) = r.get("para") {
        if p.truthy() {
            out.push_str(&format!(" 제{}항", nat_text(p, "para")?));
        }
    }
    if let Some(it) = r.get("item") {
        if it.truthy() {
            out.push_str(&format!(" 제{}호", divmod1000(&int_text(it)?).0));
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

struct Ctx {
    checks_dir: PathBuf,
    keep: HashSet<String>,
    mods: Vec<String>,
    atoms: Sym,
    acts: Sym,
    mutw: Option<BufWriter<fs::File>>,
    written: usize,
    unchanged: usize,
    fit: Regex,
}

impl Ctx {
    fn write(&mut self, name: &str, text: &str) -> R<()> {
        if write_if_changed(&self.checks_dir.join(format!("{}.lean", name)), text)? {
            self.written += 1;
        } else {
            self.unchanged += 1;
        }
        Ok(())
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
            cs.push(format!("({}, {})", self.atoms.get(x)?, tf(ng.truthy())));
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
fn each_where(path: &Path, want: impl Fn(usize) -> bool, mut f: impl FnMut(usize, V) -> R<()>) -> R<()> {
    use rayon::prelude::*;
    let mut buf: Vec<(usize, String)> = Vec::with_capacity(WINDOW);
    let mut i = 0usize;
    let mut run = |buf: &mut Vec<(usize, String)>| -> R<()> {
        let vs: Vec<R<V>> = buf
            .par_iter()
            .map(|(j, line)| crate::pyval::parse_json(line).map_err(|e| format!("{}:{}: {}", path.display(), j + 1, e)))
            .collect();
        for ((j, _), v) in buf.iter().zip(vs) {
            f(*j, v?)?;
        }
        buf.clear();
        Ok(())
    };
    for_lines(path, |line| {
        if want(i) {
            buf.push((i, line));
            if buf.len() == WINDOW {
                run(&mut buf)?;
            }
        }
        i += 1;
        Ok(())
    })?;
    run(&mut buf)
}

fn each(path: &Path, f: impl FnMut(usize, V) -> R<()>) -> R<()> {
    each_where(path, |_| true, f)
}

// ------------------------------------------------------------ 갈래마다 그리기

fn r_conflict(ctx: &mut Ctx, k: usize, c: &V, md: &str, i: usize) -> R<Vec<String>> {
    let (a, b) = (c.at("a_full")?, c.at("b_full")?);
    let mut witness = BTreeSet::new();
    for n in [a, b] {
        for x in n.at("conds")?.as_list()? {
            let (x, ng) = pair(x)?;
            if !ng.truthy() {
                witness.insert(ctx.atoms.get(x)?);
            }
        }
    }
    let wl = list_repr(witness.iter());
    let act = c.at("act")?;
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
    ctx.mutate("conflicts", i, &[("lean", &lean), ("cover", v)])?;
    l.push(format!("/-- 덮개 판정({}): 원자 수와 무관한 선형 검사, 뜻은 Cover.classify_sound. -/", v));
    l.push(format!("theorem c{k}_cover : KLawC.Cover.classifyNorms c{k}a c{k}b = .{v} := by decide +kernel\n"));
    Ok(l)
}

fn cover_verdict(ctx: &mut Ctx, a: &V, b: &V) -> R<&'static str> {
    let mut l: Vec<(usize, bool)> = Vec::new();
    for n in [a, b] {
        for x in n.at("conds")?.as_list()? {
            let (x, ng) = pair(x)?;
            l.push((ctx.atoms.get(x)?, !ng.truthy()));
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
            h.insert(format!("{}\u{0}{}", x.key()?, s.key()?));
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
        let st = sv.truthy();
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
        let st = sv.truthy();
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

struct CertOk {
    line: usize,
    proof: CertProof,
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

fn r_cert(ctx: &mut Ctx, k: usize, cert: &V, t: &CertOk) -> R<Vec<String>> {
    let (a, b, _) = unpack_cert(cert)?;
    let act = a.at("act")?;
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
    Ok((n, d))
}

fn gcd(a: i128, b: i128) -> i128 {
    let (mut a, mut b) = (a.abs(), b.abs());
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
        l = (l / g).checked_mul(d.abs()).ok_or("OverflowError: i128")?;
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
    let (alo_u, ahi_u) = (to_nat(alo)?, ahi.map(to_nat).transpose()?);
    let (blo_u, bhi_u) = (to_nat(blo)?, bhi.map(to_nat).transpose()?);
    let fmt = |lo: u128, hi: Option<u128>, q: &V| {
        let o = |k: &str| q.get(k).map_or(false, |v| v.truthy());
        format!("⟨{}, {}, {}, {}⟩", lo, hi.map_or("none".to_string(), |h| format!("some {}", h)), tf(o("lo_open")), tf(o("hi_open")))
    };
    let shift_note = if shift > 0 { format!(", +{shift}") } else { String::new() };
    ctx.mutate("qconf", i, &[("lean", &format!("KLawC.Checks.{}.q{}_disjoint", md, k))])?;
    Ok(vec![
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
        format!("def q{}a : Iv := {}", k, fmt(alo_u, ahi_u, a)),
        format!("def q{}b : Iv := {}", k, fmt(blo_u, bhi_u, b)),
        format!("theorem q{k}_disjoint : ∀ p q : Nat, ¬ (q{k}a.memQ p q ∧ q{k}b.memQ p q) := disjointQ_sound _ _ (by decide +kernel)\n"),
    ])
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

fn r_typing_named(ctx: &mut Ctx, ident: &str, t: &V, md: &str, i: usize) -> R<Vec<String>> {
    let lv = nat_text(t.at("level")?, "level")?;
    if let Some(loc) = t.get("local").filter(|v| v.truthy()) {
        let b = |v: &V| if v.truthy() { "true" } else { "false" };
        let addr = addr_text(loc.at("addr")?)?;
        let all_r = loc.at("all_readings")?.truthy();
        let purp = loc.at("purpose_basis")?.truthy();
        let hort = loc.at("hortatory")?.truthy();
        let cl = format!(
            "⟨{}, .{}, {}, {}, {}, {}⟩",
            mod_lit(t)?,
            addr,
            b(loc.at("art_basis")?),
            b(loc.at("purpose_basis")?),
            b(loc.at("hortatory")?),
            loc.get("law_delegates").map(b).unwrap_or("false")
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
        if all_r {
            ctx.mutate("typing", i, &[("lean", &format!("KLawC.Checks.{md}.{ident}_unreserved"))])?;
            l.push(format!(
                "theorem {ident}_unreserved : ∀ r, KLawC.LocalReserve.reserved r {ident} = false :=\n  KLawC.LocalReserve.all_unreserved _ (by decide +kernel)\n"
            ));
        } else {
            ctx.mutate("typing", i, &[("lean", &format!("KLawC.Checks.{md}.{ident}_strict"))])?;
            l.push(format!("theorem {ident}_strict : KLawC.LocalReserve.reserved KLawC.LocalReserve.strict {ident} = false := by decide +kernel"));
            l.push(format!(
                "theorem {ident}_some : ∃ r ∈ KLawC.LocalReserve.readings, KLawC.LocalReserve.reserved r {ident} = true :=\n  KLawC.exists_reading _ _ (by decide +kernel)\n"
            ));
        }
        return Ok(l);
    }
    ctx.mutate("typing", i, &[("lean", &format!("KLawC.Checks.{md}.{ident}_illtyped"))])?;
    Ok(vec![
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
    ])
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
        if !ng.truthy() {
            let t = x.as_str().ok_or_else(|| format!("TypeError: expected string, got {}", x.type_name()))?;
            if ctx.fit.is_match(t) {
                return Ok(Some(x));
            }
        }
    }
    Ok(None)
}

fn deleg_atom(n: &V) -> V {
    match n.get("deleg") {
        Some(V::List(xs)) if !xs.is_empty() => {
            // with_deleg_full 이 매칭된 deleg 원자를 conds 끝에 [d, false] 로 추가하므로 이를 우선 찾는다 (#533).
            if let Some(V::List(conds)) = n.get("conds") {
                for c in conds.iter().rev() {
                    if let Ok((atom, neg)) = pair(c) {
                        if !neg.truthy() {
                            if let Some(a_s) = atom.as_str() {
                                if xs.iter().any(|d| d.as_str() == Some(a_s)) {
                                    return atom.clone();
                                }
                            }
                        }
                    }
                }
            }
            xs[0].clone()
        }
        Some(V::Str(t)) if !t.is_empty() => V::Str(t.chars().next().unwrap().to_string()),
        _ => V::Null,
    }
}

fn r_fit(ctx: &mut Ctx, k: usize, r: &V, md: &str, i: usize) -> R<Vec<String>> {
    let (a, b) = (r.at("a_full")?, r.at("b_full")?);
    let fx = fit_atom(ctx, a)?;
    let fa = match fx {
        Some(x) => ctx.atoms.get(x)?,
        None => ctx.atoms.get(&deleg_atom(a))?,
    };
    let what = if fx.map_or(false, |x| x.truthy()) { "'이 법에 적합'" } else { "위임 범위 요건" };
    ctx.mutate("res_pairs", i, &[("lean", &format!("KLawC.Checks.{}.f{}_resolved", md, k))])?;
    let act = r.at("act")?;
    Ok(vec![
        format!(
            "/-- [해소·적합 요건] 「{}」 {}: {}\n  「{}」 {}: {}\n  {}(원자 {})이 B 의 금지 조건과 양립할 수 없다는 제약 아래, 모든 상황에서 충돌이 없다. -/",
            doc(a, "law_name")?, ksem_label(a)?, doc_cut(a, "text", 200)?,
            doc(b, "law_name")?, ksem_label(b)?, doc_cut(b, "text", 200)?, what, fa
        ),
        format!("def f{}a : Norm := {}", k, ctx.norm_lit(a, act)?),
        format!("def f{}b : Norm := {}", k, ctx.norm_lit(b, act)?),
        format!("theorem f{k}_resolved : ∀ v, sat [fitClause {fa} f{k}b] v = true → clash f{k}a f{k}b v = false :=\n  fun v h => fit_resolves _ _ {fa} (by decide +kernel) v h\n"),
    ])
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
    ctx.mutate("res_pairs", i, &[("lean", &format!("KLawC.Checks.{}.r{}_coexist", md, k))])?;
    Ok(vec![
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
    ])
}

fn r_window(ctx: &mut Ctx, k: usize, r: &V, md: &str, i: usize) -> R<Vec<String>> {
    let (w, a, b) = (r.at("win")?, r.at("a")?, r.at("b")?);
    let opt = |h: &V| -> R<String> {
        if matches!(h, V::Null) {
            Ok("none".to_string())
        } else {
            Ok(format!("(some {})", nat_text(h, "win.bound")?))
        }
    };
    ctx.mutate("res_pairs", i, &[("lean", &format!("KLawC.Checks.{}.w{}_window", md, k))])?;
    let (wa, wb) = (w.at("wa")?, w.at("wb")?);
    let t = nat_text(w.at("t")?, "win.t")?;
    let (wa0, wa1) = (nat_text(idx(wa, 0)?, "win.wa")?, opt(idx(wa, 1)?)?);
    let (wb0, wb1) = (nat_text(idx(wb, 0)?, "win.wb")?, opt(idx(wb, 1)?)?);
    Ok(vec![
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
            wa0, wa1, wb0, wb1
        ),
    ])
}

fn r_specialis(ctx: &mut Ctx, k: usize, r: &V, md: &str, i: usize) -> R<Vec<String>> {
    let (g, sp) = (r.at("g_full")?, r.at("s_full")?);
    ctx.mutate("res_pairs", i, &[("lean", &format!("KLawC.Checks.{}.s{}_special", md, k))])?;
    let act = r.at("act")?;
    Ok(vec![
        format!(
            "/-- [특별법 우선] 일반: 「{}」 {}: {}\n  특별: 「{}」 {}: {}\n  특별 쪽 요건·예외가 일반 쪽 요건·예외를 모두 포함한다(커널 확인). 일반이 특별에 양보하면 어떤 상황에서도 충돌이 없다. -/",
            doc(g, "law_name")?, ksem_label(g)?, doc_cut(g, "text", 200)?, doc(sp, "law_name")?, ksem_label(sp)?, doc_cut(sp, "text", 200)?
        ),
        format!("def s{}g : Norm := {}", k, ctx.norm_lit(g, act)?),
        format!("def s{}s : Norm := {}", k, ctx.norm_lit(sp, act)?),
        format!("theorem s{k}_special : KLawC.Specialis.subsumes s{k}g s{k}s = true := by decide +kernel"),
        format!("theorem s{k}_resolved : ∀ v, KLawC.Specialis.effClash s{k}g s{k}s v = false := KLawC.Specialis.resolves _ _\n"),
    ])
}

fn r_marker(ctx: &mut Ctx, k: usize, r: &V, md: &str, i: usize) -> R<Vec<String>> {
    let (g, sp) = (r.at("g_full")?, r.at("s_full")?);
    ctx.mutate("res_pairs", i, &[("lean", &format!("KLawC.Checks.{}.v{}_resolved", md, k))])?;
    let act = r.at("act")?;
    Ok(vec![
        format!(
            "/-- [원문 표지 우선: {}] 일반: 「{}」 {}: {}\n  특별: 「{}」 {}: {}\n  우선순위는 원문 표지가 정한다(전제). 일반이 특별에 양보하면 어떤 상황에서도 충돌이 없다. -/",
            doc(r, "why")?, doc(g, "law_name")?, ksem_label(g)?, doc_cut(g, "text", 200)?, doc(sp, "law_name")?, ksem_label(sp)?, doc_cut(sp, "text", 200)?
        ),
        format!("def v{}g : Norm := {}", k, ctx.norm_lit(g, act)?),
        format!("def v{}s : Norm := {}", k, ctx.norm_lit(sp, act)?),
        format!("theorem v{k}_resolved : ∀ v, KLawC.Specialis.effClash v{k}g v{k}s v = false := KLawC.Specialis.resolves _ _\n"),
    ])
}

/// `fine_auths(f)`
fn fine_auths(f: &V) -> R<String> {
    let mut srcs = HashSet::new();
    if let Some(v) = f.get("auth_srcs") {
        for x in v.as_list()? {
            srcs.insert(x.key()?);
        }
    }
    let consts: HashMap<String, &str> =
        LOCAL_CONSTS.iter().filter(|(sname, _, _)| srcs.contains(&format!("s{}", sname))).map(|(_, val, lean)| (format!("i{}", val), *lean)).collect();
    let mut o = Vec::new();
    for c in auth_list(f)?.as_list()? {
        o.push(match consts.get(&c.key()?) {
            Some(n) => n.to_string(),
            None => nat_text(c, "fine.auth")?,
        });
    }
    Ok(format!("[{}]", o.join(", ")))
}

/// `f.get("auths") or [f["cap"]]`
fn auth_list(f: &V) -> R<V> {
    match f.get("auths") {
        Some(v) if v.truthy() => Ok(v.clone()),
        _ => Ok(V::List(vec![f.at("cap")?.clone()])),
    }
}

fn r_over(ctx: &mut Ctx, k: usize, f: &V, md: &str, i: usize) -> R<Vec<String>> {
    ctx.mutate("fines", i, &[("lean", &format!("KLawC.Checks.{}.p{}_over", md, k))])?;
    let unit = lean_doc_text(&f.get("unit").map_or("원".to_string(), s));
    let amount = nat_text(f.at("amount")?, "amount")?;
    let auth_doc = lean_doc_text(&s(&auth_list(f)?));
    Ok(vec![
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
        format!("def p{} : FineA := ⟨{}, {}, {}⟩", k, amount, fine_auths(f)?, k),
        format!("theorem p{k}_over : p{k}.auths ≠ [] ∧ ∀ c ∈ p{k}.auths, c < p{k}.amount :=\n  ⟨by decide +kernel, FineA.over _ (by decide +kernel)⟩\n"),
    ])
}

fn r_farkas(ctx: &mut Ctx, k: usize, f: &V, md: &str, i: usize) -> R<Vec<String>> {
    ctx.mutate("farkas", i, &[("lean", &format!("KLawC.Checks.{}.z{}", md, k))])?;
    let mut cs = Vec::new();
    for c in f.at("lin")?.as_list()? {
        let (a, b) = pair(c)?;
        let xs: Vec<String> = a.as_list()?.iter().map(|x| int_lit_text(x, "lin.a")).collect::<R<_>>()?;
        cs.push(format!("⟨[{}], {}⟩", xs.join(", "), int_lit_text(b, "lin.b")?));
    }
    let ls: Vec<String> = f.at("lam")?.as_list()?.iter().map(|x| nat_text(x, "lam")).collect::<R<_>>()?;
    let mut lines = Vec::new();
    for c in f.at("constraints")?.as_list()? {
        lines.push(format!(
            "  「{}」 {}: {}",
            doc(c, "law")?,
            lean_doc_text(&s(c.at("art")?)),
            doc_cut(c, "text", 120)?
        ));
    }
    let docs = format!("[C·기한 모순] 같은 법령 가족의 기한 제약이 함께 성립할 수 없다 (Farkas 인증서)\n{}", lines.join("\n"));
    Ok(vec![format!(
        "/-- {} -/\ntheorem z{} : ∀ x : Nat → Int, ¬ ∀ c ∈ ([{}] : List KLawC.Farkas.Lin), KLawC.Farkas.sat x c :=\n  fun x => KLawC.Farkas.check_sound [{}] _ x (by decide +kernel)\n",
        docs, k, cs.join(", "), ls.join(", ")
    )])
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

pub struct ChecksOut {
    pub mods: Vec<String>,
    pub certs_ok: usize,
    pub certs_total: usize,
    pub written: usize,
    pub unchanged: usize,
}

/// `emit_checks(conflicts, certs, qconf, typing, out, write_if_changed, res_pairs, fines, farkas)`.
/// `input` 에 `{conflicts,certs,qconf,typing,res_pairs,fines,farkas}.jsonl`. `mutations` 가 있으면 결과 dict 변경을 거기에.
pub fn emit_checks(input: &Path, out: &Path, mutations: Option<&Path>) -> R<ChecksOut> {
    let t0 = std::time::Instant::now();
    let timing = std::env::var_os("KLAW_EMIT_TIMING").is_some();
    let lap = |what: &str| {
        if timing {
            eprintln!("  {:>8.3}s {}", t0.elapsed().as_secs_f64(), what);
        }
    };
    let p = |n: &str| input.join(format!("{}.jsonl", n));
    let checks_dir = out.join("lean").join("KLawC").join("Checks");
    let mutw = match mutations {
        Some(m) => Some(BufWriter::new(fs::File::create(m).map_err(|e| format!("{}: {}", m.display(), e))?)),
        None => None,
    };
    let mut ctx = Ctx {
        checks_dir: checks_dir.clone(),
        keep: HashSet::new(),
        mods: Vec::new(),
        atoms: Sym::default(),
        acts: Sym::default(),
        mutw,
        written: 0,
        unchanged: 0,
        fit: fit_rx(),
    };
    // 무모순 인증서 고르기 (원자 번호가 여기서 먼저 매겨진다)
    struct PendingSat {
        line: usize,
        extra: Vec<Vec<(u32, bool)>>,
        atoms: Vec<usize>,
        prob: NormSatProblem,
    }
    let mut certs_ok: Vec<CertOk> = Vec::new();
    let mut pending_sat: Vec<PendingSat> = Vec::new();
    let mut certs_total = 0usize;
    each(&p("certs"), |i, cert| {
        certs_total += 1;
        let (a, b, extra_opt) = unpack_cert(&cert)?;
        let mut set = BTreeSet::new();
        let mut a_conds: Vec<(u32, bool)> = Vec::new();
        let mut a_excs: Vec<u32> = Vec::new();
        let mut b_conds: Vec<(u32, bool)> = Vec::new();
        let mut b_excs: Vec<u32> = Vec::new();

        for c in a.at("conds")?.as_list()? {
            let (x, ng) = pair(c)?;
            let id = ctx.atoms.get(x)?;
            set.insert(id);
            a_conds.push((id as u32, ng.truthy()));
        }
        for c in b.at("conds")?.as_list()? {
            let (x, ng) = pair(c)?;
            let id = ctx.atoms.get(x)?;
            set.insert(id);
            b_conds.push((id as u32, ng.truthy()));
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
                    lits.push((id as u32, ng.truthy()));
                }
                extra_clauses.push(lits);
            }
        }

        let atoms: Vec<usize> = set.into_iter().collect();
        if extra_clauses.is_empty() {
            if let Some((kind, x, sv)) = contra(a, b)? {
                let xa = ctx.atoms.get(x)?;
                certs_ok.push(CertOk {
                    line: i,
                    proof: CertProof::UnitContra(kind, xa, sv),
                });
                return Ok(());
            }
        }
        if atoms.len() <= ATOM_CAP {
            if let Ok(prob) = NormSatProblem::from_norm_pair(&a_conds, &a_excs, &b_conds, &b_excs, &extra_clauses) {
                pending_sat.push(PendingSat {
                    line: i,
                    extra: extra_clauses,
                    atoms,
                    prob,
                });
                return Ok(());
            }
            if extra_clauses.is_empty() && atoms.len() <= ENUM_FALLBACK_CAP {
                certs_ok.push(CertOk {
                    line: i,
                    proof: CertProof::SubsetCheck(atoms),
                });
            }
        }
        Ok(())
    })?;
    if !pending_sat.is_empty() {
        let probs: Vec<NormSatProblem> = pending_sat.iter().map(|p| p.prob.clone()).collect();
        let (solved, _gpu_n, _be) = solve_norm_sat_batch_auto(&probs);
        for (item, cert) in pending_sat.into_iter().zip(solved) {
            if let NormSatCert::Unsat(unsat) = cert {
                certs_ok.push(CertOk {
                    line: item.line,
                    proof: CertProof::Resolution {
                        extra: item.extra,
                        steps: unsat.steps,
                    },
                });
            }
            let _ = item.atoms;
        }
        certs_ok.sort_by_key(|c| c.line);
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
                "theorem within : ∀ f ∈ fs, ∃ c ∈ f.auths, f.amount ≤ c := FineA.all_within fs all_ok\n".to_string(),
                format!("end KLawC.Checks.{}\n", name),
            ]
            .join("\n");
            ctx.write(&name, &text)?;
            ctx.mods.push(format!("KLawC.Checks.{}", name));
            items.clear();
            Ok(())
        };
        each(&p("fines"), |_, f| {
            // within = amount <= cap
            let o = py_cmp(f.at("amount")?, f.at("cap")?)?;
            if o == Ordering::Greater {
                return Ok(());
            }
            cur.push(format!("⟨{}, {}, {}⟩", nat_text(f.at("amount")?, "amount")?, fine_auths(&f)?, k));
            k += 1;
            if cur.len() == CHUNK {
                flush_w(&mut ctx, k - CHUNK, &mut cur)?;
            }
            Ok(())
        })?;
        if !cur.is_empty() {
            let start = k - cur.len();
            flush_w(&mut ctx, start, &mut cur)?;
        }
    }
    lap("W");
    flush_file(&mut ctx, "Z", &p("farkas"), |_| Ok(true), r_farkas)?;
    flush_file(&mut ctx, "P", &p("fines"), over_pick, r_over)?;
    lap("Z,P");
    flush_file(&mut ctx, "C", &p("conflicts"), |_| Ok(true), r_conflict)?;
    lap("C");
    // 해소 쌍: 한 번 읽어 갈래(F·R·I·S·V)를 정해 두고, 갈래마다 그 줄만 다시 읽는다
    let rp = p("res_pairs");
    let picks: [fn(&V) -> bool; 5] = [
        |r| r.get("a_full").map_or(false, |v| !matches!(v, V::Null)),
        |r| is_why(r, RESTRICT_WHY),
        |r| is_why(r, RESTRICT_WIN_WHY),
        |r| is_why(r, SPECIALIS_WHY),
        |r| r.get("marker").map_or(false, |v| v.truthy()),
    ];
    let mut cats: Vec<u8> = Vec::new();
    each(&rp, |_, r| {
        let mut m = 0u8;
        for (b, pk) in picks.iter().enumerate() {
            if pk(&r) {
                m |= 1 << b;
            }
        }
        cats.push(m);
        Ok(())
    })?;
    let renders: [(&'static str, Render); 5] = [("F", r_fit), ("R", r_restrict), ("I", r_window), ("S", r_specialis), ("V", r_marker)];
    for (b, (prefix, render)) in renders.into_iter().enumerate() {
        if cats.iter().any(|m| m & (1 << b) != 0) {
            flush_lines(&mut ctx, prefix, &rp, |i| cats.get(i).map_or(false, |m| m & (1 << b) != 0), |_| Ok(true), render)?;
        }
    }
    lap("res_pairs");
    {
        let mut ch = Chunker::new("K");
        let mut j = 0usize;
        let ok: HashSet<usize> = certs_ok.iter().map(|c| c.line).collect();
        each_where(&p("certs"), |i| ok.contains(&i), |i, cert| {
            if j >= certs_ok.len() || certs_ok[j].line != i {
                return Ok(());
            }
            let (k, _) = ch.next(&mut ctx)?;
            let l = r_cert(&mut ctx, k, &cert, &certs_ok[j])?;
            ch.add(l);
            j += 1;
            Ok(())
        })?;
        ch.close(&mut ctx)?;
    }
    lap("K");
    flush_file(&mut ctx, "Q", &p("qconf"), |_| Ok(true), r_qty)?;
    flush_typing_buckets(&mut ctx, &p("typing"))?;
    lap("Q,T");
    prune_stale_lean(&checks_dir, &ctx.keep);
    let sym = format!("{{\"atoms\": {}, \"acts\": {}}}", ctx.atoms.json(), ctx.acts.json());
    let sp = out.join("check_symbols.json");
    fs::write(&sp, sym).map_err(|e| format!("{}: {}", sp.display(), e))?;
    if let Some(mut w) = ctx.mutw.take() {
        w.flush().map_err(|e| e.to_string())?;
    }
    Ok(ChecksOut { mods: ctx.mods, certs_ok: certs_ok.len(), certs_total, written: ctx.written, unchanged: ctx.unchanged })
}

/// `stage_shards(b)`: mods 를 SHARD_MODS 개씩 샤드로 묶고 KLawC.lean 을 쓴다. 샤드 모듈 이름을 돌려준다.
pub fn shards(mods: &[String], out: &Path) -> R<(Vec<String>, usize)> {
    let is_core = |m: &String| m == "KLawC.Core" || m == "KLawC.Theories";
    let core: Vec<&String> = mods.iter().filter(|m| is_core(m)).collect();
    let rest: Vec<&String> = mods.iter().filter(|m| !is_core(m)).collect();
    let dir = out.join("lean").join("KLawC").join("Shards");
    let mut shards = Vec::new();
    let mut keep = HashSet::new();
    let mut written = 0;
    if rest.is_empty() {
        eprintln!("klaw-emit: 경고: 감사 대상 생성 모듈이 0개이므로 빈 샤드(S000)를 생성하지 않습니다.");
    }
    let mut i = 0;
    while i < rest.len() {
        let name = format!("S{:03}", i / SHARD_MODS);
        keep.insert(format!("{}.lean", name));
        let mut body = vec!["import KLawC.AuditCmd".to_string()];
        body.extend(core.iter().chain(rest[i..(i + SHARD_MODS).min(rest.len())].iter()).map(|m| format!("import {}", m)));
        body.push(String::new());
        body.push("#audit_axioms".into());
        if write_if_changed(&dir.join(format!("{}.lean", name)), &(body.join("\n") + "\n"))? {
            written += 1;
        }
        shards.push(format!("KLawC.Shards.{}", name));
        i += SHARD_MODS;
    }
    prune_stale_lean(&dir, &keep);
    let top: Vec<String> = core.iter().map(|m| m.to_string()).chain(shards.iter().cloned()).map(|m| format!("import {}", m)).collect();
    if write_if_changed(&out.join("lean").join("KLawC.lean"), &(top.join("\n") + "\n"))? {
        written += 1;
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
        let sat_line = "[{\"law\":\"000001\",\"law_name\":\"시험법A\",\"art\":3000,\"para\":1,\"item\":0,\"mod\":\"OBL\",\"act\":\"신고\",\"conds\":[[\"s0\",false]],\"excs\":[]},{\"law\":\"000002\",\"law_name\":\"시험법B\",\"art\":4000,\"para\":1,\"item\":0,\"mod\":\"PROH\",\"act\":\"신고\",\"conds\":[[\"s1\",false]],\"excs\":[]}]\n";
        fs::write(in_dir.join("certs.jsonl"), format!("{cert_line}{sat_line}")).unwrap();

        let r = emit_checks(&in_dir, &out_dir, None).unwrap();
        assert_eq!(r.certs_total, 2);
        assert_eq!(r.certs_ok, 1, "satisfiable norm pair must not fall back to SubsetCheck");
        let k0 = fs::read_to_string(out_dir.join("lean/KLawC/Checks/K0000.lean")).unwrap();
        assert!(k0.contains("KLawC.ResolutionCert.consistent_of_res_extra"));
        assert!(k0.contains("by decide +kernel"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn deleg_atom_prefers_matched_cond_entry() {
        let v = crate::pyval::parse_json(r#"{"deleg":["D1:대통령령","D2:부령"],"conds":[["C0",false],["D2:부령",false]]}"#).unwrap();
        assert_eq!(deleg_atom(&v).as_str(), Some("D2:부령"));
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
            atoms: Sym::default(),
            acts: Sym::default(),
            fit: fit_rx(),
            mutw: None,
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
            atoms: Sym::default(),
            acts: Sym::default(),
            fit: fit_rx(),
            mutw: None,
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
            atoms: Sym::default(),
            acts: Sym::default(),
            fit: fit_rx(),
            mutw: None,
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
}

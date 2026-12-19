//! `#1017` Chunk 2: 하위 바이너리 `--cache-sig` 병렬 수집, 12-노드 `StageSigs` DAG,
//! 및 `<cache>/stage_ckpt/manifest.json` 산출물 해시 검증 기반 0초 단계 스킵 게이트.

use crate::pyjson::indent1;
use crate::{
    create_new_file, e, env_flag, find_klaw_store_bin, hash_files_with_meta_guard, is_exec,
    read_json, sha256_file, slice, unique_tmp_path, write_bytes, Build, FileMetaGuard, LawMeta,
    BINS, R,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const CKPT_SCHEMA: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BinSigEntry {
    Semantic {
        bin: String,
        code_sem_hash: String,
        #[serde(default)]
        sub_hashes: BTreeMap<String, String>,
        #[serde(default)]
        data_hashes: BTreeMap<String, String>,
    },
    Fallback {
        path: String,
        len: u64,
        mtime: String,
        content_sha256: String,
    },
    Missing {
        path: String,
    },
}

impl BinSigEntry {
    pub fn full_digest(&self) -> String {
        match self {
            BinSigEntry::Semantic {
                bin,
                code_sem_hash,
                sub_hashes,
                data_hashes,
            } => {
                let mut parts: Vec<String> = vec![
                    "sem_v1".into(),
                    bin.clone(),
                    code_sem_hash.clone(),
                    format!("subs:{}", sub_hashes.len()),
                ];
                for (k, v) in sub_hashes {
                    parts.push(format!("s:{k}={v}"));
                }
                parts.push(format!("data:{}", data_hashes.len()));
                for (k, v) in data_hashes {
                    parts.push(format!("d:{k}={v}"));
                }
                let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
                sha256_strs(&refs)
            }
            BinSigEntry::Fallback {
                path,
                len,
                mtime,
                content_sha256,
            } => sha256_strs(&["fb_v1", path, &len.to_string(), mtime, content_sha256]),
            BinSigEntry::Missing { path } => sha256_strs(&["missing_v1", path]),
        }
    }

    pub fn sub_or_full(&self, sub_key: &str) -> String {
        if let BinSigEntry::Semantic {
            bin,
            sub_hashes,
            data_hashes,
            ..
        } = self
        {
            if let Some(sv) = sub_hashes.get(sub_key) {
                let mut parts = vec![
                    "sub_v1".to_string(),
                    bin.clone(),
                    sub_key.to_string(),
                    sv.clone(),
                ];
                for (k, v) in data_hashes {
                    parts.push(format!("d:{k}={v}"));
                }
                let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
                return sha256_strs(&refs);
            }
        }
        self.full_digest()
    }

    pub fn multi_subs_or_full(&self, sub_keys: &[&str]) -> String {
        if let BinSigEntry::Semantic {
            bin,
            sub_hashes,
            data_hashes,
            ..
        } = self
        {
            if sub_keys.iter().all(|k| sub_hashes.contains_key(*k)) {
                let mut parts = vec!["msub_v1".to_string(), bin.clone()];
                for &k in sub_keys {
                    parts.push(format!("s:{k}={}", &sub_hashes[k]));
                }
                for (k, v) in data_hashes {
                    parts.push(format!("d:{k}={v}"));
                }
                let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
                return sha256_strs(&refs);
            }
        }
        self.full_digest()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BinSigMap {
    pub entries: BTreeMap<String, BinSigEntry>,
}

impl BinSigMap {
    pub fn full_digest(&self, name: &str) -> String {
        match self.entries.get(name) {
            Some(e) => e.full_digest(),
            None => sha256_strs(&["absent_v1", name]),
        }
    }

    pub fn opt_digest(&self, name: &str) -> String {
        match self.entries.get(name) {
            Some(BinSigEntry::Missing { .. }) | None => "opt_absent".to_string(),
            Some(e) => e.full_digest(),
        }
    }

    pub fn sub_or_full(&self, name: &str, sub_key: &str) -> String {
        match self.entries.get(name) {
            Some(e) => e.sub_or_full(sub_key),
            None => sha256_strs(&["absent_v1", name, sub_key]),
        }
    }

    pub fn multi_subs_or_full(&self, name: &str, sub_keys: &[&str]) -> String {
        match self.entries.get(name) {
            Some(e) => e.multi_subs_or_full(sub_keys),
            None => sha256_strs(&["absent_v1", name]),
        }
    }

    pub fn has_semantic(&self, name: &str) -> bool {
        matches!(self.entries.get(name), Some(BinSigEntry::Semantic { .. }))
    }
}

pub fn sha256_strs(parts: &[&str]) -> String {
    let mut h = Sha256::new();
    h.update((parts.len() as u64).to_le_bytes());
    for p in parts {
        h.update((p.len() as u64).to_le_bytes());
        h.update(p.as_bytes());
    }
    hex_lower(&h.finalize())
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn find_optional_bin(rust_root: &Path, crate_dir: &str, bin_name: &str) -> Option<PathBuf> {
    let exe_name = format!("{bin_name}{}", std::env::consts::EXE_SUFFIX);
    for cand in [
        rust_root
            .join(crate_dir)
            .join("target")
            .join("release")
            .join(&exe_name),
        rust_root.join("target").join("release").join(&exe_name),
        rust_root
            .join(crate_dir)
            .join("target")
            .join("debug")
            .join(&exe_name),
        rust_root.join("target").join("debug").join(&exe_name),
    ] {
        if is_exec(&cand) {
            return Some(cand);
        }
    }
    None
}

fn parse_cache_sig_stdout(stdout: &[u8]) -> Option<BinSigEntry> {
    let v: Value = serde_json::from_slice(stdout).ok()?;
    let obj = v.as_object()?;
    if obj.get("schema").and_then(Value::as_u64) != Some(1) {
        return None;
    }
    let bin = obj.get("bin").and_then(Value::as_str)?.trim().to_string();
    let code_sem_hash = obj
        .get("code_sem_hash")
        .and_then(Value::as_str)?
        .trim()
        .to_string();
    if bin.is_empty() || code_sem_hash.is_empty() {
        return None;
    }
    let mut sub_hashes = BTreeMap::new();
    if let Some(subs) = obj.get("sub_hashes") {
        let sm = subs.as_object()?;
        for (k, val) in sm {
            let s = val.as_str()?.trim().to_string();
            if s.is_empty() {
                return None;
            }
            sub_hashes.insert(k.clone(), s);
        }
    }
    let mut data_hashes = BTreeMap::new();
    if let Some(dh) = obj.get("data_hashes") {
        let dm = dh.as_object()?;
        for (k, val) in dm {
            let s = val.as_str()?.trim().to_string();
            if s.is_empty() {
                return None;
            }
            data_hashes.insert(k.clone(), s);
        }
    }
    Some(BinSigEntry::Semantic {
        bin,
        code_sem_hash,
        sub_hashes,
        data_hashes,
    })
}

fn has_executable_magic(p: &Path, len: u64) -> bool {
    if len < 4 || !is_exec(p) {
        return false;
    }
    let Ok(mut f) = fs::File::open(p) else {
        return false;
    };
    let mut hdr = [0u8; 4];
    use std::io::Read;
    if f.read(&mut hdr).unwrap_or(0) < 2 {
        return false;
    }
    // ELF (0x7F 'E' 'L' 'F'), PE/COFF ('M' 'Z'), shebang ('#' '!'), or Mach-O
    hdr == [0x7f, b'E', b'L', b'F']
        || (hdr[0] == b'M' && hdr[1] == b'Z')
        || (hdr[0] == b'#' && hdr[1] == b'!')
        || matches!(
            u32::from_be_bytes(hdr),
            0xFEEDFACE | 0xFEEDFACF | 0xCEFAEDFE | 0xCFFAEDFE | 0xCAFEBABE
        )
}

fn probe_one_bin(path_str: &str) -> BinSigEntry {
    if path_str.is_empty() {
        return BinSigEntry::Missing {
            path: String::new(),
        };
    }
    let p = Path::new(path_str);
    let Ok(md) = fs::metadata(p) else {
        return BinSigEntry::Missing {
            path: path_str.to_string(),
        };
    };
    if !md.is_file() {
        return BinSigEntry::Missing {
            path: path_str.to_string(),
        };
    }
    if has_executable_magic(p, md.len()) {
        if let Ok(out) = Command::new(p)
            .arg("--cache-sig")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
        {
            if out.status.success() {
                if let Some(sem) = parse_cache_sig_stdout(&out.stdout) {
                    return sem;
                }
            }
        }
    }
    let len = md.len();
    let mtime = md.modified().ok().map(crate::fmt_mtime).unwrap_or_default();
    let content_sha256 = if len <= 64 * 1024 * 1024 {
        sha256_file(path_str).unwrap_or_default()
    } else {
        String::new()
    };
    BinSigEntry::Fallback {
        path: path_str.to_string(),
        len,
        mtime,
        content_sha256,
    }
}

/// 전 하위 바이너리의 `--cache-sig` 를 병렬 수집한다 (`std::thread::scope`).
pub fn collect_bin_cache_sigs(bins: &HashMap<&'static str, String>, rust_root: &Path) -> BinSigMap {
    let mut targets: Vec<(String, String)> = Vec::with_capacity(11);
    for &(_crate_name, exe) in &BINS {
        let p = bins.get(exe).cloned().unwrap_or_default();
        targets.push((exe.to_string(), p));
    }
    let knp_path = bins
        .get("klaw-knp")
        .cloned()
        .or_else(|| {
            find_optional_bin(rust_root, "klaw-knp", "klaw-knp")
                .map(|p| p.to_string_lossy().into_owned())
        })
        .unwrap_or_default();
    targets.push(("klaw-knp".to_string(), knp_path));

    let store_path = bins
        .get("klaw-store")
        .cloned()
        .or_else(|| find_klaw_store_bin(rust_root).map(|p| p.to_string_lossy().into_owned()))
        .unwrap_or_default();
    targets.push(("klaw-store".to_string(), store_path));

    let results: Vec<(String, BinSigEntry)> = std::thread::scope(|sc| {
        let handles: Vec<_> = targets
            .iter()
            .map(|(name, path)| {
                let n = name.clone();
                let p = path.clone();
                sc.spawn(move || (n, probe_one_bin(&p)))
            })
            .collect();
        handles
            .into_iter()
            .map(|h| {
                h.join().unwrap_or_else(|_| {
                    (
                        "panicked".to_string(),
                        BinSigEntry::Missing {
                            path: String::new(),
                        },
                    )
                })
            })
            .collect()
    });

    let mut entries = BTreeMap::new();
    for (name, ent) in results {
        if name != "panicked" {
            entries.insert(name, ent);
        }
    }
    BinSigMap { entries }
}

pub fn hash_lean_kernel_tree(lean_src: &str) -> String {
    if lean_src.is_empty() {
        return "no_kernel_path".to_string();
    }
    let root = Path::new(lean_src);
    if !root.is_dir() {
        return format!("missing_kernel:{lean_src}");
    }
    let mut files = Vec::new();
    collect_regular_files_rec(root, root, &mut files);
    files.sort();
    let mut h = Sha256::new();
    h.update(b"lean_kernel_v1\0");
    for rel in files {
        let full = root.join(&rel);
        let rel_norm = rel.to_string_lossy().replace('\\', "/");
        h.update(rel_norm.as_bytes());
        h.update(b"\0");
        if let Ok(bytes) = fs::read(&full) {
            h.update((bytes.len() as u64).to_le_bytes());
            h.update(&bytes);
        }
    }
    hex_lower(&h.finalize())
}

fn collect_regular_files_rec(base: &Path, dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        let Ok(md) = fs::symlink_metadata(&p) else {
            continue;
        };
        if md.is_dir() {
            collect_regular_files_rec(base, &p, out);
        } else if md.is_file() {
            if let Ok(rel) = p.strip_prefix(base) {
                out.push(rel.to_path_buf());
            }
        }
    }
}

/// 12-노드 단계별 서명 DAG (`#1017` 2절/4절).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageSigs {
    pub parse_raw: String,
    pub parse_ctx: String,
    pub laws_set: String,
    pub resolve: String,
    pub check: String,
    pub emit_laws: String,
    pub tables: String,
    pub sem: String,
    pub rec: String,
    pub norm: String,
    pub lake: String,
    pub store: String,
}

pub struct StageSigInputs<'a> {
    pub parse_cache_ver_base: &'a str,
    pub parse_ctx_ver_base: &'a str,
    pub build_src_hash: &'a str,
    pub raw: &'a str,
    pub part: &'a str,
    pub context: &'a str,
    pub date: &'a str,
    pub eff_date: &'a str,
    pub detc: &'a str,
    pub trty: &'a str,
    pub has_trty: bool,
    pub no_lean: bool,
    pub no_sem: bool,
    pub np_layer: Option<bool>,
    pub latest_mst: bool,
    pub doc: &'a str,
    pub python: &'a str,
    pub ksem: &'a str,
    pub parse_cache: &'a str,
    pub parse_cache_readonly: bool,
    pub files_sha: &'a str,
    pub cache_dir: &'a str,
    pub ord_deleg_sig: &'a str,
    pub knp_hash: &'a str,
    pub kiwi_args_json: &'a str,
    pub kb_salt_hex: &'a str,
    pub lean_src: &'a str,
    pub lean_toolchain: &'a str,
    pub group_schema: &'a str,
    pub store_dir: Option<&'a str>,
    pub bin_sigs: &'a BinSigMap,
}

impl StageSigs {
    pub fn compute(inp: &StageSigInputs<'_>) -> Self {
        let parse_raw = sha256_strs(&[
            "sig.parse_raw.v1",
            inp.parse_cache_ver_base,
            &inp.bin_sigs.full_digest("klaw-xml"),
        ]);
        let parse_ctx = sha256_strs(&["sig.parse_ctx.v1", &parse_raw, inp.parse_ctx_ver_base]);
        let laws_set = sha256_strs(&[
            "sig.laws_set.v1",
            &parse_raw,
            &parse_ctx,
            inp.build_src_hash,
            inp.raw,
            inp.part,
            inp.context,
            inp.date,
            inp.eff_date,
            if inp.latest_mst {
                "latest_mst:1"
            } else {
                "latest_mst:0"
            },
            inp.doc,
            inp.parse_cache,
            if inp.parse_cache_readonly {
                "ro:1"
            } else {
                "ro:0"
            },
            inp.files_sha,
            inp.cache_dir,
        ]);
        let resolve = sha256_strs(&[
            "sig.resolve.v1",
            &laws_set,
            &inp.bin_sigs.full_digest("klaw-resolve"),
        ]);
        let trty_bin_sig = if inp.has_trty {
            inp.bin_sigs.sub_or_full("klaw-tables", "trty")
        } else {
            "no_trty".to_string()
        };
        let check = sha256_strs(&[
            "sig.check.v1",
            &resolve,
            inp.detc,
            if inp.has_trty { inp.trty } else { "" },
            inp.date,
            inp.eff_date,
            &inp.bin_sigs.full_digest("klaw-check"),
            &trty_bin_sig,
        ]);
        let emit_laws = if inp.no_lean {
            "disabled:no_lean".to_string()
        } else {
            let kernel_h = hash_lean_kernel_tree(inp.lean_src);
            sha256_strs(&[
                "sig.emit_laws.v1",
                &check,
                &kernel_h,
                &inp.bin_sigs.sub_or_full("klaw-emit", "laws_refs"),
            ])
        };
        let tables_subs = inp.bin_sigs.multi_subs_or_full(
            "klaw-tables",
            &[
                "tax", "equiv", "mirror", "deleg", "surch", "limit", "amend", "quorum", "hours",
            ],
        );
        let tables = sha256_strs(&[
            "sig.tables.v1",
            &laws_set,
            inp.date,
            inp.eff_date,
            if inp.no_lean { "no_lean" } else { "lean" },
            &tables_subs,
            &inp.bin_sigs.sub_or_full("klaw-num", "caps"),
        ]);
        let np_str = match inp.np_layer {
            None => "null",
            Some(true) => "true",
            Some(false) => "false",
        };
        let sem = if inp.no_sem {
            "disabled:no_sem".to_string()
        } else {
            sha256_strs(&[
                "sig.sem.v1",
                &check,
                inp.ord_deleg_sig,
                np_str,
                inp.knp_hash,
                inp.kiwi_args_json,
                inp.kb_salt_hex,
                inp.python,
                inp.ksem,
                &inp.bin_sigs.full_digest("klaw-sem"),
                &inp.bin_sigs.opt_digest("klaw-knp"),
            ])
        };
        let rec = if inp.no_sem {
            "disabled:no_sem".to_string()
        } else {
            sha256_strs(&[
                "sig.rec.v1",
                &sem,
                &inp.bin_sigs.full_digest("klaw-rec"),
                &inp.bin_sigs.sub_or_full("klaw-sem", "rec"),
            ])
        };
        let emit_chk_sig = if inp.no_lean {
            "no_lean".to_string()
        } else {
            inp.bin_sigs.sub_or_full("klaw-emit", "checks_shards")
        };
        let norm = if inp.no_sem {
            "disabled:no_sem".to_string()
        } else {
            sha256_strs(&[
                "sig.norm.v1",
                &sem,
                &rec,
                &emit_laws,
                &tables,
                if inp.no_lean { "no_lean" } else { "lean" },
                inp.group_schema,
                &inp.bin_sigs.full_digest("klaw-norm"),
                &inp.bin_sigs.sub_or_full("klaw-num", "fines"),
                &emit_chk_sig,
            ])
        };
        let lake = if inp.no_lean {
            "disabled:no_lean".to_string()
        } else {
            sha256_strs(&[
                "sig.lake.v1",
                &emit_laws,
                &tables,
                &norm,
                inp.lean_toolchain,
                &emit_chk_sig,
            ])
        };
        let store_bin_sig = if inp.store_dir.is_some() {
            inp.bin_sigs.opt_digest("klaw-store")
        } else {
            "no_store".to_string()
        };
        let store = sha256_strs(&[
            "sig.store.v1",
            &check,
            &tables,
            &norm,
            &lake,
            inp.store_dir.unwrap_or(""),
            inp.eff_date,
            &store_bin_sig,
        ]);
        StageSigs {
            parse_raw,
            parse_ctx,
            laws_set,
            resolve,
            check,
            emit_laws,
            tables,
            sem,
            rec,
            norm,
            lake,
            store,
        }
    }

    pub fn append_to_args_sig(&self, sig_v: &mut Vec<Value>) {
        for (k, v) in [
            ("parse_raw", &self.parse_raw),
            ("parse_ctx", &self.parse_ctx),
            ("laws_set", &self.laws_set),
            ("resolve", &self.resolve),
            ("check", &self.check),
            ("emit_laws", &self.emit_laws),
            ("tables", &self.tables),
            ("sem", &self.sem),
            ("rec", &self.rec),
            ("norm", &self.norm),
            ("lake", &self.lake),
            ("store", &self.store),
        ] {
            sig_v.push(Value::String(format!("stage_sig:{k}:{v}")));
        }
    }

    pub fn sig_for_stage(&self, stage: &str) -> Option<String> {
        match stage {
            "parse" => Some(self.laws_set.clone()),
            "resolve" => Some(self.resolve.clone()),
            "incremental" => Some(self.resolve.clone()),
            "check" => Some(self.check.clone()),
            "emit" => Some(self.emit_laws.clone()),
            "tables" => Some(self.tables.clone()),
            "sem" => Some(sha256_strs(&["sig.sem_plus_rec.v1", &self.sem, &self.rec])),
            "norm_checks" => Some(self.norm.clone()),
            "shards" => Some(self.lake.clone()),
            "state" => Some(self.store.clone()),
            _ => None,
        }
    }
}

pub fn hex_encode_bytes(bytes: &[u8]) -> String {
    hex_lower(bytes)
}

// ───────────────────────────────────────────────────────── 체크포인트 매니페스트 스키마

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct CkptManifest {
    schema: u32,
    #[serde(default)]
    slices: BTreeMap<String, SliceCkpt>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct SliceCkpt {
    #[serde(default)]
    input_files_sha256: BTreeMap<String, String>,
    #[serde(default)]
    input_files_meta: BTreeMap<String, FileMetaGuardSerial>,
    #[serde(default)]
    stages: BTreeMap<String, StageRecord>,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
struct FileMetaGuardSerial {
    size: u64,
    mtime_ns: u64,
    ctime_ns: u64,
    ino: u64,
}

impl From<FileMetaGuard> for FileMetaGuardSerial {
    fn from(g: FileMetaGuard) -> Self {
        Self {
            size: g.size,
            mtime_ns: g.mtime_ns,
            ctime_ns: g.ctime_ns,
            ino: g.ino,
        }
    }
}

impl From<FileMetaGuardSerial> for FileMetaGuard {
    fn from(g: FileMetaGuardSerial) -> Self {
        Self {
            size: g.size,
            mtime_ns: g.mtime_ns,
            ctime_ns: g.ctime_ns,
            ino: g.ino,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct StageRecord {
    sig: String,
    #[serde(default)]
    blobs: BTreeMap<String, String>,
    #[serde(default)]
    outputs: BTreeMap<String, String>,
    #[serde(default)]
    store_outputs: BTreeMap<String, String>,
    #[serde(default)]
    absent_outputs: Vec<String>,
    #[serde(default)]
    dir_counts: BTreeMap<String, usize>,
    #[serde(default)]
    meta: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct LawMetaSerial {
    id: String,
    sha: String,
    ctx: bool,
    n_articles: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ParseCkptMeta {
    laws: Vec<LawMetaSerial>,
    roundtrip_checked: i64,
    roundtrip_ok: i64,
    bad: Vec<String>,
    dup: Vec<String>,
    superseded: Vec<String>,
    manifest_rows: Vec<slice::LawManifestRow>,
    files_sha256: Vec<(String, String)>,
    nfuture: i64,
    expiry_targets: i64,
    expiry_unmarked: i64,
    expiry_skipped: BTreeMap<String, i64>,
    expiry_rows: Vec<Value>,
    doc_stats: BTreeMap<String, i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ResolveCkptMeta {
    junyong_idx: Vec<usize>,
    nrefs: usize,
    edges: Vec<(String, String)>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CheckCkptMeta {
    faults_n: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct EmitCkptMeta {
    emit_mods: Vec<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct TablesCkptMeta {
    tables_mods: Vec<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SemCkptMeta {
    no_sem: bool,
    gpu_sem_report: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct NormCkptMeta {
    no_sem: bool,
    norm_mods: Vec<Value>,
}

pub struct StageCkptRuntime {
    enabled: bool,
    slice_key: String,
    ckpt_root: Option<PathBuf>,
    blobs_dir: Option<PathBuf>,
    prev_slice: Option<SliceCkpt>,
    cur_input_sha: BTreeMap<String, String>,
    inputs_match: bool,
    pub skipped_stages: Vec<String>,
    skipped_set: BTreeSet<String>,
    invalidated_state_once: bool,
    new_stages: BTreeMap<String, StageRecord>,
}

impl Default for StageCkptRuntime {
    fn default() -> Self {
        Self {
            enabled: false,
            slice_key: String::new(),
            ckpt_root: None,
            blobs_dir: None,
            prev_slice: None,
            cur_input_sha: BTreeMap::new(),
            inputs_match: false,
            skipped_stages: Vec::new(),
            skipped_set: BTreeSet::new(),
            invalidated_state_once: false,
            new_stages: BTreeMap::new(),
        }
    }
}

pub fn compute_slice_key(b: &Build) -> String {
    let full = sha256_strs(&[
        "slice_key_v1",
        &b.a.raw,
        &b.a.part,
        &b.a.context,
        &b.a.doc,
        &b.a.detc,
        &b.a.trty,
    ]);
    full[..16].to_string()
}

fn manifest_path(cache_dir: &Path) -> PathBuf {
    cache_dir.join("stage_ckpt").join("manifest.json")
}

fn load_manifest_warn(cache_dir: &Path) -> Option<CkptManifest> {
    let mp = manifest_path(cache_dir);
    if !mp.exists() {
        return None;
    }
    let raw = match fs::read_to_string(&mp) {
        Ok(s) => s,
        Err(err) => {
            eprintln!(
                "[주의] stage_ckpt/manifest.json 읽기 실패 ({}): {err} — 체크포인트 없이 실행합니다",
                mp.display()
            );
            return None;
        }
    };
    match serde_json::from_str::<CkptManifest>(&raw) {
        Ok(m) if m.schema == CKPT_SCHEMA => Some(m),
        Ok(m) => {
            eprintln!(
                "[주의] stage_ckpt/manifest.json 버전 불일치 ({} != {CKPT_SCHEMA}) — 체크포인트를 갱신합니다",
                m.schema
            );
            None
        }
        Err(err) => {
            eprintln!(
                "[주의] stage_ckpt/manifest.json 손상 감지 ({}): {err} — 체크포인트 없이 재실행합니다",
                mp.display()
            );
            None
        }
    }
}

fn verify_map_files(
    base: &Path,
    expected: &BTreeMap<String, String>,
    label: &str,
) -> Result<(), String> {
    for (rel, want_sha) in expected {
        let p = base.join(rel);
        if !p.is_file() {
            return Err(format!("{label} 파일 누락: {}", p.display()));
        }
        let got_sha = sha256_file(&p.to_string_lossy())
            .map_err(|e| format!("{label} 해시 실패 ({}): {e}", p.display()))?;
        if &got_sha != want_sha {
            return Err(format!(
                "{label} 해시 불일치 ({}): expected {want_sha}, got {got_sha}",
                p.display()
            ));
        }
    }
    Ok(())
}

fn count_dir_matching(dir: &Path, ext_filter: Option<&str>) -> usize {
    let Ok(rd) = fs::read_dir(dir) else { return 0 };
    let mut n = 0usize;
    for ent in rd.flatten() {
        let p = ent.path();
        let Ok(md) = fs::symlink_metadata(&p) else {
            continue;
        };
        if !md.is_file() {
            continue;
        }
        if let Some(ext) = ext_filter {
            if p.extension().and_then(|s| s.to_str()) != Some(ext) {
                continue;
            }
        }
        n += 1;
    }
    n
}

fn check_dir_count_spec(out: &Path, spec: &str, expected: usize) -> Result<(), String> {
    let (rel_dir, ext_opt) = match spec.split_once('|') {
        Some((d, "")) => (d, None),
        Some((d, ext)) => (d, Some(ext)),
        None => (spec, None),
    };
    let dir = out.join(rel_dir);
    let actual = count_dir_matching(&dir, ext_opt);
    if actual != expected {
        return Err(format!(
            "디렉터리 파일 수 불일치 ({}): expected {expected}, got {actual}",
            dir.display()
        ));
    }
    Ok(())
}

fn verify_stage_record_artifacts(
    out: &Path,
    blobs_dir: &Path,
    store_dir: Option<&str>,
    rec: &StageRecord,
    skip_mutated_summary: bool,
    skip_mutated_coverage: bool,
) -> Result<(), String> {
    verify_map_files(blobs_dir, &rec.blobs, "ckpt blob")?;
    for (rel, want_sha) in &rec.outputs {
        if skip_mutated_summary && rel == "summary.json" {
            continue;
        }
        if skip_mutated_coverage && rel == "coverage.json" {
            continue;
        }
        let p = out.join(rel);
        if !p.is_file() {
            return Err(format!("산출물 누락: {}", p.display()));
        }
        let got_sha = sha256_file(&p.to_string_lossy())
            .map_err(|e| format!("산출물 해시 실패 ({}): {e}", p.display()))?;
        if &got_sha != want_sha {
            return Err(format!(
                "산출물 해시 불일치 ({}): expected {want_sha}, got {got_sha}",
                p.display()
            ));
        }
    }
    for rel in &rec.absent_outputs {
        let p = out.join(rel);
        if p.exists() {
            return Err(format!(
                "존재하면 안 되는 잔재 산출물 감지: {}",
                p.display()
            ));
        }
    }
    for (spec, &cnt) in &rec.dir_counts {
        check_dir_count_spec(out, spec, cnt)?;
    }
    if !rec.store_outputs.is_empty() {
        let Some(sd) = store_dir else {
            return Err("store 경로가 없는데 store_outputs 검증 요청됨".into());
        };
        verify_map_files(Path::new(sd), &rec.store_outputs, "store 산출물")?;
    }
    Ok(())
}

/// `stage_fast_unchanged` 에서 공허 통과(`INV-03`)를 막기 위한 산출물·저장소 무결성 검사.
pub fn verify_fast_unchanged_guard(b: &Build) -> bool {
    if let Some(sd) = b.a.store.as_deref() {
        let sp = Path::new(sd);
        if !sp.is_dir() || !sp.join("laws_manifest.jsonl").is_file() {
            eprintln!(
                "[주의] --store 산출물 누락 감지 ({}) — 빠른 스킵을 건너뜁니다",
                sp.display()
            );
            return false;
        }
    }
    let Some(cd) = b.cache_dir.as_deref() else {
        return true;
    };
    if !env_flag("KLAW_STAGE_CKPT", true) {
        return true;
    }
    let Some(m) = load_manifest_warn(cd) else {
        return true;
    };
    let sk = compute_slice_key(b);
    let Some(sl) = m.slices.get(&sk) else {
        return true;
    };
    let blobs_dir = cd.join("stage_ckpt").join("blobs").join(&sk);
    for (st_name, rec) in &sl.stages {
        let skip_sum = st_name == "check" && !b.a.no_sem;
        let skip_cov = st_name == "norm_checks" && !b.a.no_lean;
        if let Err(reason) = verify_stage_record_artifacts(
            &b.out,
            &blobs_dir,
            b.a.store.as_deref(),
            rec,
            skip_sum,
            skip_cov,
        ) {
            eprintln!(
                "[주의] 빠른 스킵 무결성 검증 실패 ({st_name}: {reason}) — 단계별 체크포인트 게이트로 전환합니다"
            );
            return false;
        }
    }
    true
}

pub fn init_runtime(b: &mut Build) {
    let mut rt = StageCkptRuntime::default();
    let Some(cd) = b.cache_dir.clone() else {
        b.ckpt = rt;
        return;
    };
    if !env_flag("KLAW_STAGE_CKPT", true) {
        b.ckpt = rt;
        return;
    }
    let sk = compute_slice_key(b);
    let ckpt_root = cd.join("stage_ckpt");
    let blobs_dir = ckpt_root.join("blobs").join(&sk);
    rt.enabled = true;
    rt.slice_key = sk.clone();
    rt.ckpt_root = Some(ckpt_root);
    rt.blobs_dir = Some(blobs_dir);

    let mut all_in = b.all_files();
    all_in.extend(b.detc_files.iter().cloned());
    all_in.extend(b.trty_files.iter().cloned());

    let prev_slice = if b.a.incremental && !b.prev_incomplete {
        load_manifest_warn(&cd).and_then(|mut m| m.slices.remove(&sk))
    } else {
        None
    };

    let cur_map: HashMap<String, String> = if let Some(pre) = b.cur_fsha_pre.clone() {
        let missing: Vec<String> = all_in
            .iter()
            .filter(|f| !pre.contains_key(*f))
            .cloned()
            .collect();
        let mut m = pre;
        if !missing.is_empty() {
            if let Ok(extra) = crate::sha256_many(&missing, b.effective_jobs()) {
                m.extend(extra);
            }
        }
        m
    } else if let Some(ps) = prev_slice.as_ref() {
        let prev_sha: HashMap<String, String> = ps
            .input_files_sha256
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let prev_meta: HashMap<String, FileMetaGuard> = ps
            .input_files_meta
            .iter()
            .map(|(k, v)| (k.clone(), (*v).into()))
            .collect();
        match hash_files_with_meta_guard(
            &all_in,
            &prev_sha,
            Some(&prev_meta),
            b.a.verify_input_sha,
            b.effective_jobs(),
        ) {
            Ok((m, _, _)) => m,
            Err(_) => HashMap::new(),
        }
    } else {
        crate::sha256_many(&all_in, b.effective_jobs()).unwrap_or_default()
    };

    if !cur_map.is_empty() && cur_map.len() == all_in.len() {
        b.cur_fsha_pre = Some(cur_map.clone());
        let btree_cur: BTreeMap<String, String> = cur_map.into_iter().collect();
        if let Some(ps) = prev_slice.as_ref() {
            rt.inputs_match =
                !ps.input_files_sha256.is_empty() && ps.input_files_sha256 == btree_cur;
        }
        rt.cur_input_sha = btree_cur;
    }
    rt.prev_slice = prev_slice;
    b.ckpt = rt;
}

fn parents_skipped(b: &Build, stage: &str) -> bool {
    let s = &b.ckpt.skipped_set;
    match stage {
        "parse" => b.ckpt.inputs_match,
        "resolve" => s.contains("parse"),
        "incremental" => s.contains("parse") && s.contains("resolve"),
        "check" => s.contains("resolve"),
        "emit" => s.contains("check"),
        "tables" => s.contains("parse"),
        "sem" => s.contains("check"),
        "norm_checks" => s.contains("emit") && s.contains("tables") && s.contains("sem"),
        "shards" => s.contains("emit") && s.contains("tables") && s.contains("norm_checks"),
        "state" => {
            s.contains("check")
                && s.contains("tables")
                && s.contains("norm_checks")
                && s.contains("shards")
        }
        _ => false,
    }
}

/// 단계 실행 전 체크포인트 스킵 가능 여부를 검사하고, 적중 시 `Build` 인메모리 상태를 복원한다.
pub fn try_skip_stage(b: &mut Build, stage: &str) -> R<bool> {
    if !b.ckpt.enabled || !b.a.incremental || b.prev_incomplete {
        return Ok(false);
    }
    let Some(want_sig) = b.stage_sigs.sig_for_stage(stage) else {
        return Ok(false);
    };
    if !parents_skipped(b, stage) {
        return Ok(false);
    }
    let Some(rec) = b
        .ckpt
        .prev_slice
        .as_ref()
        .and_then(|sl| sl.stages.get(stage))
        .cloned()
    else {
        return Ok(false);
    };
    if rec.sig != want_sig {
        return Ok(false);
    }
    let blobs_dir = b.ckpt.blobs_dir.as_ref().unwrap().clone();
    // check 의 summary.json 은 norm_checks 가 다시 실행될 예정이면 summary_check.json 블롭으로 복원하므로 생략 가능.
    // 하지만 no_sem 모드에서는 최종 OUT/summary.json 자체를 검증한다.
    let skip_sum = stage == "check" && !b.a.no_sem;
    let skip_cov = stage == "norm_checks" && !b.a.no_lean;
    if let Err(reason) = verify_stage_record_artifacts(
        &b.out,
        &blobs_dir,
        b.a.store.as_deref(),
        &rec,
        skip_sum,
        skip_cov,
    ) {
        eprintln!(
            "[주의] {stage} 단계 체크포인트 무결성 불일치 ({reason}) — 해당 단계부터 재실행합니다"
        );
        return Ok(false);
    }

    restore_stage_into_build(b, stage, &blobs_dir, &rec)?;
    println!("[ckpt] {stage} 단계 0초 스킵 (서명·산출물 해시 일치)");
    b.ckpt.skipped_stages.push(stage.to_string());
    b.ckpt.skipped_set.insert(stage.to_string());
    b.ckpt.new_stages.insert(stage.to_string(), rec);
    Ok(true)
}

fn restore_stage_into_build(
    b: &mut Build,
    stage: &str,
    blobs_dir: &Path,
    rec: &StageRecord,
) -> R<()> {
    match stage {
        "parse" => {
            let pm: ParseCkptMeta =
                serde_json::from_value(rec.meta.clone()).map_err(e("ckpt parse meta"))?;
            b.laws = pm
                .laws
                .into_iter()
                .map(|l| LawMeta {
                    id: l.id,
                    sha: l.sha,
                    ctx: l.ctx,
                    n_articles: l.n_articles,
                })
                .collect();
            b.roundtrip_checked = pm.roundtrip_checked;
            b.roundtrip_ok = pm.roundtrip_ok;
            b.bad = pm.bad;
            b.dup = pm.dup;
            b.superseded = pm.superseded;
            b.manifest_rows = pm.manifest_rows;
            b.files_sha256 = pm.files_sha256.into_iter().collect();
            b.nfuture = pm.nfuture;
            b.expiry_targets = pm.expiry_targets;
            b.expiry_unmarked = pm.expiry_unmarked;
            b.expiry_skipped = pm.expiry_skipped;
            b.expiry_rows = pm.expiry_rows;
            b.doc_stats = pm.doc_stats;
            b.laws_path = Some(blobs_dir.join("laws.jsonl"));
            if let Some(sd) = &b.a.store {
                let sp = Path::new(sd);
                if !sp.join("laws_manifest.jsonl").is_file() {
                    slice::write_laws_manifest(sp, b.manifest_rows.clone())?;
                }
            }
        }
        "resolve" => {
            let rm: ResolveCkptMeta =
                serde_json::from_value(rec.meta.clone()).map_err(e("ckpt resolve meta"))?;
            b.junyong_idx = rm.junyong_idx;
            b.nrefs = rm.nrefs;
            b.edges = rm.edges;
            b.resolve_dir = Some(blobs_dir.join("resolve"));
        }
        "incremental" => {
            write_bytes(
                &b.out.join("incremental.json"),
                b"{\"changed\": [], \"dirty\": []}",
            )?;
        }
        "check" => {
            let cm: CheckCkptMeta =
                serde_json::from_value(rec.meta.clone()).map_err(e("ckpt check meta"))?;
            b.faults_n = cm.faults_n;
            b.refs_checked = Some(blobs_dir.join("refs.checked.jsonl"));
        }
        "emit" => {
            let em: EmitCkptMeta =
                serde_json::from_value(rec.meta.clone()).map_err(e("ckpt emit meta"))?;
            b.mods = em.emit_mods;
        }
        "tables" => {
            let tm: TablesCkptMeta =
                serde_json::from_value(rec.meta.clone()).map_err(e("ckpt tables meta"))?;
            b.mods.extend(tm.tables_mods);
        }
        "sem" => {
            let sm: SemCkptMeta =
                serde_json::from_value(rec.meta.clone()).map_err(e("ckpt sem meta"))?;
            if !sm.no_sem {
                let rep = read_json(&blobs_dir.join("sem_coverage.json"))?;
                b.rep = Some(rep);
                b.typing_path = Some(blobs_dir.join("sem_typing.jsonl"));
                b.penalty = Some((
                    blobs_dir.join("sem_penalty_targets.jsonl"),
                    blobs_dir.join("sem_penalty_stats.json"),
                ));
                b.gpu_sem_report = sm.gpu_sem_report;
            }
        }
        "norm_checks" => {
            let nm: NormCkptMeta =
                serde_json::from_value(rec.meta.clone()).map_err(e("ckpt norm meta"))?;
            if !nm.no_sem {
                b.mods.extend(nm.norm_mods);
                let rep = read_json(&blobs_dir.join("norm_coverage.json"))?;
                b.rep = Some(rep);
            }
        }
        "shards" | "state" => {}
        _ => {}
    }
    Ok(())
}

/// 스킵되지 않고 실제 실행되는 단계 진입 직전에 선행 복원·`state.json` 무효화를 수행한다.
pub fn prepare_before_stage_exec(b: &mut Build, stage: &str) -> R<()> {
    if matches!(
        stage,
        "parse"
            | "resolve"
            | "check"
            | "emit"
            | "tables"
            | "sem"
            | "norm_checks"
            | "shards"
            | "state"
    ) && !b.ckpt.invalidated_state_once
        && stage != "state"
    {
        crate::invalidate_state_file(&b.state_path())?;
        b.ckpt.invalidated_state_once = true;
    }
    if !b.ckpt.enabled {
        return Ok(());
    }
    let Some(blobs_dir) = b.ckpt.blobs_dir.as_ref() else {
        return Ok(());
    };
    if stage == "norm_checks" && !b.a.no_sem && b.ckpt.skipped_set.contains("check") {
        let src = blobs_dir.join("summary_check.json");
        if src.is_file() {
            copy_atomic(&src, &b.out.join("summary.json"))?;
        }
    }
    if stage == "shards" && !b.a.no_sem && b.ckpt.skipped_set.contains("norm_checks") {
        let src = blobs_dir.join("norm_coverage.json");
        if src.is_file() {
            copy_atomic(&src, &b.out.join("coverage.json"))?;
        }
    }
    if stage == "state" && b.ckpt.skipped_set.contains("parse") {
        if let Some(sd) = &b.a.store {
            slice::write_laws_manifest(Path::new(sd), b.manifest_rows.clone())?;
        }
    }
    Ok(())
}

fn copy_atomic(src: &Path, dst: &Path) -> R<()> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(e("mkdir ckpt blob"))?;
    }
    let tmp = unique_tmp_path(dst);
    fs::copy(src, &tmp)
        .map_err(|x| format!("ckpt copy ({} -> {}): {x}", src.display(), tmp.display()))?;
    fs::rename(&tmp, dst).map_err(|x| {
        let _ = fs::remove_file(&tmp);
        format!("ckpt rename ({} -> {}): {x}", tmp.display(), dst.display())
    })
}

fn record_blob(
    blobs_dir: &Path,
    blobs_map: &mut BTreeMap<String, String>,
    rel: &str,
    src: &Path,
) -> R<()> {
    let dst = blobs_dir.join(rel);
    if src != dst {
        copy_atomic(src, &dst)?;
    }
    let sha = sha256_file(&dst.to_string_lossy()).map_err(e("blob sha256"))?;
    blobs_map.insert(rel.to_string(), sha);
    Ok(())
}

fn record_out_file(out: &Path, outputs_map: &mut BTreeMap<String, String>, rel: &str) -> R<()> {
    let p = out.join(rel);
    if p.is_file() {
        let sha = sha256_file(&p.to_string_lossy()).map_err(e("output sha256"))?;
        outputs_map.insert(rel.replace('\\', "/"), sha);
    }
    Ok(())
}

fn record_out_dir_files(
    out: &Path,
    outputs_map: &mut BTreeMap<String, String>,
    rel_dir: &str,
    ext_filter: Option<&str>,
    recursive: bool,
) -> R<usize> {
    let dir = out.join(rel_dir);
    if !dir.is_dir() {
        return Ok(0);
    }
    let mut count = 0usize;
    if recursive {
        let mut rels = Vec::new();
        collect_regular_files_rec(out, &dir, &mut rels);
        rels.sort();
        for r in rels {
            if let Some(ext) = ext_filter {
                if r.extension().and_then(|s| s.to_str()) != Some(ext) {
                    continue;
                }
            }
            let rel_s = r.to_string_lossy().replace('\\', "/");
            record_out_file(out, outputs_map, &rel_s)?;
            count += 1;
        }
    } else {
        let Ok(rd) = fs::read_dir(&dir) else {
            return Ok(0);
        };
        let mut ents: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        ents.sort();
        for p in ents {
            let Ok(md) = fs::symlink_metadata(&p) else {
                continue;
            };
            if !md.is_file() {
                continue;
            }
            if let Some(ext) = ext_filter {
                if p.extension().and_then(|s| s.to_str()) != Some(ext) {
                    continue;
                }
            }
            if let Ok(r) = p.strip_prefix(out) {
                let rel_s = r.to_string_lossy().replace('\\', "/");
                record_out_file(out, outputs_map, &rel_s)?;
                count += 1;
            }
        }
    }
    Ok(count)
}

/// 단계가 성공적으로 실행된 직후 산출물 해시와 중간 블롭을 기록한다.
pub fn record_stage_after_exec(b: &mut Build, stage: &str, stage_added_mods: &[Value]) -> R<()> {
    if !b.ckpt.enabled {
        return Ok(());
    }
    let Some(sig) = b.stage_sigs.sig_for_stage(stage) else {
        return Ok(());
    };
    let blobs_dir = b.ckpt.blobs_dir.as_ref().unwrap().clone();
    fs::create_dir_all(&blobs_dir).map_err(e("mkdir blobs_dir"))?;

    let mut rec = StageRecord {
        sig,
        ..Default::default()
    };

    match stage {
        "parse" => {
            if let Some(lp) = b.laws_path.as_ref() {
                record_blob(&blobs_dir, &mut rec.blobs, "laws.jsonl", lp)?;
            }
            let pm = ParseCkptMeta {
                laws: b
                    .laws
                    .iter()
                    .map(|l| LawMetaSerial {
                        id: l.id.clone(),
                        sha: l.sha.clone(),
                        ctx: l.ctx,
                        n_articles: l.n_articles,
                    })
                    .collect(),
                roundtrip_checked: b.roundtrip_checked,
                roundtrip_ok: b.roundtrip_ok,
                bad: b.bad.clone(),
                dup: b.dup.clone(),
                superseded: b.superseded.clone(),
                manifest_rows: b.manifest_rows.clone(),
                files_sha256: b
                    .files_sha256
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
                nfuture: b.nfuture,
                expiry_targets: b.expiry_targets,
                expiry_unmarked: b.expiry_unmarked,
                expiry_skipped: b.expiry_skipped.clone(),
                expiry_rows: b.expiry_rows.clone(),
                doc_stats: b.doc_stats.clone(),
            };
            rec.meta = serde_json::to_value(pm).map_err(e("parse meta to_value"))?;
        }
        "resolve" => {
            if let Some(rd) = b.resolve_dir.as_ref() {
                for f in ["refs.jsonl", "deleg.jsonl", "junyong.jsonl", "annex.jsonl"] {
                    let src = rd.join(f);
                    if src.is_file() {
                        record_blob(&blobs_dir, &mut rec.blobs, &format!("resolve/{f}"), &src)?;
                    }
                }
            }
            let rm = ResolveCkptMeta {
                junyong_idx: b.junyong_idx.clone(),
                nrefs: b.nrefs,
                edges: b.edges.clone(),
            };
            rec.meta = serde_json::to_value(rm).map_err(e("resolve meta to_value"))?;
        }
        "incremental" => {
            record_out_file(&b.out, &mut rec.outputs, "incremental.json")?;
        }
        "check" => {
            if let Some(rc) = b.refs_checked.as_ref() {
                record_blob(&blobs_dir, &mut rec.blobs, "refs.checked.jsonl", rc)?;
            }
            let sum_p = b.out.join("summary.json");
            if sum_p.is_file() {
                record_blob(&blobs_dir, &mut rec.blobs, "summary_check.json", &sum_p)?;
            }
            record_out_file(&b.out, &mut rec.outputs, "faults.jsonl")?;
            record_out_file(&b.out, &mut rec.outputs, "expiry.jsonl")?;
            record_out_file(&b.out, &mut rec.outputs, "summary.json")?;
            if !b.trty_dirs.is_empty() {
                record_out_file(&b.out, &mut rec.outputs, "treaty_cites.jsonl")?;
            } else {
                rec.absent_outputs.push("treaty_cites.jsonl".into());
            }
            rec.meta = serde_json::to_value(CheckCkptMeta {
                faults_n: b.faults_n,
            })
            .map_err(e("check meta"))?;
        }
        "emit" => {
            if !b.a.no_lean && !stage_added_mods.is_empty() {
                for f in [
                    "lean/lakefile.lean",
                    "lean/lean-toolchain",
                    "lean/KLawC/Core.lean",
                    "lean/KLawC/Theories.lean",
                ] {
                    record_out_file(&b.out, &mut rec.outputs, f)?;
                }
                record_out_dir_files(
                    &b.out,
                    &mut rec.outputs,
                    "lean/KLawC/Core",
                    Some("lean"),
                    true,
                )?;
                record_out_dir_files(
                    &b.out,
                    &mut rec.outputs,
                    "lean/KLawC/Theories",
                    Some("lean"),
                    true,
                )?;
                let n_laws = record_out_dir_files(
                    &b.out,
                    &mut rec.outputs,
                    "lean/KLawC/Laws",
                    Some("lean"),
                    false,
                )?;
                rec.dir_counts.insert("lean/KLawC/Laws|lean".into(), n_laws);
            }
            rec.meta = serde_json::to_value(EmitCkptMeta {
                emit_mods: stage_added_mods.to_vec(),
            })
            .map_err(e("emit meta"))?;
        }
        "tables" => {
            for f in [
                "brackets.jsonl",
                "equiv.jsonl",
                "caps.jsonl",
                "surcharges.jsonl",
                "amend_impact.jsonl",
                "quorum.jsonl",
                "deleg.jsonl",
                "mirrors.jsonl",
                "limitation.jsonl",
                "hours.jsonl",
            ] {
                record_out_file(&b.out, &mut rec.outputs, f)?;
            }
            if !b.a.no_lean {
                for mv in stage_added_mods {
                    if let Some(ms) = mv.as_str() {
                        let rel = format!("lean/{}.lean", ms.replace('.', "/"));
                        record_out_file(&b.out, &mut rec.outputs, &rel)?;
                    }
                }
            }
            rec.meta = serde_json::to_value(TablesCkptMeta {
                tables_mods: stage_added_mods.to_vec(),
            })
            .map_err(e("tables meta"))?;
        }
        "sem" => {
            if !b.a.no_sem {
                if let Some(rep) = b.rep.as_ref() {
                    let cov_blob = blobs_dir.join("sem_coverage.json");
                    write_bytes(&cov_blob, &indent1(rep))?;
                    let sha = sha256_file(&cov_blob.to_string_lossy()).map_err(e("sem cov sha"))?;
                    rec.blobs.insert("sem_coverage.json".into(), sha);
                }
                if let Some(tp) = b.typing_path.as_ref() {
                    record_blob(&blobs_dir, &mut rec.blobs, "sem_typing.jsonl", tp)?;
                }
                if let Some((pen, pst)) = b.penalty.as_ref() {
                    record_blob(&blobs_dir, &mut rec.blobs, "sem_penalty_targets.jsonl", pen)?;
                    record_blob(&blobs_dir, &mut rec.blobs, "sem_penalty_stats.json", pst)?;
                }
                if b.out.join("shards").is_dir() {
                    let n_sh =
                        record_out_dir_files(&b.out, &mut rec.outputs, "shards", None, false)?;
                    rec.dir_counts.insert("shards|".into(), n_sh);
                }
                if b.out.join("sem").is_dir() {
                    let n_sem = record_out_dir_files(
                        &b.out,
                        &mut rec.outputs,
                        "sem",
                        Some("jsonl"),
                        false,
                    )?;
                    rec.dir_counts.insert("sem|jsonl".into(), n_sem);
                }
            }
            rec.meta = serde_json::to_value(SemCkptMeta {
                no_sem: b.a.no_sem,
                gpu_sem_report: b.gpu_sem_report.clone(),
            })
            .map_err(e("sem meta"))?;
        }
        "norm_checks" => {
            if !b.a.no_sem {
                let cov_p = b.out.join("coverage.json");
                if cov_p.is_file() {
                    record_blob(&blobs_dir, &mut rec.blobs, "norm_coverage.json", &cov_p)?;
                }
                for f in [
                    "conflicts.jsonl",
                    "resolved.jsonl",
                    "abstained.jsonl",
                    "quantity_conflicts.jsonl",
                    "definition_conflicts.jsonl",
                    "typing.jsonl",
                    "fines.jsonl",
                    "farkas_conflicts.jsonl",
                    "conflict_groups.jsonl",
                    "penalty_targets.jsonl",
                    "summary.json",
                    "coverage.json",
                ] {
                    record_out_file(&b.out, &mut rec.outputs, f)?;
                }
                if !b.a.no_lean {
                    let sym_p = b.out.join("check_symbols.json");
                    if sym_p.is_file() {
                        record_out_file(&b.out, &mut rec.outputs, "check_symbols.json")?;
                    }
                    let pen_lean = b.out.join("lean/KLawC/PenaltyTargets.lean");
                    if pen_lean.is_file() {
                        record_out_file(
                            &b.out,
                            &mut rec.outputs,
                            "lean/KLawC/PenaltyTargets.lean",
                        )?;
                    } else {
                        rec.absent_outputs
                            .push("lean/KLawC/PenaltyTargets.lean".into());
                    }
                    if b.out.join("lean/KLawC/Checks").is_dir() {
                        let n_chk = record_out_dir_files(
                            &b.out,
                            &mut rec.outputs,
                            "lean/KLawC/Checks",
                            Some("lean"),
                            false,
                        )?;
                        rec.dir_counts
                            .insert("lean/KLawC/Checks|lean".into(), n_chk);
                    }
                }
            }
            rec.meta = serde_json::to_value(NormCkptMeta {
                no_sem: b.a.no_sem,
                norm_mods: stage_added_mods.to_vec(),
            })
            .map_err(e("norm meta"))?;
        }
        "shards" => {
            if !b.a.no_sem {
                record_out_file(&b.out, &mut rec.outputs, "coverage.json")?;
            }
            if !b.a.no_lean && b.out.join("lean/KLawC.lean").is_file() {
                record_out_file(&b.out, &mut rec.outputs, "lean/KLawC.lean")?;
                let n_sh = record_out_dir_files(
                    &b.out,
                    &mut rec.outputs,
                    "lean/KLawC/Shards",
                    Some("lean"),
                    false,
                )?;
                rec.dir_counts.insert("lean/KLawC/Shards|lean".into(), n_sh);
            }
        }
        "state" => {
            record_out_file(&b.out, &mut rec.outputs, "state.json")?;
            if let Some(sd) = b.a.store.as_deref() {
                let sp = Path::new(sd);
                if sp.is_dir() {
                    let Ok(rd) = fs::read_dir(sp) else {
                        b.ckpt.new_stages.insert(stage.to_string(), rec);
                        return Ok(());
                    };
                    let mut ents: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
                    ents.sort();
                    for p in ents {
                        if fs::symlink_metadata(&p)
                            .map(|m| m.is_file())
                            .unwrap_or(false)
                        {
                            if let Ok(rel) = p.strip_prefix(sp) {
                                let sha = sha256_file(&p.to_string_lossy())
                                    .map_err(e("store file sha"))?;
                                rec.store_outputs
                                    .insert(rel.to_string_lossy().replace('\\', "/"), sha);
                            }
                        }
                    }
                }
            }
        }
        _ => return Ok(()),
    }

    b.ckpt.new_stages.insert(stage.to_string(), rec);
    Ok(())
}

/// 빌드 성공 완료 시 `<cache>/stage_ckpt/manifest.json` 에 원자적으로 기록한다 (`INV-07`).
pub fn flush_manifest(b: &mut Build) -> R<()> {
    if !b.ckpt.enabled {
        return Ok(());
    }
    let Some(cd) = b.cache_dir.as_deref() else {
        return Ok(());
    };
    if b.rep
        .as_ref()
        .and_then(|r| r.get("errors"))
        .and_then(|e| e.as_object())
        .is_some_and(|m| !m.is_empty())
    {
        return Ok(());
    }
    let ckpt_root = cd.join("stage_ckpt");
    fs::create_dir_all(&ckpt_root).map_err(e("mkdir stage_ckpt"))?;
    let mp = ckpt_root.join("manifest.json");
    let mut manifest = load_manifest_warn(cd).unwrap_or(CkptManifest {
        schema: CKPT_SCHEMA,
        slices: BTreeMap::new(),
    });
    manifest.schema = CKPT_SCHEMA;

    let mut input_sha = b.ckpt.cur_input_sha.clone();
    if input_sha.is_empty() {
        for (k, v) in &b.files_sha256 {
            input_sha.insert(k.clone(), v.clone());
        }
    }
    let mut input_meta = BTreeMap::new();
    for k in input_sha.keys() {
        if let Some(g) = b.files_meta.get(k) {
            input_meta.insert(k.clone(), (*g).into());
        }
    }

    let slice_ckpt = SliceCkpt {
        input_files_sha256: input_sha,
        input_files_meta: input_meta,
        stages: b.ckpt.new_stages.clone(),
    };
    manifest.slices.insert(b.ckpt.slice_key.clone(), slice_ckpt);

    let body = serde_json::to_vec_pretty(&manifest).map_err(e("serialize stage_ckpt manifest"))?;
    let tmp = unique_tmp_path(&mp);
    {
        let mut f = create_new_file(&tmp)?;
        f.write_all(&body)
            .map_err(e("write stage_ckpt manifest tmp"))?;
        f.sync_all().map_err(e("sync stage_ckpt manifest tmp"))?;
    }
    fs::rename(&tmp, &mp).map_err(|x| {
        let _ = fs::remove_file(&tmp);
        format!("rename stage_ckpt manifest: {x}")
    })?;
    Ok(())
}

pub fn any_emit_tables_sem_may_skip(b: &Build) -> bool {
    if !b.ckpt.enabled || !b.a.incremental || b.prev_incomplete {
        return false;
    }
    let Some(sl) = b.ckpt.prev_slice.as_ref() else {
        return false;
    };
    for st in ["emit", "tables", "sem"] {
        if parents_skipped(b, st) {
            if let (Some(want), Some(rec)) = (b.stage_sigs.sig_for_stage(st), sl.stages.get(st)) {
                if rec.sig == want {
                    return true;
                }
            }
        }
    }
    false
}

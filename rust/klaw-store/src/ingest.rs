//! `klaw-build` 산출물 디렉터리 → Plane 1 `klaw-store` 불변 세대(`v{N}`) 적재기 (`#388` Part 2·3·4 연결).

use crate::graph::{ArtNode, EdgeInput, EdgeKind, KlawGraph, LawNode};
use crate::key::{CanonKey, Provenance12, UnitIrKey};
use crate::manifest::{
    commit_generation_full, load_current_manifest, next_generation_version, open_store_fast,
    ExtraStoreFiles, LawManifestRow, PrewrittenArtifact, StoreManifest,
};
use crate::norms_idx::NormIndexBuilder;
use crate::pack::{
    decode_provenance_auto, merge_unit_packfiles, write_unit_packfile_incremental, UnitPackReader,
};
use crate::search_idx::{HashingWriter, NormSearchIndexBuilder};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredNorm {
    pub norm_key: String,
    pub law_id: String,
    pub law_name: String,
    pub jo: u32,
    pub jo_br: u16,
    pub para: u16,
    pub item: u16,
    pub rec_kind: String,
    pub modality: String,
    pub subj: String,
    pub act: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredConflict {
    pub conflict_kind: String,
    pub grade: String,
    pub law_a: String,
    pub art_a: String,
    pub law_b: String,
    pub art_b: String,
    pub summary: String,
    pub lean_theorem: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredUnitSurface {
    pub idx: u32,
    pub law_id: String,
    pub mode_bit: u8,
    pub digest_hex: String,
    pub text: String,
}

/// `lsAbrv` 공식 법령 약칭 레코드 (`abbreviations.v{N}.json`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct StoredAbbreviation {
    pub law_id: String,
    pub bare_id: String,
    pub name: String,
    pub abrv: String,
}

pub fn load_store_abbreviations(
    store_dir: &Path,
    manifest: &StoreManifest,
) -> Result<Vec<StoredAbbreviation>, String> {
    let Some(af) = &manifest.abbreviations_file else {
        return Ok(Vec::new());
    };
    let p = store_dir.join(af);
    if !p.is_file() {
        return Ok(Vec::new());
    }
    let bytes = fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", p.display()))
}

/// 포털에서 삭제한 노드 기록 파일. 스토어 루트에 세대 파일과 분리해 둔다.
/// serve 가 삭제 시 한 줄씩 덧붙이고, ingest/merge 가 새 세대를 만들 때
/// 이 목록의 법령을 데이터에서 제외해 동기화로 되살아나지 않게 한다.
pub const TOMBSTONE_FILE: &str = "portal_tombstones.jsonl";

/// tombstone 파일에서 삭제된 law_id 집합을 읽는다. 파일이 없으면 빈 집합.
pub fn load_tombstones(store_dir: &Path) -> Result<HashSet<String>, String> {
    let mut out = HashSet::new();
    let path = store_dir.join(TOMBSTONE_FILE);
    if !path.is_file() {
        return Ok(out);
    }
    read_jsonl_for_each(&path, |v| {
        let id = val_str(v.get("law_id"));
        if !id.is_empty() {
            out.insert(id);
        }
        Ok(())
    })?;
    Ok(out)
}

/// tombstone 집합을 스토어 디렉터리에 그대로 써서 전파한다(빈 집합이면 파일 제거).
fn write_tombstones(store_dir: &Path, tombstones: &HashSet<String>) -> Result<(), String> {
    let path = store_dir.join(TOMBSTONE_FILE);
    if tombstones.is_empty() {
        if path.is_file() {
            fs::remove_file(&path).map_err(|e| e.to_string())?;
        }
        return Ok(());
    }
    let mut ids: Vec<&String> = tombstones.iter().collect();
    ids.sort();
    let mut buf = String::new();
    for id in ids {
        buf.push_str(&serde_json::json!({"law_id": id}).to_string());
        buf.push('\n');
    }
    fs::write(&path, buf).map_err(|e| e.to_string())
}

fn collect_abbreviations_from_sources(
    candidates: &[PathBuf],
    bare_to_law_id: &HashMap<String, String>,
    law_map: &BTreeMap<String, LawNode>,
) -> Result<BTreeSet<StoredAbbreviation>, String> {
    let mut set = BTreeSet::new();
    for p in candidates {
        if !p.is_file() {
            continue;
        }
        read_jsonl_for_each(p, |v| {
            let raw_lid = val_str(v.get("law_id").or_else(|| v.get("bare_id")));
            let abrv = val_str(v.get("abrv").or_else(|| v.get("kind")));
            if raw_lid.is_empty() || abrv.is_empty() {
                return Ok(());
            }
            let bare_id = raw_lid.split(':').next_back().unwrap_or(&raw_lid).to_string();
            let law_id = if law_map.contains_key(&raw_lid) {
                raw_lid.clone()
            } else if let Some(mapped) = bare_to_law_id.get(&bare_id) {
                mapped.clone()
            } else if raw_lid.contains(':') {
                raw_lid.clone()
            } else {
                format!("법률:{bare_id}")
            };
            let mut name = val_str(v.get("name"));
            if name.is_empty() {
                if let Some(ln) = law_map.get(&law_id) {
                    name = ln.name.clone();
                }
            }
            set.insert(StoredAbbreviation {
                law_id,
                bare_id,
                name,
                abrv,
            });
            Ok(())
        })?;
    }
    Ok(set)
}

fn val_str(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn val_i64(v: Option<&Value>) -> i64 {
    v.and_then(|x| x.as_i64()).unwrap_or(0)
}

fn decode_art_code(code: i64) -> (u32, u16) {
    if code <= 0 {
        return (0, 0);
    }
    let jo = (code.div_euclid(1000)) as u32;
    let br = (code.rem_euclid(1000)).min(u16::MAX as i64) as u16;
    (jo, br)
}

fn fnv1a32_nonzero(s: &str) -> u32 {
    if s.is_empty() {
        return 0;
    }
    let mut h: u32 = 0x811c_9dc5;
    for &b in s.as_bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    if h == 0 { 1 } else { h }
}

fn mod_code(m: &str) -> u8 {
    match m {
        "" => 0,
        "OBL" => 1,
        "PROH" => 2,
        "PERM" => 3,
        "NOPOWER" => 4,
        "DELEG" => 5,
        "DELEG_OBL" => 6,
        "DELEG_PERM" => 7,
        "DEF" => 8,
        "PURPOSE" => 9,
        "ENUM" => 10,
        "EXEMPT" => 11,
        "NOAPPLY" => 12,
        "APPLY" => 13,
        "FOLLOW" => 14,
        "DEEM" => 15,
        "PRESUME" => 16,
        "PENALTY" => 17,
        "SANCTION" => 18,
        "ESTABLISH" => 19,
        "EFFECTIVE" => 20,
        "EFFECT" => 21,
        "NEG" => 22,
        "DECL" => 23,
        "ITEM" => 24,
        _ => 31,
    }
}

fn fail_reason_code(r: &str) -> u8 {
    match r {
        "" => 0,
        "unknownPredicate" => 1,
        "tooLong" => 2,
        "grammar" => 3,
        "semantics" => 4,
        "itemGrammar" => 5,
        _ => 6,
    }
}

/// 표면 텍스트에서 빠른 17-비트 조사·어미 특징 마스크를 결정적으로 추출한다.
fn quick_term_mask(text: &str) -> u32 {
    const SUFS: &[&str] = &[
        "은", "는", "이", "가", "을", "를", "에", "에서", "으로", "로", "의", "와", "과",
        "나", "이나", "및", "또는",
    ];
    let mut mask = 0u32;
    for tok in text.split_whitespace() {
        let t = tok.trim_end_matches(['.', ',', ';']);
        for (bit, suf) in SUFS.iter().enumerate() {
            if t.ends_with(suf) {
                mask |= 1u32 << bit;
            }
        }
    }
    if mask == 0 && !text.is_empty() {
        mask = 1;
    }
    mask
}

fn read_jsonl_for_each(path: &Path, mut f: impl FnMut(Value) -> Result<(), String>) -> Result<(), String> {
    if !path.is_file() {
        return Ok(());
    }
    let fh = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    for ln in BufReader::new(fh).lines() {
        let ln = ln.map_err(|e| format!("{}: {e}", path.display()))?;
        let t = ln.trim();
        if t.is_empty() {
            continue;
        }
        let v: Value = serde_json::from_str(t).map_err(|e| format!("{}: {e}", path.display()))?;
        f(v)?;
    }
    Ok(())
}

fn hash_file_into(outer: &mut Sha256, label: &str, path: &Path) -> Result<(), String> {
    let mut f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let len = f.metadata().map_err(|e| e.to_string())?.len();
    let mut inner = Sha256::new();
    std::io::copy(&mut f, &mut inner).map_err(|e| format!("{}: {e}", path.display()))?;
    let digest = inner.finalize();
    outer.update(label.as_bytes());
    outer.update(b"\0");
    outer.update(len.to_le_bytes());
    outer.update(digest);
    Ok(())
}

/// `ingest_build_dir` 입력 파일들의 내용 해시(`sha256`)와 기준일(`snap_date`)을 결합해 결정적 지문을 계산한다.
fn compute_ingest_fingerprint(
    build_out: &Path,
    store_dir: &Path,
    snap_date: &str,
) -> Result<String, String> {
    let mut h = Sha256::new();
    h.update(b"KLW_INGEST_FP_V1\0");
    h.update(snap_date.as_bytes());
    h.update(b"\0");

    for (label, cands) in [
        (
            "laws_manifest",
            vec![
                build_out.join("laws_manifest.jsonl"),
                store_dir.join("laws_manifest.jsonl"),
            ],
        ),
        (
            "junyong",
            vec![
                build_out.join("junyong.jsonl"),
                build_out.join("resolve/junyong.jsonl"),
                store_dir.join("_junyong.jsonl"),
            ],
        ),
        (
            "refs",
            vec![
                build_out.join("refs.jsonl"),
                build_out.join("ok.jsonl"),
                build_out.join("resolve/refs.jsonl"),
                store_dir.join("_refs_checked.jsonl"),
            ],
        ),
        (
            "ls_abrv",
            vec![
                build_out.join("ls_abrv.jsonl"),
                store_dir.join("_ls_abrv.jsonl"),
            ],
        ),
    ] {
        if let Some(p) = cands.into_iter().find(|p| p.is_file()) {
            hash_file_into(&mut h, label, &p)?;
        }
    }

    for (label, rel) in [
        ("state", "state.json"),
        ("typing", "typing.jsonl"),
        ("conflicts", "conflicts.jsonl"),
        ("quantity_conflicts", "quantity_conflicts.jsonl"),
        ("definition_conflicts", "definition_conflicts.jsonl"),
        ("faults", "faults.jsonl"),
    ] {
        let p = build_out.join(rel);
        if p.is_file() {
            hash_file_into(&mut h, label, &p)?;
        }
    }

    // tombstone 이 바뀌면 입력이 같아도 세대를 다시 만들어 삭제·복원을 반영한다.
    let tomb_p = store_dir.join(TOMBSTONE_FILE);
    if tomb_p.is_file() {
        hash_file_into(&mut h, "tombstones", &tomb_p)?;
    }

    let shards_dir = build_out.join("shards");
    if shards_dir.is_dir() {
        let mut sfiles: Vec<PathBuf> = fs::read_dir(&shards_dir)
            .map_err(|e| e.to_string())?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("jsonl"))
            .collect();
        sfiles.sort();
        for sf in sfiles {
            let fname = sf.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if fname.starts_with("norm-")
                || fname.starts_with("qty-")
                || fname.starts_with("def-")
                || fname.starts_with("dl-")
            {
                hash_file_into(&mut h, &format!("shard:{fname}"), &sf)?;
            }
        }
    }

    let sem_dir = build_out.join("sem");
    if sem_dir.is_dir() {
        let mut sem_files: Vec<PathBuf> = fs::read_dir(&sem_dir)
            .map_err(|e| e.to_string())?
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                let is_file = e.file_type().map(|t| t.is_file()).unwrap_or(false);
                let is_jsonl = p.extension().and_then(|s| s.to_str()) == Some("jsonl");
                let not_underscore = !e.file_name().to_str().unwrap_or("").starts_with('_');
                if is_file && is_jsonl && not_underscore {
                    Some(p)
                } else {
                    None
                }
            })
            .collect();
        sem_files.sort();
        for sp in sem_files {
            let fname = sp.file_name().and_then(|s| s.to_str()).unwrap_or("");
            hash_file_into(&mut h, &format!("sem:{fname}"), &sp)?;
        }
    }

    let d = h.finalize();
    let mut s = String::with_capacity(64);
    for b in d {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    Ok(s)
}

/// `klaw-build` 산출물 디렉터리에서 법령·간선·Unit IR·프로비넌스·규범·충돌을 수집해 새 세대를 커밋한다.
pub fn ingest_build_dir(
    build_out: &Path,
    store_dir: &Path,
    snap_date_override: Option<&str>,
) -> Result<StoreManifest, String> {
    if !build_out.is_dir() {
        return Err(format!("빌드 출력 디렉터리가 없습니다: {}", build_out.display()));
    }

    let snap_date = snap_date_override
        .filter(|s| !s.trim().is_empty())
        .map(String::from)
        .unwrap_or_else(|| "2026-12-14".into());

    let tombstones = load_tombstones(store_dir)?;
    let ingest_fp = compute_ingest_fingerprint(build_out, store_dir, &snap_date)?;
    if let Ok(prev) = load_current_manifest(store_dir) {
        if prev.ingest_fingerprint.as_deref() == Some(ingest_fp.as_str())
            && prev.snap_date == snap_date
            && store_dir.join(&prev.graph_file).is_file()
            && store_dir.join(&prev.laws_manifest_file).is_file()
        {
            return Ok(prev);
        }
    }

    // 1. 법령 메타 수집: laws_manifest.jsonl 우선, 없으면 state.json + 참조/샤드에서 복원
    let mut manifest_rows: Vec<LawManifestRow> = Vec::new();
    for cand in [
        build_out.join("laws_manifest.jsonl"),
        store_dir.join("laws_manifest.jsonl"),
    ] {
        if cand.is_file() {
            read_jsonl_for_each(&cand, |v| {
                let row: LawManifestRow = serde_json::from_value(v).map_err(|e| e.to_string())?;
                manifest_rows.push(row);
                Ok(())
            })?;
            break;
        }
    }

    let mut bare_to_law_id: HashMap<String, String> = HashMap::new();
    let mut law_names: HashMap<String, String> = HashMap::new();
    let mut law_map: BTreeMap<String, LawNode> = BTreeMap::new();

    for r in &manifest_rows {
        if r.superseded || tombstones.contains(&r.law_id) {
            continue;
        }
        bare_to_law_id
            .entry(r.bare_id.clone())
            .or_insert_with(|| r.law_id.clone());
        law_map.insert(
            r.law_id.clone(),
            LawNode {
                law_id: r.law_id.clone(),
                name: r.law_id.clone(),
                kind: r.kind.clone(),
                mst: r.mst.clone(),
                effective: r.effective.clone(),
            },
        );
    }

    if law_map.is_empty() {
        let state_p = build_out.join("state.json");
        if state_p.is_file() {
            let raw = fs::read_to_string(&state_p).map_err(|e| e.to_string())?;
            let st: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            if let Some(shas) = st.get("sha256").and_then(|v| v.as_object()) {
                for (bare, sha_v) in shas {
                    let sha = val_str(Some(sha_v));
                    bare_to_law_id.insert(bare.clone(), bare.clone());
                    if tombstones.contains(bare) {
                        continue;
                    }
                    law_map.insert(
                        bare.clone(),
                        LawNode {
                            law_id: bare.clone(),
                            name: bare.clone(),
                            kind: String::new(),
                            mst: bare.clone(),
                            effective: String::new(),
                        },
                    );
                    manifest_rows.push(LawManifestRow {
                        kind: String::new(),
                        bare_id: bare.clone(),
                        law_id: bare.clone(),
                        mst: bare.clone(),
                        effective: String::new(),
                        promulgated: String::new(),
                        sha256: sha,
                        ordin_shard: None,
                        superseded: false,
                    });
                }
            }
        }
    }

    let resolve_id = |raw_id: &str, map: &HashMap<String, String>| -> String {
        map.get(raw_id).cloned().unwrap_or_else(|| raw_id.to_string())
    };

    // 2. 인용·준용 간선 및 조문 노드 수집 (SUPERIOR_TO 전 쌍 실체화 금지 준수)
    let mut junyong_keys: HashSet<(String, String, u32, u32)> = HashSet::new();
    for jp in [
        build_out.join("junyong.jsonl"),
        build_out.join("resolve/junyong.jsonl"),
        store_dir.join("_junyong.jsonl"),
    ] {
        if jp.is_file() {
            read_jsonl_for_each(&jp, |v| {
                let src = resolve_id(&val_str(v.get("src")), &bare_to_law_id);
                let dst = resolve_id(&val_str(v.get("dst")), &bare_to_law_id);
                let (sjo, _) = decode_art_code(val_i64(v.get("src_art")));
                let (djo, _) = decode_art_code(val_i64(v.get("dst_art")));
                if !src.is_empty() && !dst.is_empty() {
                    junyong_keys.insert((src, dst, sjo, djo));
                }
                Ok(())
            })?;
            break;
        }
    }

    let mut edges: Vec<EdgeInput> = Vec::new();
    let mut art_tuples: BTreeSet<(String, u32, u16)> = BTreeSet::new();

    for rp in [
        build_out.join("refs.jsonl"),
        build_out.join("ok.jsonl"),
        build_out.join("resolve/refs.jsonl"),
        store_dir.join("_refs_checked.jsonl"),
    ] {
        if rp.is_file() {
            read_jsonl_for_each(&rp, |v| {
                let raw_src = val_str(v.get("src"));
                if raw_src.is_empty() {
                    return Ok(());
                }
                let src_id = resolve_id(&raw_src, &bare_to_law_id);
                if tombstones.contains(&src_id) {
                    return Ok(());
                }
                let src_nm = val_str(v.get("src_name"));
                if !src_nm.is_empty() {
                    law_names.insert(src_id.clone(), src_nm);
                }
                let (sjo, sbr) = decode_art_code(val_i64(v.get("src_art")));
                if sjo > 0 {
                    art_tuples.insert((src_id.clone(), sjo, sbr));
                }
                let (djo, dbr) = decode_art_code(val_i64(v.get("dst_art")));
                let dst_nm = val_str(v.get("dst_name"));

                match v.get("dst") {
                    Some(Value::String(d)) if !d.is_empty() => {
                        let dst_id = resolve_id(d, &bare_to_law_id);
                        if tombstones.contains(&dst_id) {
                            return Ok(());
                        }
                        if !dst_nm.is_empty() {
                            law_names.entry(dst_id.clone()).or_insert(dst_nm);
                        }
                        if djo > 0 {
                            art_tuples.insert((dst_id.clone(), djo, dbr));
                        }
                        if src_id != dst_id {
                            let kind = if junyong_keys.contains(&(src_id.clone(), dst_id.clone(), sjo, djo))
                                || v.get("subs").is_some()
                            {
                                EdgeKind::Junyong
                            } else {
                                EdgeKind::Cite
                            };
                            edges.push(EdgeInput {
                                src_law: src_id,
                                dst_law: dst_id,
                                kind,
                                src_art_jo: sjo,
                                dst_art_jo: djo,
                                is_external: false,
                            });
                        }
                    }
                    _ => {
                        if !dst_nm.is_empty() {
                            edges.push(EdgeInput {
                                src_law: src_id,
                                dst_law: dst_nm,
                                kind: EdgeKind::Cite,
                                src_art_jo: sjo,
                                dst_art_jo: djo,
                                is_external: true,
                            });
                        }
                    }
                }
                Ok(())
            })?;
            break;
        }
    }

    // 3. 규범 샤드(shards/{norm,qty,def,dl}-*.jsonl) 및 typing.jsonl 스트리밍 직렬화 + KLWS 역색인 구축
    fs::create_dir_all(store_dir).map_err(|e| e.to_string())?;
    let prev_manifest = load_current_manifest(store_dir).ok();
    let version = match &prev_manifest {
        Some(pm) => pm.version.saturating_add(1),
        None => next_generation_version(store_dir),
    };
    let gen_prefix = format!("v{version}");

    let norms_fname = format!("norms.{gen_prefix}.jsonl");
    let norms_raw_f = File::create(store_dir.join(&norms_fname)).map_err(|e| e.to_string())?;
    let mut norms_hw = HashingWriter::new(BufWriter::with_capacity(1 << 20, norms_raw_f));
    let mut sidx_builder = NormSearchIndexBuilder::new();
    let mut nidx_builder = NormIndexBuilder::new();
    let mut norms_count = 0usize;
    let mut line_buf: Vec<u8> = Vec::with_capacity(1024);

    fn emit_norm_record(
        sn: &StoredNorm,
        line_buf: &mut Vec<u8>,
        norms_hw: &mut HashingWriter<BufWriter<File>>,
        sidx_builder: &mut NormSearchIndexBuilder,
        nidx_builder: &mut NormIndexBuilder,
        norms_count: &mut usize,
    ) -> Result<(), String> {
        line_buf.clear();
        serde_json::to_writer(&mut *line_buf, sn).map_err(|e| e.to_string())?;
        line_buf.push(b'\n');
        let off = norms_hw.bytes_written();
        let len = u32::try_from(line_buf.len()).map_err(|_| "규범 JSON 줄 > 4GiB".to_string())?;
        norms_hw.write_all(line_buf).map_err(|e| e.to_string())?;
        sidx_builder.add_norm(off, len, sn)?;
        nidx_builder.add_line(&sn.law_id, off, len)?;
        *norms_count += 1;
        Ok(())
    }

    let shards_dir = build_out.join("shards");
    if shards_dir.is_dir() {
        let mut sfiles: Vec<PathBuf> = fs::read_dir(&shards_dir)
            .map_err(|e| e.to_string())?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("jsonl"))
            .collect();
        sfiles.sort();
        for sf in sfiles {
            let fname = sf.file_name().and_then(|s| s.to_str()).unwrap_or("");
            let rec_kind = if fname.starts_with("norm-") {
                "norm"
            } else if fname.starts_with("qty-") {
                "qty"
            } else if fname.starts_with("def-") {
                "def"
            } else if fname.starts_with("dl-") {
                "dl"
            } else {
                continue;
            };
            read_jsonl_for_each(&sf, |v| {
                let raw_lid = val_str(v.get("law"));
                let law_id = resolve_id(&raw_lid, &bare_to_law_id);
                if tombstones.contains(&law_id) {
                    return Ok(());
                }
                let law_name = val_str(v.get("law_name"));
                if !law_id.is_empty() && !law_name.is_empty() {
                    law_names.insert(law_id.clone(), law_name.clone());
                }
                let (jo, jo_br) = decode_art_code(val_i64(v.get("art")));
                if jo > 0 && !law_id.is_empty() {
                    art_tuples.insert((law_id.clone(), jo, jo_br));
                }
                let para = val_i64(v.get("para")).max(0) as u16;
                let (item_no, _) = decode_art_code(val_i64(v.get("item")));
                let item = (item_no as u16).max(val_i64(v.get("item")).clamp(0, 999) as u16);
                let sent = val_i64(v.get("sent")).max(0) as u16;
                let ckey = CanonKey {
                    kind: law_map.get(&law_id).map(|l| l.kind.clone()).unwrap_or_default(),
                    law_id: law_id.clone(),
                    mst: law_map.get(&law_id).map(|l| l.mst.clone()).unwrap_or_default(),
                    part: 0,
                    jo,
                    jo_br,
                    ord: 0,
                    para,
                    item,
                    mok: 0,
                    unit: if item > 0 { 2 } else if para > 0 { 1 } else { 0 },
                    sent,
                    clause: val_i64(v.get("idx")).max(0) as u16,
                };
                let sn = StoredNorm {
                    norm_key: ckey.norm_key().hex(),
                    law_id,
                    law_name,
                    jo,
                    jo_br,
                    para,
                    item,
                    rec_kind: rec_kind.into(),
                    modality: val_str(v.get("mod")),
                    subj: val_str(v.get("subj").or_else(|| v.get("term"))),
                    act: val_str(v.get("act").or_else(|| v.get("kind"))),
                    text: val_str(v.get("text").or_else(|| v.get("body"))),
                };
                emit_norm_record(
                    &sn,
                    &mut line_buf,
                    &mut norms_hw,
                    &mut sidx_builder,
                    &mut nidx_builder,
                    &mut norms_count,
                )
            })?;
        }
    }

    let typing_p = build_out.join("typing.jsonl");
    if typing_p.is_file() {
        read_jsonl_for_each(&typing_p, |v| {
            let raw_lid = val_str(v.get("law"));
            let law_id = resolve_id(&raw_lid, &bare_to_law_id);
            if tombstones.contains(&law_id) {
                return Ok(());
            }
            let law_name = val_str(v.get("law_name"));
            if !law_id.is_empty() && !law_name.is_empty() {
                law_names.insert(law_id.clone(), law_name.clone());
            }
            let (jo, jo_br) = decode_art_code(val_i64(v.get("art")));
            let para = val_i64(v.get("para")).max(0) as u16;
            let ckey = CanonKey {
                kind: "typing".into(),
                law_id: law_id.clone(),
                mst: String::new(),
                part: 0,
                jo,
                jo_br,
                ord: 0,
                para,
                item: 0,
                mok: 0,
                unit: 0,
                sent: 0,
                clause: norms_count as u16,
            };
            let sn = StoredNorm {
                norm_key: ckey.norm_key().hex(),
                law_id,
                law_name,
                jo,
                jo_br,
                para,
                item: 0,
                rec_kind: "typing".into(),
                modality: val_str(v.get("mod")),
                subj: val_str(v.get("subj")),
                act: val_str(v.get("act")),
                text: val_str(v.get("text")),
            };
            emit_norm_record(
                &sn,
                &mut line_buf,
                &mut norms_hw,
                &mut sidx_builder,
                &mut nidx_builder,
                &mut norms_count,
            )
        })?;
    }
    let (mut norms_bw, norms_sha256) = norms_hw.finish();
    norms_bw.flush().map_err(|e| e.to_string())?;
    norms_bw
        .into_inner()
        .map_err(|e| e.error().to_string())?
        .sync_all()
        .map_err(|e| e.to_string())?;
    let norms_len = fs::metadata(store_dir.join(&norms_fname))
        .map_err(|e| e.to_string())?
        .len();
    let nidx_prewritten = nidx_builder.write_to_store(store_dir, &gen_prefix, norms_len, &norms_sha256)?;
    let sidx_prewritten = sidx_builder.write_to_store(store_dir, &gen_prefix)?;

    // 4. 충돌·결함 스트리밍 기록 (conflicts / quantity_conflicts / definition_conflicts / faults)
    let conflicts_fname = format!("conflicts.{gen_prefix}.jsonl");
    let conflicts_raw_f = File::create(store_dir.join(&conflicts_fname)).map_err(|e| e.to_string())?;
    let mut conflicts_hw = HashingWriter::new(BufWriter::with_capacity(256 * 1024, conflicts_raw_f));
    let mut conflicts_count = 0usize;
    for (ckind, fname) in [
        ("conflict", "conflicts.jsonl"),
        ("qty_conflict", "quantity_conflicts.jsonl"),
        ("def_conflict", "definition_conflicts.jsonl"),
        ("fault", "faults.jsonl"),
    ] {
        let fp = build_out.join(fname);
        if !fp.is_file() {
            continue;
        }
        read_jsonl_for_each(&fp, |v| {
            let grade = val_str(v.get("grade"));
            let lean_theorem = val_str(v.get("lean"));
            let sc = if ckind == "fault" {
                let lid = resolve_id(&val_str(v.get("law")), &bare_to_law_id);
                let dst = resolve_id(&val_str(v.get("dst")), &bare_to_law_id);
                let (jo, _) = decode_art_code(val_i64(v.get("art")));
                StoredConflict {
                    conflict_kind: val_str(v.get("kind")),
                    grade: if grade.is_empty() { "M".into() } else { grade },
                    law_a: lid,
                    art_a: if jo > 0 { format!("제{jo}조") } else { String::new() },
                    law_b: dst,
                    art_b: String::new(),
                    summary: val_str(v.get("msg")),
                    lean_theorem,
                }
            } else {
                let law_a = v
                    .get("a")
                    .and_then(|a| a.get("law"))
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                let art_a = v
                    .get("a")
                    .and_then(|a| a.get("art"))
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                let law_b = v
                    .get("b")
                    .and_then(|b| b.get("law"))
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                let art_b = v
                    .get("b")
                    .and_then(|b| b.get("art"))
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                let summary = val_str(v.get("kind").or_else(|| v.get("subj")));
                StoredConflict {
                    conflict_kind: ckind.into(),
                    grade: if grade.is_empty() { "C".into() } else { grade },
                    law_a,
                    art_a,
                    law_b,
                    art_b,
                    summary,
                    lean_theorem,
                }
            };
            if tombstones.contains(&resolve_id(&sc.law_a, &bare_to_law_id))
                || tombstones.contains(&resolve_id(&sc.law_b, &bare_to_law_id))
            {
                return Ok(());
            }
            line_buf.clear();
            serde_json::to_writer(&mut line_buf, &sc).map_err(|e| e.to_string())?;
            line_buf.push(b'\n');
            conflicts_hw.write_all(&line_buf).map_err(|e| e.to_string())?;
            conflicts_count += 1;
            Ok(())
        })?;
    }
    let (mut conf_bw, conflicts_sha256) = conflicts_hw.finish();
    conf_bw.flush().map_err(|e| e.to_string())?;
    conf_bw
        .into_inner()
        .map_err(|e| e.error().to_string())?
        .sync_all()
        .map_err(|e| e.to_string())?;

    // 5. sem/*.jsonl 에서 2-모드 Unit IR Packfile(이전 세대 압축 블록 재사용) 및 12B 프로비넌스 스트리밍 수집
    let mut prev_pack_rd = prev_manifest.as_ref().and_then(|pm| {
        match (&pm.units_pack_file, &pm.units_idx_file) {
            (Some(pf), Some(ixf)) => {
                UnitPackReader::open(&store_dir.join(pf), &store_dir.join(ixf)).ok()
            }
            _ => None,
        }
    });
    let mut reused_unit_keys: BTreeSet<(u8, [u8; 16])> = BTreeSet::new();
    let mut new_unit_payloads: BTreeMap<(u8, [u8; 16]), Vec<u8>> = BTreeMap::new();
    let mut total_units_submitted = 0usize;
    let mut prov_list: Vec<Provenance12> = Vec::new();

    let surfaces_fname = format!("unit_surfaces.{gen_prefix}.jsonl");
    let surfaces_raw_f = File::create(store_dir.join(&surfaces_fname)).map_err(|e| e.to_string())?;
    let mut surfaces_hw = HashingWriter::new(BufWriter::with_capacity(1 << 20, surfaces_raw_f));

    let sem_dir = build_out.join("sem");
    if sem_dir.is_dir() {
        let mut sem_files: Vec<PathBuf> = fs::read_dir(&sem_dir)
            .map_err(|e| e.to_string())?
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                let is_file = e.file_type().map(|t| t.is_file()).unwrap_or(false);
                let is_jsonl = p.extension().and_then(|s| s.to_str()) == Some("jsonl");
                let not_underscore = !e.file_name().to_str().unwrap_or("").starts_with('_');
                if is_file && is_jsonl && not_underscore {
                    Some(p)
                } else {
                    None
                }
            })
            .collect();
        sem_files.sort();
        for sp in sem_files {
            let mut sem_ver = String::from("v1");
            let fh = File::open(&sp).map_err(|e| e.to_string())?;
            for ln in BufReader::new(fh).lines() {
                let ln = ln.map_err(|e| e.to_string())?;
                let t = ln.trim();
                if t.is_empty() {
                    continue;
                }
                let Ok(v) = serde_json::from_str::<Value>(t) else {
                    continue;
                };
                if v.get("_meta").and_then(|b| b.as_bool()) == Some(true) {
                    if let Some(ver) = v.get("version").and_then(|x| x.as_str()) {
                        sem_ver = ver.to_string();
                    }
                    continue;
                }
                let unit_s = val_str(v.get("unit"));
                let is_item = matches!(unit_s.as_str(), "item" | "mok");
                let mode_bit = if is_item {
                    UnitIrKey::MODE_ITEM
                } else {
                    UnitIrKey::MODE_TEXT
                };
                let text = val_str(v.get("text"));
                let ukey = UnitIrKey::compute(mode_bit, &text, &sem_ver);
                let law_id = resolve_id(&val_str(v.get("law")), &bare_to_law_id);
                if tombstones.contains(&law_id) {
                    continue;
                }
                let (jo, jo_br) = decode_art_code(val_i64(v.get("art")));
                if jo > 0 && !law_id.is_empty() {
                    art_tuples.insert((law_id.clone(), jo, jo_br));
                }
                let ok = v.get("ok").and_then(|b| b.as_bool()).unwrap_or(false);
                let used_norm = v
                    .get("norm")
                    .and_then(|a| a.as_array())
                    .is_some_and(|a| !a.is_empty());
                let used_kb = v
                    .get("kb_term")
                    .and_then(|a| a.as_array())
                    .is_some_and(|a| !a.is_empty());
                let fail_code = if ok {
                    0
                } else {
                    fail_reason_code(&val_str(v.get("reason")))
                };
                let rule_s = val_str(v.get("rule"));
                let pred_id = if rule_s.is_empty() {
                    0
                } else {
                    (fnv1a32_nonzero(&rule_s) & 0x0fff) as u16
                };
                let mut m_str = val_str(v.get("mod"));
                if m_str.is_empty() {
                    if let Some(first_ir) = v
                        .get("ir")
                        .and_then(|a| a.as_array())
                        .and_then(|a| a.first())
                    {
                        m_str = val_str(first_ir.get("mod"));
                    }
                }
                let tail_tok = {
                    let tl = val_str(v.get("tail"));
                    if !tl.is_empty() {
                        tl
                    } else {
                        val_str(v.get("at"))
                    }
                };
                let tail_id = if ok { 0 } else { fnv1a32_nonzero(&tail_tok) };
                let prov = Provenance12::pack(
                    quick_term_mask(&text),
                    ok,
                    is_item,
                    used_norm,
                    used_kb,
                    fail_code,
                    pred_id,
                    mod_code(&m_str),
                    tail_id,
                );
                let idx = prov_list.len() as u32;
                prov_list.push(prov);

                let sf_row = StoredUnitSurface {
                    idx,
                    law_id,
                    mode_bit,
                    digest_hex: ukey.hex(),
                    text,
                };
                line_buf.clear();
                serde_json::to_writer(&mut line_buf, &sf_row).map_err(|e| e.to_string())?;
                line_buf.push(b'\n');
                surfaces_hw.write_all(&line_buf).map_err(|e| e.to_string())?;

                total_units_submitted += 1;
                let pair_key = (ukey.mode_bit, ukey.digest);
                if !reused_unit_keys.contains(&pair_key) && !new_unit_payloads.contains_key(&pair_key)
                {
                    if prev_pack_rd
                        .as_ref()
                        .is_some_and(|rd| rd.contains_raw(ukey.mode_bit, &ukey.digest))
                    {
                        reused_unit_keys.insert(pair_key);
                    } else {
                        new_unit_payloads.insert(pair_key, t.as_bytes().to_vec());
                    }
                }
            }
        }
    }
    let (mut surf_bw, surfaces_sha256) = surfaces_hw.finish();
    surf_bw.flush().map_err(|e| e.to_string())?;
    surf_bw
        .into_inner()
        .map_err(|e| e.error().to_string())?
        .sync_all()
        .map_err(|e| e.to_string())?;

    // 수집된 법령명 보강 및 미등록 법령 노드 보충
    for (lid, nm) in &law_names {
        if tombstones.contains(lid) {
            continue;
        }
        law_map
            .entry(lid.clone())
            .and_modify(|l| {
                if l.name == l.law_id {
                    l.name = nm.clone();
                }
            })
            .or_insert_with(|| LawNode {
                law_id: lid.clone(),
                name: nm.clone(),
                kind: String::new(),
                mst: lid.clone(),
                effective: String::new(),
            });
    }
    if manifest_rows.is_empty() {
        for l in law_map.values() {
            manifest_rows.push(LawManifestRow {
                kind: l.kind.clone(),
                bare_id: l.law_id.clone(),
                law_id: l.law_id.clone(),
                mst: l.mst.clone(),
                effective: l.effective.clone(),
                promulgated: String::new(),
                sha256: String::new(),
                ordin_shard: None,
                superseded: false,
            });
        }
    }

    manifest_rows.retain(|r| !tombstones.contains(&r.law_id));
    let mut abrv_set = collect_abbreviations_from_sources(
        &[
            build_out.join("ls_abrv.jsonl"),
            store_dir.join("_ls_abrv.jsonl"),
        ],
        &bare_to_law_id,
        &law_map,
    )?;
    abrv_set.retain(|a| !tombstones.contains(&a.law_id));
    let abrv_bytes_opt = if abrv_set.is_empty() {
        None
    } else {
        let vec_a: Vec<StoredAbbreviation> = abrv_set.into_iter().collect();
        Some(serde_json::to_vec(&vec_a).map_err(|e| e.to_string())?)
    };

    let laws_vec: Vec<LawNode> = law_map.into_values().collect();
    let temp_idx: HashMap<&str, u32> = laws_vec
        .iter()
        .enumerate()
        .map(|(i, l)| (l.law_id.as_str(), i as u32))
        .collect();
    let mut arts_vec = Vec::with_capacity(art_tuples.len());
    for (lid, jo, jo_br) in art_tuples {
        if let Some(&lidx) = temp_idx.get(lid.as_str()) {
            arts_vec.push(ArtNode {
                law_idx: lidx,
                jo,
                jo_br,
                ord: 0,
            });
        }
    }

    let graph = KlawGraph::build(&snap_date, laws_vec, arts_vec, edges);
    let pack_stats = write_unit_packfile_incremental(
        store_dir,
        &gen_prefix,
        total_units_submitted,
        &new_unit_payloads,
        prev_pack_rd.as_mut(),
        &reused_unit_keys,
    )?;

    commit_generation_full(
        store_dir,
        version,
        &graph,
        &manifest_rows,
        Some(&prov_list),
        ExtraStoreFiles {
            pack: Some(pack_stats),
            norms_prewritten: Some(PrewrittenArtifact {
                file_name: norms_fname,
                sha256: norms_sha256,
                count: norms_count,
            }),
            norms_search_idx_prewritten: Some(sidx_prewritten),
            norms_idx_prewritten: Some(PrewrittenArtifact {
                file_name: nidx_prewritten.0,
                sha256: nidx_prewritten.1,
                count: norms_count,
            }),
            conflicts_prewritten: Some(PrewrittenArtifact {
                file_name: conflicts_fname,
                sha256: conflicts_sha256,
                count: conflicts_count,
            }),
            unit_surfaces_prewritten: Some((surfaces_fname, surfaces_sha256)),
            abbreviations_bytes: abrv_bytes_opt.as_deref(),
            ingest_fingerprint: Some(ingest_fp),
            ..Default::default()
        },
    )
}

/// 여러 하위 스토어(`law`, `ordin/p00..pNN` 등)를 무재압축·스트리밍 방식으로 단일 전역 스토어 세대(`v{N}`)로 병합한다.
/// 하위 샤드에서 외부 미해석(`ext:...`)으로 남았던 인용 대상이 타 샤드 실법령에 유일하게 존재하면 내부 간선으로 자동 승격한다.
pub fn merge_sub_stores(
    sub_stores: &[PathBuf],
    out_store: &Path,
    snap_date_override: Option<&str>,
) -> Result<StoreManifest, String> {
    let valid_subs: Vec<PathBuf> = sub_stores
        .iter()
        .filter(|d| d.join("CURRENT").is_file())
        .cloned()
        .collect();
    if valid_subs.is_empty() {
        return Err("병합할 유효한 하위 스토어(CURRENT 파일 포함)가 없습니다".into());
    }
    fs::create_dir_all(out_store).map_err(|e| e.to_string())?;
    // 삭제 기록은 병합 대상 스토어에 있고, 하위 스토어에도 전파해 다음
    // ingest 세대에서도 제외되게 한다. 복원(tombstone 제거)도 같은 경로로 전파된다.
    let tombstones = load_tombstones(out_store)?;
    for sd in &valid_subs {
        write_tombstones(sd, &tombstones)?;
    }

    let mut snap_date = snap_date_override
        .filter(|s| !s.trim().is_empty())
        .map(String::from)
        .unwrap_or_default();

    let mut manifest_map: BTreeMap<(String, String, bool), LawManifestRow> = BTreeMap::new();
    let mut law_map: BTreeMap<String, LawNode> = BTreeMap::new();
    let mut art_tuples: BTreeSet<(String, u32, u16, u16)> = BTreeSet::new();
    let mut raw_edges: Vec<EdgeInput> = Vec::new();
    let mut sub_loaded: Vec<(PathBuf, StoreManifest)> = Vec::with_capacity(valid_subs.len());

    for sd in valid_subs {
        let (sm, sg) = open_store_fast(&sd)?;
        if snap_date.is_empty() && !sm.snap_date.is_empty() {
            snap_date = sm.snap_date.clone();
        }
        read_jsonl_for_each(&sd.join(&sm.laws_manifest_file), |v| {
            let row: LawManifestRow = serde_json::from_value(v).map_err(|e| e.to_string())?;
            if tombstones.contains(&row.law_id) {
                return Ok(());
            }
            manifest_map.insert((row.law_id.clone(), row.mst.clone(), row.superseded), row);
            Ok(())
        })?;

        for l in &sg.laws {
            if tombstones.contains(&l.law_id) {
                continue;
            }
            law_map
                .entry(l.law_id.clone())
                .and_modify(|cur| {
                    if cur.name == cur.law_id && l.name != l.law_id {
                        cur.name = l.name.clone();
                    }
                    if cur.kind.is_empty() && !l.kind.is_empty() {
                        cur.kind = l.kind.clone();
                    }
                    if cur.effective.is_empty() && !l.effective.is_empty() {
                        cur.effective = l.effective.clone();
                    }
                })
                .or_insert_with(|| l.clone());
        }
        for a in &sg.arts {
            if let Some(l) = sg.laws.get(a.law_idx as usize) {
                if tombstones.contains(&l.law_id) {
                    continue;
                }
                art_tuples.insert((l.law_id.clone(), a.jo, a.jo_br, a.ord));
            }
        }
        for (u_idx, src_law) in sg.laws.iter().enumerate() {
            if tombstones.contains(&src_law.law_id) {
                continue;
            }
            for (v_idx, meta) in sg.cites(u_idx as u32) {
                let vi = v_idx as usize;
                if vi < sg.laws.len() {
                    if tombstones.contains(&sg.laws[vi].law_id) {
                        continue;
                    }
                    raw_edges.push(EdgeInput {
                        src_law: src_law.law_id.clone(),
                        dst_law: sg.laws[vi].law_id.clone(),
                        kind: meta.kind,
                        src_art_jo: meta.src_art_jo,
                        dst_art_jo: meta.dst_art_jo,
                        is_external: false,
                    });
                } else {
                    let ext_nm = sg.ext_sentinels[vi - sg.laws.len()].clone();
                    raw_edges.push(EdgeInput {
                        src_law: src_law.law_id.clone(),
                        dst_law: ext_nm,
                        kind: meta.kind,
                        src_art_jo: meta.src_art_jo,
                        dst_art_jo: meta.dst_art_jo,
                        is_external: true,
                    });
                }
            }
        }
        sub_loaded.push((sd, sm));
    }

    if snap_date.is_empty() {
        snap_date = "2026-12-14".into();
    }

    // 샤드 간 외부 미해석 법령명이 전역 법령 테이블에서 유일한 이름으로 존재하면 내부 법령 ID 로 승격
    let mut name_to_unique_id: HashMap<String, Option<String>> = HashMap::new();
    for l in law_map.values() {
        name_to_unique_id
            .entry(l.name.clone())
            .and_modify(|slot| *slot = None)
            .or_insert_with(|| Some(l.law_id.clone()));
    }
    for e in &mut raw_edges {
        if e.is_external {
            if law_map.contains_key(&e.dst_law) {
                e.is_external = false;
            } else if let Some(Some(resolved_id)) = name_to_unique_id.get(&e.dst_law) {
                if resolved_id != &e.src_law {
                    e.dst_law = resolved_id.clone();
                    e.is_external = false;
                }
            }
        }
    }

    let version = next_generation_version(out_store);
    let gen_prefix = format!("v{version}");

    // 규범·충돌·프로비넌스·표면 어절 스트리밍 병합 (중복 제거 포함) + 통합 KLWS 역색인 생성
    let norms_fname = format!("norms.{gen_prefix}.jsonl");
    let mut norms_hw = HashingWriter::new(BufWriter::with_capacity(
        1 << 20,
        File::create(out_store.join(&norms_fname)).map_err(|e| e.to_string())?,
    ));
    let mut sidx_builder = NormSearchIndexBuilder::new();
    let mut nidx_builder = NormIndexBuilder::new();
    let mut seen_norms: HashSet<(String, String)> = HashSet::new();
    let mut norms_count = 0usize;
    let mut line_buf = Vec::with_capacity(1024);

    let conflicts_fname = format!("conflicts.{gen_prefix}.jsonl");
    let mut conflicts_hw = HashingWriter::new(BufWriter::with_capacity(
        256 * 1024,
        File::create(out_store.join(&conflicts_fname)).map_err(|e| e.to_string())?,
    ));
    let mut seen_conflicts: HashSet<String> = HashSet::new();
    let mut conflicts_count = 0usize;

    let surfaces_fname = format!("unit_surfaces.{gen_prefix}.jsonl");
    let mut surfaces_hw = HashingWriter::new(BufWriter::with_capacity(
        1 << 20,
        File::create(out_store.join(&surfaces_fname)).map_err(|e| e.to_string())?,
    ));
    let mut merged_prov: Vec<Provenance12> = Vec::new();
    let mut total_units_submitted = 0usize;
    let mut pack_readers: Vec<UnitPackReader> = Vec::new();

    for (sd, sm) in &sub_loaded {
        total_units_submitted += sm.total_units_count;
        if let Some(nf) = &sm.norms_file {
            let fh = File::open(sd.join(nf)).map_err(|e| e.to_string())?;
            for ln in BufReader::new(fh).lines() {
                let ln = ln.map_err(|e| e.to_string())?;
                let t = ln.trim();
                if t.is_empty() {
                    continue;
                }
                let sn: StoredNorm = serde_json::from_str(t).map_err(|e| e.to_string())?;
                if tombstones.contains(&sn.law_id) {
                    continue;
                }
                if seen_norms.insert((sn.norm_key.clone(), sn.rec_kind.clone())) {
                    line_buf.clear();
                    serde_json::to_writer(&mut line_buf, &sn).map_err(|e| e.to_string())?;
                    line_buf.push(b'\n');
                    let off = norms_hw.bytes_written();
                    let len = u32::try_from(line_buf.len()).map_err(|_| "norm > 4GiB")?;
                    norms_hw.write_all(&line_buf).map_err(|e| e.to_string())?;
                    sidx_builder.add_norm(off, len, &sn)?;
                    nidx_builder.add_line(&sn.law_id, off, len)?;
                    norms_count += 1;
                }
            }
        }
        if let Some(cf) = &sm.conflicts_file {
            let fh = File::open(sd.join(cf)).map_err(|e| e.to_string())?;
            for ln in BufReader::new(fh).lines() {
                let ln = ln.map_err(|e| e.to_string())?;
                let t = ln.trim();
                if t.is_empty() {
                    continue;
                }
                let sc: StoredConflict = serde_json::from_str(t).map_err(|e| e.to_string())?;
                if tombstones.contains(&sc.law_a) || tombstones.contains(&sc.law_b) {
                    continue;
                }
                if seen_conflicts.insert(t.to_string()) {
                    conflicts_hw.write_all(t.as_bytes()).map_err(|e| e.to_string())?;
                    conflicts_hw.write_all(b"\n").map_err(|e| e.to_string())?;
                    conflicts_count += 1;
                }
            }
        }
        if let (Some(pf), Some(uf)) = (&sm.provenance_file, &sm.unit_surfaces_file) {
            let pbytes = fs::read(sd.join(pf)).map_err(|e| e.to_string())?;
            let sub_prov = decode_provenance_auto(&pbytes)?;
            let base_idx = merged_prov.len() as u32;
            let mut surf_cnt = 0usize;
            let mut kept_cnt = 0usize;
            let fh = File::open(sd.join(uf)).map_err(|e| e.to_string())?;
            for ln in BufReader::new(fh).lines() {
                let ln = ln.map_err(|e| e.to_string())?;
                let t = ln.trim();
                if t.is_empty() {
                    continue;
                }
                let mut sf: StoredUnitSurface =
                    serde_json::from_str(t).map_err(|e| e.to_string())?;
                let prov_i = surf_cnt;
                surf_cnt += 1;
                if tombstones.contains(&sf.law_id) {
                    continue;
                }
                sf.idx = base_idx + (kept_cnt as u32);
                kept_cnt += 1;
                if let Some(prov) = sub_prov.get(prov_i) {
                    merged_prov.push(*prov);
                }
                line_buf.clear();
                serde_json::to_writer(&mut line_buf, &sf).map_err(|e| e.to_string())?;
                line_buf.push(b'\n');
                surfaces_hw.write_all(&line_buf).map_err(|e| e.to_string())?;
            }
            if surf_cnt != sub_prov.len() {
                return Err(format!(
                    "하위 스토어 {}: unit_surfaces 개수({})와 provenance 개수({})가 일치하지 않습니다",
                    sd.display(),
                    surf_cnt,
                    sub_prov.len()
                ));
            }
        }
        if let (Some(pk), Some(ix)) = (&sm.units_pack_file, &sm.units_idx_file) {
            pack_readers.push(UnitPackReader::open(&sd.join(pk), &sd.join(ix))?);
        }
    }

    let (mut nbw, norms_sha256) = norms_hw.finish();
    nbw.flush().map_err(|e| e.to_string())?;
    nbw.into_inner()
        .map_err(|e| e.error().to_string())?
        .sync_all()
        .map_err(|e| e.to_string())?;
    let norms_len = fs::metadata(out_store.join(&norms_fname))
        .map_err(|e| e.to_string())?
        .len();
    let nidx_prewritten = nidx_builder.write_to_store(out_store, &gen_prefix, norms_len, &norms_sha256)?;
    let sidx_prewritten = sidx_builder.write_to_store(out_store, &gen_prefix)?;

    let (mut cbw, conflicts_sha256) = conflicts_hw.finish();
    cbw.flush().map_err(|e| e.to_string())?;
    cbw.into_inner()
        .map_err(|e| e.error().to_string())?
        .sync_all()
        .map_err(|e| e.to_string())?;

    let (mut sbw, surfaces_sha256) = surfaces_hw.finish();
    sbw.flush().map_err(|e| e.to_string())?;
    sbw.into_inner()
        .map_err(|e| e.error().to_string())?
        .sync_all()
        .map_err(|e| e.to_string())?;

    let mut bare_to_merged_id: HashMap<String, String> = HashMap::new();
    for r in manifest_map.values() {
        if !r.superseded {
            bare_to_merged_id
                .entry(r.bare_id.clone())
                .or_insert_with(|| r.law_id.clone());
        }
    }
    let mut merged_abrvs = collect_abbreviations_from_sources(
        &[out_store.join("_ls_abrv.jsonl")],
        &bare_to_merged_id,
        &law_map,
    )?;
    for (sd, sm) in &sub_loaded {
        for mut a in load_store_abbreviations(sd, sm)? {
            if !law_map.contains_key(&a.law_id) {
                if let Some(mapped) = bare_to_merged_id.get(&a.bare_id) {
                    a.law_id = mapped.clone();
                }
            }
            merged_abrvs.insert(a);
        }
    }
    merged_abrvs.retain(|a| !tombstones.contains(&a.law_id));
    let merged_abrv_bytes = if merged_abrvs.is_empty() {
        None
    } else {
        let vec_a: Vec<StoredAbbreviation> = merged_abrvs.into_iter().collect();
        Some(serde_json::to_vec(&vec_a).map_err(|e| e.to_string())?)
    };

    let laws_vec: Vec<LawNode> = law_map.into_values().collect();
    let temp_idx: HashMap<&str, u32> = laws_vec
        .iter()
        .enumerate()
        .map(|(i, l)| (l.law_id.as_str(), i as u32))
        .collect();
    let mut arts_vec = Vec::with_capacity(art_tuples.len());
    for (lid, jo, jo_br, ord) in art_tuples {
        if let Some(&lidx) = temp_idx.get(lid.as_str()) {
            arts_vec.push(ArtNode {
                law_idx: lidx,
                jo,
                jo_br,
                ord,
            });
        }
    }
    let graph = KlawGraph::build(&snap_date, laws_vec, arts_vec, raw_edges);
    let manifest_rows: Vec<LawManifestRow> = manifest_map.into_values().collect();
    let pack_stats = merge_unit_packfiles(
        out_store,
        &gen_prefix,
        total_units_submitted,
        &mut pack_readers,
    )?;

    commit_generation_full(
        out_store,
        version,
        &graph,
        &manifest_rows,
        Some(&merged_prov),
        ExtraStoreFiles {
            pack: Some(pack_stats),
            norms_prewritten: Some(PrewrittenArtifact {
                file_name: norms_fname,
                sha256: norms_sha256,
                count: norms_count,
            }),
            norms_search_idx_prewritten: Some(sidx_prewritten),
            norms_idx_prewritten: Some(PrewrittenArtifact {
                file_name: nidx_prewritten.0,
                sha256: nidx_prewritten.1,
                count: norms_count,
            }),
            conflicts_prewritten: Some(PrewrittenArtifact {
                file_name: conflicts_fname,
                sha256: conflicts_sha256,
                count: conflicts_count,
            }),
            unit_surfaces_prewritten: Some((surfaces_fname, surfaces_sha256)),
            abbreviations_bytes: merged_abrv_bytes.as_deref(),
            ..Default::default()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incremental_ingest_skips_unchanged_build_dir_and_rebuilds_on_change() {
        let root = std::env::temp_dir().join(format!("klaw_ingest_inc_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let build_out = root.join("build_out");
        let store_dir = root.join("store");
        fs::create_dir_all(build_out.join("shards")).unwrap();
        fs::create_dir_all(build_out.join("sem")).unwrap();

        fs::write(
            build_out.join("laws_manifest.jsonl"),
            "{\"kind\":\"law\",\"bare_id\":\"001\",\"law_id\":\"law:001\",\"mst\":\"1\",\"effective\":\"20260101\",\"promulgated\":\"20250101\",\"sha256\":\"aa\",\"ordin_shard\":null,\"superseded\":false}\n",
        )
        .unwrap();
        fs::write(
            build_out.join("shards/norm-00.jsonl"),
            "{\"law\":\"law:001\",\"law_name\":\"A법\",\"art\":1000,\"para\":1,\"item\":0,\"sent\":1,\"idx\":0,\"mod\":\"OBL\",\"subj\":\"관리자\",\"act\":\"기록\",\"text\":\"기록하여야 한다.\"}\n",
        )
        .unwrap();
        fs::write(
            build_out.join("sem/00.jsonl"),
            "{\"law\":\"law:001\",\"art\":1000,\"unit\":\"text\",\"text\":\"기록하여야 한다.\",\"ok\":true,\"mod\":\"OBL\"}\n",
        )
        .unwrap();

        let m1 = ingest_build_dir(&build_out, &store_dir, Some("2026-12-14")).unwrap();
        assert_eq!(m1.version, 1);
        assert!(m1.ingest_fingerprint.is_some());

        // 동일 입력 재실행 시 세대 증가 없이 v1 그대로 fast-path 반환
        let m1_again = ingest_build_dir(&build_out, &store_dir, Some("2026-12-14")).unwrap();
        assert_eq!(m1_again.version, 1);
        assert_eq!(m1_again.ingest_fingerprint, m1.ingest_fingerprint);
        assert!(!store_dir.join("manifest.v2.json").exists());

        // 샤드 내용 변경 시 새 세대 v2 적재
        fs::write(
            build_out.join("shards/norm-00.jsonl"),
            "{\"law\":\"law:001\",\"law_name\":\"A법\",\"art\":1000,\"para\":1,\"item\":0,\"sent\":1,\"idx\":0,\"mod\":\"OBL\",\"subj\":\"관리자\",\"act\":\"보존\",\"text\":\"보존하여야 한다.\"}\n",
        )
        .unwrap();
        let m2 = ingest_build_dir(&build_out, &store_dir, Some("2026-12-14")).unwrap();
        assert_eq!(m2.version, 2);
        assert_ne!(m2.ingest_fingerprint, m1.ingest_fingerprint);

        // 세대 적재는 `law_id -> offset` 색인(`norms.v{N}.idx`)을 함께 쓴다(로드맵 N3 후속).
        let cur = load_current_manifest(&store_dir).unwrap();
        let nidx = cur
            .norms_idx_file
            .clone()
            .expect("매니페스트에 norms_idx_file 이 없다");
        let nidx_path = store_dir.join(&nidx);
        assert!(nidx_path.is_file(), "색인 파일이 쓰이지 않았다: {nidx}");
        // 매니페스트 검증이 색인 해시·길이·문서 수를 함께 본다(불일치면 열리지 않는다).
        crate::manifest::open_store_backing(&store_dir, crate::manifest::GraphBackingMode::View)
            .expect("색인을 포함한 세대가 검증을 통과하지 못했다");
        // 색인으로 연 적재기와 스캔 적재기가 같은 레코드를 준다.
        let norms_path = store_dir.join(cur.norms_file.as_ref().unwrap());
        let art = crate::norms::NormStore::open_indexed(
            &norms_path,
            Some(&nidx_path),
            cur.norms_sha256.as_deref(),
            crate::norms::NormCacheLimits::default(),
        )
        .unwrap();
        assert_eq!(
            art.index_source(),
            crate::norms::NormIndexSource::Artifact,
            "세대 색인을 쓰지 않았다: {:?}",
            art.index_note()
        );
        let scan =
            crate::norms::NormStore::open(&norms_path, crate::norms::NormCacheLimits::default())
                .unwrap();
        assert_eq!(art.total_count(), scan.total_count());
        assert_eq!(art.total_count(), cur.norms_count);
        for law in ["law:001", "law:999"] {
            assert_eq!(
                art.get_law(law).unwrap().map(|v| (*v).clone()),
                scan.get_law(law).unwrap().map(|v| (*v).clone())
            );
        }

        // 다른 세대의 색인을 갖다 붙이면 스캔으로 되돌아간다(다른 세대를 서빙하지 않는다).
        let v1_idx = store_dir.join("norms.v1.idx");
        if v1_idx.is_file() {
            let stale = crate::norms::NormStore::open_indexed(
                &norms_path,
                Some(&v1_idx),
                cur.norms_sha256.as_deref(),
                crate::norms::NormCacheLimits::default(),
            )
            .unwrap();
            assert_eq!(stale.index_source(), crate::norms::NormIndexSource::Scan);
            assert_eq!(stale.total_count(), cur.norms_count);
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn tombstone_excludes_law_from_new_generation_and_restore_reincludes() {
        let root = std::env::temp_dir().join(format!("klaw_tombstone_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let build_out = root.join("build_out");
        let store_dir = root.join("store");
        fs::create_dir_all(build_out.join("shards")).unwrap();
        fs::create_dir_all(build_out.join("sem")).unwrap();
        fs::create_dir_all(&store_dir).unwrap();
        fs::write(
            build_out.join("laws_manifest.jsonl"),
            "{\"kind\":\"law\",\"bare_id\":\"001\",\"law_id\":\"law:001\",\"mst\":\"1\",\"effective\":\"20260101\",\"promulgated\":\"20250101\",\"sha256\":\"aa\",\"ordin_shard\":null,\"superseded\":false}\n{\"kind\":\"law\",\"bare_id\":\"002\",\"law_id\":\"law:002\",\"mst\":\"2\",\"effective\":\"20260101\",\"promulgated\":\"20250101\",\"sha256\":\"bb\",\"ordin_shard\":null,\"superseded\":false}\n",
        )
        .unwrap();
        fs::write(
            build_out.join("refs.jsonl"),
            "{\"src\":\"law:002\",\"src_name\":\"B법\",\"src_art\":1000,\"dst\":\"law:001\",\"dst_name\":\"A법\",\"dst_art\":1000}\n",
        )
        .unwrap();
        fs::write(
            build_out.join("shards/norm-00.jsonl"),
            "{\"law\":\"law:001\",\"law_name\":\"A법\",\"art\":1000,\"para\":1,\"item\":0,\"sent\":1,\"idx\":0,\"mod\":\"OBL\",\"subj\":\"관리자\",\"act\":\"기록\",\"text\":\"기록하여야 한다.\"}\n{\"law\":\"law:002\",\"law_name\":\"B법\",\"art\":1000,\"para\":1,\"item\":0,\"sent\":1,\"idx\":0,\"mod\":\"OBL\",\"subj\":\"관리자\",\"act\":\"보존\",\"text\":\"보존하여야 한다.\"}\n",
        )
        .unwrap();
        fs::write(
            build_out.join("sem/00.jsonl"),
            "{\"law\":\"law:001\",\"art\":1000,\"unit\":\"text\",\"text\":\"기록하여야 한다.\",\"ok\":true,\"mod\":\"OBL\"}\n{\"law\":\"law:002\",\"art\":1000,\"unit\":\"text\",\"text\":\"보존하여야 한다.\",\"ok\":true,\"mod\":\"OBL\"}\n",
        )
        .unwrap();

        let m1 = ingest_build_dir(&build_out, &store_dir, Some("2026-12-14")).unwrap();
        assert_eq!(m1.laws_count, 2);
        assert_eq!(m1.norms_count, 2);
        assert_eq!(m1.edges_count, 1);

        // 삭제 기록을 남기면 같은 입력이어도 새 세대에서 노드·간선·규범이 빠진다.
        fs::write(
            store_dir.join(TOMBSTONE_FILE),
            "{\"law_id\":\"law:001\",\"deleted_at\":\"2026-12-18T00:00:00Z\"}\n",
        )
        .unwrap();
        let m2 = ingest_build_dir(&build_out, &store_dir, Some("2026-12-14")).unwrap();
        assert_eq!(m2.version, 2);
        assert_eq!(m2.laws_count, 1);
        assert_eq!(m2.norms_count, 1);
        assert_eq!(m2.edges_count, 0);
        let (_, graph) =
            crate::manifest::open_store_backing(&store_dir, crate::manifest::GraphBackingMode::Owned)
                .unwrap();
        assert_eq!(graph.laws_len(), 1);

        // 복원(tombstone 제거)하면 다음 세대에 다시 들어온다.
        fs::remove_file(store_dir.join(TOMBSTONE_FILE)).unwrap();
        let m3 = ingest_build_dir(&build_out, &store_dir, Some("2026-12-14")).unwrap();
        assert_eq!(m3.laws_count, 2);
        assert_eq!(m3.norms_count, 2);
        assert_eq!(m3.edges_count, 1);

        let _ = fs::remove_dir_all(&root);
    }
}

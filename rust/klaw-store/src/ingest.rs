//! `klaw-build` 산출물 디렉터리 → Plane 1 `klaw-store` 불변 세대(`v{N}`) 적재기 (`#388` Part 2·3·4 연결).

use crate::graph::{ArtNode, EdgeInput, EdgeKind, KlawGraph, LawNode};
use crate::key::{CanonKey, Provenance12, UnitIrKey};
use crate::manifest::{
    commit_generation_full, next_generation_version, ExtraStoreFiles, LawManifestRow, StoreManifest,
};
use crate::pack::write_unit_packfile;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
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
        if r.superseded {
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

    // 3. 규범 샤드(shards/{norm,qty,def,dl}-*.jsonl) 및 typing.jsonl 수집
    let mut stored_norms: Vec<StoredNorm> = Vec::new();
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
                let modality = val_str(v.get("mod"));
                let subj = val_str(v.get("subj").or_else(|| v.get("term")));
                let act = val_str(v.get("act").or_else(|| v.get("kind")));
                let text = val_str(v.get("text").or_else(|| v.get("body")));
                stored_norms.push(StoredNorm {
                    norm_key: ckey.norm_key().hex(),
                    law_id,
                    law_name,
                    jo,
                    jo_br,
                    para,
                    item,
                    rec_kind: rec_kind.into(),
                    modality,
                    subj,
                    act,
                    text,
                });
                Ok(())
            })?;
        }
    }

    let typing_p = build_out.join("typing.jsonl");
    if typing_p.is_file() {
        read_jsonl_for_each(&typing_p, |v| {
            let raw_lid = val_str(v.get("law"));
            let law_id = resolve_id(&raw_lid, &bare_to_law_id);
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
                clause: stored_norms.len() as u16,
            };
            stored_norms.push(StoredNorm {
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
            });
            Ok(())
        })?;
    }

    // 4. 충돌·결함 수집 (conflicts / quantity_conflicts / definition_conflicts / faults)
    let mut stored_conflicts: Vec<StoredConflict> = Vec::new();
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
            if ckind == "fault" {
                let lid = resolve_id(&val_str(v.get("law")), &bare_to_law_id);
                let dst = resolve_id(&val_str(v.get("dst")), &bare_to_law_id);
                let (jo, _) = decode_art_code(val_i64(v.get("art")));
                stored_conflicts.push(StoredConflict {
                    conflict_kind: val_str(v.get("kind")),
                    grade: if grade.is_empty() { "M".into() } else { grade },
                    law_a: lid,
                    art_a: if jo > 0 { format!("제{jo}조") } else { String::new() },
                    law_b: dst,
                    art_b: String::new(),
                    summary: val_str(v.get("msg")),
                    lean_theorem,
                });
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
                stored_conflicts.push(StoredConflict {
                    conflict_kind: ckind.into(),
                    grade: if grade.is_empty() { "C".into() } else { grade },
                    law_a,
                    art_a,
                    law_b,
                    art_b,
                    summary,
                    lean_theorem,
                });
            }
            Ok(())
        })?;
    }

    // 5. sem/*.jsonl 에서 2-모드 Unit IR Packfile 및 12B 프로비넌스 수집
    let mut unit_payloads: Vec<(u8, [u8; 16], Vec<u8>)> = Vec::new();
    let mut prov_list: Vec<Provenance12> = Vec::new();
    let mut unit_surfaces: Vec<StoredUnitSurface> = Vec::new();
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
                unit_surfaces.push(StoredUnitSurface {
                    idx,
                    law_id,
                    mode_bit,
                    digest_hex: ukey.hex(),
                    text,
                });
                unit_payloads.push((ukey.mode_bit, ukey.digest, t.as_bytes().to_vec()));
            }
        }
    }

    // 수집된 법령명 보강 및 미등록 법령 노드 보충
    for (lid, nm) in &law_names {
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
    let version = next_generation_version(store_dir);
    let gen_prefix = format!("v{version}");
    let pack_stats = write_unit_packfile(
        store_dir,
        &gen_prefix,
        unit_payloads
            .iter()
            .map(|(m, d, p)| (*m, *d, p.as_slice())),
    )?;

    let mut norms_jsonl = Vec::new();
    for n in &stored_norms {
        serde_json::to_writer(&mut norms_jsonl, n).map_err(|e| e.to_string())?;
        norms_jsonl.push(b'\n');
    }
    let mut conflicts_jsonl = Vec::new();
    for c in &stored_conflicts {
        serde_json::to_writer(&mut conflicts_jsonl, c).map_err(|e| e.to_string())?;
        conflicts_jsonl.push(b'\n');
    }
    let mut surfaces_jsonl = Vec::new();
    for u in &unit_surfaces {
        serde_json::to_writer(&mut surfaces_jsonl, u).map_err(|e| e.to_string())?;
        surfaces_jsonl.push(b'\n');
    }

    commit_generation_full(
        store_dir,
        version,
        &graph,
        &manifest_rows,
        Some(&prov_list),
        ExtraStoreFiles {
            pack: Some(pack_stats),
            norms_bytes: Some((stored_norms.len(), &norms_jsonl)),
            conflicts_bytes: Some((stored_conflicts.len(), &conflicts_jsonl)),
            unit_surfaces_bytes: Some(&surfaces_jsonl),
        },
    )
}

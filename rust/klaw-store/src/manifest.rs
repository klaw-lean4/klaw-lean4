//! 불변 세대 `manifest.v{N}.json` → `fsync` → `CURRENT.tmp` → `rename` 원자 교체 및 `verify` (`#388` 6절 계약 1, 4).

use crate::graph::KlawGraph;
use crate::key::Provenance12;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

/// `laws_manifest.jsonl` 1행 계약 (`#388` 6절 계약 1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LawManifestRow {
    pub kind: String,
    pub bare_id: String,
    pub law_id: String,
    pub mst: String,
    pub effective: String,
    pub promulgated: String,
    pub sha256: String,
    pub ordin_shard: Option<String>,
    pub superseded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreManifest {
    pub version: u64,
    pub snap_date: String,
    pub laws_count: usize,
    pub edges_count: usize,
    pub ext_sentinels_count: usize,
    pub graph_file: String,
    pub graph_sha256: String,
    pub laws_manifest_file: String,
    pub laws_manifest_sha256: String,
    pub provenance_file: Option<String>,
    pub provenance_sha256: Option<String>,
}

fn sha256_bytes(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    let d = h.finalize();
    let mut s = String::with_capacity(64);
    for b in d {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn write_fsync(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    let mut f = File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    f.write_all(data).map_err(|e| format!("{}: {e}", path.display()))?;
    f.sync_all().map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(())
}

/// 새 세대(`v{N}`)를 불변 파일로 기록한 뒤 `CURRENT`를 원자적으로 교체한다.
pub fn commit_generation(
    store_dir: &Path,
    version: u64,
    graph: &KlawGraph,
    laws_manifest: &[LawManifestRow],
    provenance: Option<&[Provenance12]>,
) -> Result<StoreManifest, String> {
    fs::create_dir_all(store_dir).map_err(|e| e.to_string())?;
    let gen_prefix = format!("v{version}");

    let graph_file = format!("klaw.{gen_prefix}.graph");
    let graph_bytes = graph.to_bytes();
    let graph_sha256 = sha256_bytes(&graph_bytes);
    write_fsync(&store_dir.join(&graph_file), &graph_bytes)?;

    let laws_manifest_file = format!("laws_manifest.{gen_prefix}.jsonl");
    let mut lm_buf = String::new();
    for row in laws_manifest {
        lm_buf.push_str(&serde_json::to_string(row).map_err(|e| e.to_string())?);
        lm_buf.push('\n');
    }
    let laws_manifest_sha256 = sha256_bytes(lm_buf.as_bytes());
    write_fsync(&store_dir.join(&laws_manifest_file), lm_buf.as_bytes())?;

    let (provenance_file, provenance_sha256) = if let Some(prov) = provenance {
        let pf = format!("provenance.{gen_prefix}.json");
        let pbytes = serde_json::to_vec(prov).map_err(|e| e.to_string())?;
        let psha = sha256_bytes(&pbytes);
        write_fsync(&store_dir.join(&pf), &pbytes)?;
        (Some(pf), Some(psha))
    } else {
        (None, None)
    };

    let manifest = StoreManifest {
        version,
        snap_date: graph.snap_date.clone(),
        laws_count: graph.laws.len(),
        edges_count: graph.edge_count(),
        ext_sentinels_count: graph.ext_sentinels.len(),
        graph_file,
        graph_sha256,
        laws_manifest_file,
        laws_manifest_sha256,
        provenance_file,
        provenance_sha256,
    };

    let manifest_name = format!("manifest.{gen_prefix}.json");
    let manifest_bytes = serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?;
    write_fsync(&store_dir.join(&manifest_name), &manifest_bytes)?;

    // CURRENT.tmp -> fsync -> rename(CURRENT) -> 부모 디렉터리 fsync 원자 교체
    let cur_tmp = store_dir.join("CURRENT.tmp");
    write_fsync(&cur_tmp, format!("{manifest_name}\n").as_bytes())?;
    fs::rename(&cur_tmp, store_dir.join("CURRENT")).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    if let Ok(dir_fh) = fs::File::open(store_dir) {
        let _ = dir_fh.sync_all();
    }
    Ok(manifest)
}

pub fn load_current_manifest(store_dir: &Path) -> Result<StoreManifest, String> {
    let cur_name = fs::read_to_string(store_dir.join("CURRENT"))
        .map_err(|e| format!("CURRENT 읽기 실패: {e}"))?;
    let cur_name = cur_name.trim();
    let bytes = fs::read(store_dir.join(cur_name))
        .map_err(|e| format!("{cur_name} 읽기 실패: {e}"))?;
    serde_json::from_slice(&bytes).map_err(|e| format!("{cur_name} 파싱 실패: {e}"))
}

/// 현재 세대의 매니페스트·그래프·법령 매니페스트·프로비넌스 SHA-256 및 역직렬화 무결성을 검증한다.
pub fn verify_store(store_dir: &Path) -> Result<(StoreManifest, KlawGraph), String> {
    let m = load_current_manifest(store_dir)?;

    let gbytes = fs::read(store_dir.join(&m.graph_file))
        .map_err(|e| format!("{} 읽기 실패: {e}", m.graph_file))?;
    let gsha = sha256_bytes(&gbytes);
    if gsha != m.graph_sha256 {
        return Err(format!("graph SHA-256 불일치: expected {}, got {}", m.graph_sha256, gsha));
    }
    let graph = KlawGraph::from_bytes(&gbytes)?;
    if graph.laws.len() != m.laws_count
        || graph.edge_count() != m.edges_count
        || graph.ext_sentinels.len() != m.ext_sentinels_count
    {
        return Err("graph 노드/간선/센티넬 수가 매니페스트와 불일치".into());
    }

    let lmbytes = fs::read(store_dir.join(&m.laws_manifest_file))
        .map_err(|e| format!("{} 읽기 실패: {e}", m.laws_manifest_file))?;
    let lmsha = sha256_bytes(&lmbytes);
    if lmsha != m.laws_manifest_sha256 {
        return Err(format!(
            "laws_manifest SHA-256 불일치: expected {}, got {}",
            m.laws_manifest_sha256, lmsha
        ));
    }

    match (&m.provenance_file, &m.provenance_sha256) {
        (Some(pf), Some(psha_exp)) => {
            let pbytes = fs::read(store_dir.join(pf)).map_err(|e| format!("{pf} 읽기 실패: {e}"))?;
            let psha = sha256_bytes(&pbytes);
            if &psha != psha_exp {
                return Err(format!("provenance SHA-256 불일치: expected {psha_exp}, got {psha}"));
            }
        }
        (None, None) => {}
        _ => return Err("매니페스트 provenance_file 과 provenance_sha256 비대칭".into()),
    }
    Ok((m, graph))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{EdgeInput, EdgeKind, LawNode};

    #[test]
    fn commit_generation_and_verify_detects_corruption() {
        let dir = std::env::temp_dir().join(format!("klaw_store_m_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let laws = vec![LawNode {
            law_id: "법률:001".into(),
            name: "시험법".into(),
            kind: "법률".into(),
            mst: "100".into(),
            effective: "20260101".into(),
        }];
        let edges = vec![EdgeInput {
            src_law: "법률:001".into(),
            dst_law: "외부법".into(),
            kind: EdgeKind::Cite,
            src_art_jo: 1,
            dst_art_jo: 0,
            is_external: true,
        }];
        let g = KlawGraph::build("2026-12-14", laws, vec![], edges);
        let rows = vec![LawManifestRow {
            kind: "법률".into(),
            bare_id: "001".into(),
            law_id: "법률:001".into(),
            mst: "법률:100".into(),
            effective: "20260101".into(),
            promulgated: "20251201".into(),
            sha256: "abc".into(),
            ordin_shard: None,
            superseded: false,
        }];
        let prov = vec![Provenance12::pack(0x3, true, false, false, false, 0, 1, 1, 0)];

        let m = commit_generation(&dir, 1, &g, &rows, Some(&prov)).unwrap();
        let (vm, vg) = verify_store(&dir).unwrap();
        assert_eq!(vm, m);
        assert_eq!(vg, g);

        // 파일 변조 시 verify 실패해야 한다
        let mut corrupt = fs::read(dir.join(&m.graph_file)).unwrap();
        corrupt[0] ^= 0xff;
        fs::write(dir.join(&m.graph_file), corrupt).unwrap();
        assert!(verify_store(&dir).is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}

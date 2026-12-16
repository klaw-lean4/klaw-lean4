//! 불변 세대 `manifest.v{N}.json` → `fsync` → `CURRENT.{pid}.tmp` → `rename(CURRENT)` 원자 교체 및 `verify` (`#388` 6절 계약 1, 4).

use crate::graph::{GraphStore, KlawGraph, KlawGraphView};
use crate::key::Provenance12;
use crate::norms_idx::NormIndex;
use crate::pack::{decode_provenance_auto, encode_provenance_bin, PackBuildStats, UnitPackReader};
use crate::search_idx::NormSearchIndexReader;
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
    #[serde(default)]
    pub arts_count: usize,
    pub edges_count: usize,
    pub ext_sentinels_count: usize,
    pub graph_file: String,
    pub graph_sha256: String,
    pub laws_manifest_file: String,
    pub laws_manifest_sha256: String,
    pub provenance_file: Option<String>,
    pub provenance_sha256: Option<String>,
    #[serde(default)]
    pub units_pack_file: Option<String>,
    #[serde(default)]
    pub units_pack_sha256: Option<String>,
    #[serde(default)]
    pub units_idx_file: Option<String>,
    #[serde(default)]
    pub units_idx_sha256: Option<String>,
    #[serde(default)]
    pub total_units_count: usize,
    #[serde(default)]
    pub unique_units_count: usize,
    #[serde(default)]
    pub norms_file: Option<String>,
    #[serde(default)]
    pub norms_sha256: Option<String>,
    #[serde(default)]
    pub norms_count: usize,
    #[serde(default)]
    pub norms_search_idx_file: Option<String>,
    #[serde(default)]
    pub norms_search_idx_sha256: Option<String>,
    /// 규범 세대 파일의 `law_id -> offset` 색인(`norms.v{N}.idx`, 로드맵 N3 후속).
    /// 없는 세대(구 세대·역색인 없음)는 지연 적재기가 기존 스캔으로 되돌아간다.
    #[serde(default)]
    pub norms_idx_file: Option<String>,
    #[serde(default)]
    pub norms_idx_sha256: Option<String>,
    #[serde(default)]
    pub conflicts_file: Option<String>,
    #[serde(default)]
    pub conflicts_sha256: Option<String>,
    #[serde(default)]
    pub conflicts_count: usize,
    #[serde(default)]
    pub unit_surfaces_file: Option<String>,
    #[serde(default)]
    pub unit_surfaces_sha256: Option<String>,
    #[serde(default)]
    pub abbreviations_file: Option<String>,
    #[serde(default)]
    pub abbreviations_sha256: Option<String>,
    #[serde(default)]
    pub ingest_fingerprint: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PrewrittenArtifact {
    pub file_name: String,
    pub sha256: String,
    pub count: usize,
}

#[derive(Default)]
pub struct ExtraStoreFiles<'a> {
    pub pack: Option<PackBuildStats>,
    pub norms_bytes: Option<(usize, &'a [u8])>,
    pub norms_prewritten: Option<PrewrittenArtifact>,
    pub norms_search_idx_prewritten: Option<(String, String)>,
    pub norms_idx_prewritten: Option<PrewrittenArtifact>,
    pub conflicts_bytes: Option<(usize, &'a [u8])>,
    pub conflicts_prewritten: Option<PrewrittenArtifact>,
    pub unit_surfaces_bytes: Option<&'a [u8]>,
    pub unit_surfaces_prewritten: Option<(String, String)>,
    pub abbreviations_bytes: Option<&'a [u8]>,
    pub ingest_fingerprint: Option<String>,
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

fn sha256_file_streaming(path: &Path) -> Result<String, String> {
    let mut f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut h = Sha256::new();
    std::io::copy(&mut f, &mut h).map_err(|e| format!("{}: {e}", path.display()))?;
    let d = h.finalize();
    let mut s = String::with_capacity(64);
    for b in d {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    Ok(s)
}

fn write_fsync(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    let mut f = File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if let Err(e) = f.write_all(data).and_then(|_| f.sync_all()) {
        let _ = fs::remove_file(path);
        return Err(format!("{}: {e}", path.display()));
    }
    Ok(())
}

pub fn next_generation_version(store_dir: &Path) -> u64 {
    if let Ok(m) = load_current_manifest(store_dir) {
        return m.version.saturating_add(1);
    }
    let mut max_v = 0u64;
    if let Ok(rd) = fs::read_dir(store_dir) {
        for ent in rd.flatten() {
            let nm = ent.file_name().to_string_lossy().into_owned();
            if let Some(rest) = nm.strip_prefix("manifest.v").and_then(|s| s.strip_suffix(".json")) {
                if let Ok(v) = rest.parse::<u64>() {
                    max_v = max_v.max(v);
                }
            }
        }
    }
    max_v + 1
}

/// 새 세대(`v{N}`)를 불변 파일로 기록한 뒤 `CURRENT`를 원자적으로 교체한다.
pub fn commit_generation(
    store_dir: &Path,
    version: u64,
    graph: &KlawGraph,
    laws_manifest: &[LawManifestRow],
    provenance: Option<&[Provenance12]>,
) -> Result<StoreManifest, String> {
    commit_generation_full(
        store_dir,
        version,
        graph,
        laws_manifest,
        provenance,
        ExtraStoreFiles::default(),
    )
}

/// Unit IR Packfile·규범·충돌·표면어절 보조 파일을 포함한 전체 세대(`v{N}`) 원자 커밋.
pub fn commit_generation_full(
    store_dir: &Path,
    version: u64,
    graph: &KlawGraph,
    laws_manifest: &[LawManifestRow],
    provenance: Option<&[Provenance12]>,
    extra: ExtraStoreFiles<'_>,
) -> Result<StoreManifest, String> {
    fs::create_dir_all(store_dir).map_err(|e| e.to_string())?;
    let gen_prefix = format!("v{version}");

    let graph_file = format!("klaw.{gen_prefix}.graph");
    let graph_bytes = graph.to_bytes();
    let graph_sha256 = sha256_bytes(&graph_bytes);
    write_fsync(&store_dir.join(&graph_file), &graph_bytes)?;

    let laws_manifest_file = format!("laws_manifest.{gen_prefix}.jsonl");
    let mut lm_buf = Vec::new();
    for row in laws_manifest {
        serde_json::to_writer(&mut lm_buf, row).map_err(|e| e.to_string())?;
        lm_buf.push(b'\n');
    }
    let laws_manifest_sha256 = sha256_bytes(&lm_buf);
    write_fsync(&store_dir.join(&laws_manifest_file), &lm_buf)?;

    let (provenance_file, provenance_sha256) = if let Some(prov) = provenance {
        let pf = format!("provenance.{gen_prefix}.bin");
        let pbytes = encode_provenance_bin(prov)?;
        let psha = sha256_bytes(&pbytes);
        write_fsync(&store_dir.join(&pf), &pbytes)?;
        (Some(pf), Some(psha))
    } else {
        (None, None)
    };

    let (
        units_pack_file,
        units_pack_sha256,
        units_idx_file,
        units_idx_sha256,
        total_units_count,
        unique_units_count,
    ) = match extra.pack {
        Some(ps) => (
            Some(ps.pack_file),
            Some(ps.pack_sha256),
            Some(ps.idx_file),
            Some(ps.idx_sha256),
            ps.total_submitted,
            ps.unique_stored,
        ),
        None => (None, None, None, None, 0, 0),
    };

    let (norms_file, norms_sha256, norms_count) = if let Some(pw) = extra.norms_prewritten {
        (Some(pw.file_name), Some(pw.sha256), pw.count)
    } else if let Some((cnt, bytes)) = extra.norms_bytes {
        let nf = format!("norms.{gen_prefix}.jsonl");
        let nsha = sha256_bytes(bytes);
        write_fsync(&store_dir.join(&nf), bytes)?;
        (Some(nf), Some(nsha), cnt)
    } else {
        (None, None, 0)
    };

    let (norms_search_idx_file, norms_search_idx_sha256) = match extra.norms_search_idx_prewritten {
        Some((f, sha)) => (Some(f), Some(sha)),
        None => (None, None),
    };

    let (norms_idx_file, norms_idx_sha256) = match extra.norms_idx_prewritten {
        Some(pw) => (Some(pw.file_name), Some(pw.sha256)),
        None => (None, None),
    };

    let (conflicts_file, conflicts_sha256, conflicts_count) =
        if let Some(pw) = extra.conflicts_prewritten {
            (Some(pw.file_name), Some(pw.sha256), pw.count)
        } else if let Some((cnt, bytes)) = extra.conflicts_bytes {
            let cf = format!("conflicts.{gen_prefix}.jsonl");
            let csha = sha256_bytes(bytes);
            write_fsync(&store_dir.join(&cf), bytes)?;
            (Some(cf), Some(csha), cnt)
        } else {
            (None, None, 0)
        };

    let (unit_surfaces_file, unit_surfaces_sha256) =
        if let Some((uf, usha)) = extra.unit_surfaces_prewritten {
            (Some(uf), Some(usha))
        } else if let Some(bytes) = extra.unit_surfaces_bytes {
            let uf = format!("unit_surfaces.{gen_prefix}.jsonl");
            let usha = sha256_bytes(bytes);
            write_fsync(&store_dir.join(&uf), bytes)?;
            (Some(uf), Some(usha))
        } else {
            (None, None)
        };

    let (abbreviations_file, abbreviations_sha256) = match extra.abbreviations_bytes {
        Some(bytes) => {
            let af = format!("abbreviations.{gen_prefix}.json");
            let asha = sha256_bytes(bytes);
            write_fsync(&store_dir.join(&af), bytes)?;
            (Some(af), Some(asha))
        }
        None => (None, None),
    };

    let manifest = StoreManifest {
        version,
        snap_date: graph.snap_date.clone(),
        laws_count: graph.laws.len(),
        arts_count: graph.arts.len(),
        edges_count: graph.edge_count(),
        ext_sentinels_count: graph.ext_sentinels.len(),
        graph_file,
        graph_sha256,
        laws_manifest_file,
        laws_manifest_sha256,
        provenance_file,
        provenance_sha256,
        units_pack_file,
        units_pack_sha256,
        units_idx_file,
        units_idx_sha256,
        total_units_count,
        unique_units_count,
        norms_file,
        norms_sha256,
        norms_count,
        norms_search_idx_file,
        norms_search_idx_sha256,
        norms_idx_file,
        norms_idx_sha256,
        conflicts_file,
        conflicts_sha256,
        conflicts_count,
        unit_surfaces_file,
        unit_surfaces_sha256,
        abbreviations_file,
        abbreviations_sha256,
        ingest_fingerprint: extra.ingest_fingerprint,
    };

    let manifest_name = format!("manifest.{gen_prefix}.json");
    let manifest_bytes = serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?;
    write_fsync(&store_dir.join(&manifest_name), &manifest_bytes)?;

    // CURRENT.{pid}.tmp -> fsync -> rename(CURRENT) -> 부모 디렉터리 fsync 원자 교체
    let cur_tmp = store_dir.join(format!("CURRENT.{}.tmp", std::process::id()));
    let cur_dst = store_dir.join("CURRENT");
    write_fsync(&cur_tmp, format!("{manifest_name}\n").as_bytes())?;
    if let Err(e) = fs::rename(&cur_tmp, &cur_dst) {
        let _ = fs::remove_file(&cur_tmp);
        return Err(format!("CURRENT 교체 실패: {e}"));
    }
    #[cfg(unix)]
    if let Ok(dir_fh) = fs::File::open(store_dir) {
        let _ = dir_fh.sync_all();
    }
    Ok(manifest)
}

fn validate_rel_filename(name: &str) -> Result<(), String> {
    if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains("..") {
        return Err(format!("허용되지 않는 매니페스트 상대 파일명: {name}"));
    }
    Ok(())
}

pub fn load_current_manifest(store_dir: &Path) -> Result<StoreManifest, String> {
    let cur_name = fs::read_to_string(store_dir.join("CURRENT"))
        .map_err(|e| format!("CURRENT 읽기 실패: {e}"))?;
    let cur_name = cur_name.trim();
    validate_rel_filename(cur_name)?;
    let bytes = fs::read(store_dir.join(cur_name))
        .map_err(|e| format!("{cur_name} 읽기 실패: {e}"))?;
    serde_json::from_slice(&bytes).map_err(|e| format!("{cur_name} 파싱 실패: {e}"))
}

pub fn load_generation_manifest(store_dir: &Path, version: u64) -> Result<StoreManifest, String> {
    let name = format!("manifest.v{version}.json");
    let bytes = fs::read(store_dir.join(&name)).map_err(|e| format!("{name} 읽기 실패: {e}"))?;
    serde_json::from_slice(&bytes).map_err(|e| format!("{name} 파싱 실패: {e}"))
}

fn check_optional_pair(
    store_dir: &Path,
    label: &str,
    file_opt: &Option<String>,
    sha_opt: &Option<String>,
) -> Result<Option<String>, String> {
    match (file_opt, sha_opt) {
        (Some(f), Some(exp)) => {
            validate_rel_filename(f)?;
            let got = sha256_file_streaming(&store_dir.join(f))?;
            if &got != exp {
                return Err(format!("{label} SHA-256 불일치: expected {exp}, got {got}"));
            }
            Ok(Some(f.clone()))
        }
        (None, None) => Ok(None),
        _ => Err(format!("매니페스트 {label} 파일명·해시 비대칭")),
    }
}

/// 단발 질의 CLI(`kq`)용 빠른 스토어 열기: `CURRENT` 매니페스트·파일 존재성·`klaw.graph` 구조 불변식을
/// `< 5 ms` 안에 검증하고, 수백 MiB 보조 파일의 전체 스트리밍 SHA-256 해싱은 건너뛴다.
pub fn open_store_fast(store_dir: &Path) -> Result<(StoreManifest, KlawGraph), String> {
    let m = load_current_manifest(store_dir)?;
    validate_rel_filename(&m.graph_file)?;
    validate_rel_filename(&m.laws_manifest_file)?;
    if !store_dir.join(&m.laws_manifest_file).is_file() {
        return Err(format!("법령 매니페스트 파일 누락: {}", m.laws_manifest_file));
    }
    for opt_f in [
        &m.provenance_file,
        &m.units_pack_file,
        &m.units_idx_file,
        &m.norms_file,
        &m.norms_search_idx_file,
        &m.norms_idx_file,
        &m.conflicts_file,
        &m.unit_surfaces_file,
        &m.abbreviations_file,
    ]
    .into_iter()
    .flatten()
    {
        validate_rel_filename(opt_f)?;
        if !store_dir.join(opt_f).is_file() {
            return Err(format!("스토어 아티팩트 파일 누락: {opt_f}"));
        }
    }

    let gbytes = fs::read(store_dir.join(&m.graph_file))
        .map_err(|e| format!("{} 읽기 실패: {e}", m.graph_file))?;
    let graph = KlawGraph::from_bytes(&gbytes)?;
    if graph.laws.len() != m.laws_count
        || graph.edge_count() != m.edges_count
        || graph.ext_sentinels.len() != m.ext_sentinels_count
        || (m.arts_count != 0 && graph.arts.len() != m.arts_count)
    {
        return Err("graph 노드/조문/간선/센티넬 수가 매니페스트와 불일치".into());
    }
    Ok((m, graph))
}

/// Zero-copy `KlawGraphView` 기반 빠른 스토어 열기 (`GraphBacking` 힙 백킹, 문자열·CSR/CSC 배열 힙 복사 생략).
pub fn open_store_view(store_dir: &Path) -> Result<(StoreManifest, KlawGraphView), String> {
    let m = load_current_manifest(store_dir)?;
    validate_rel_filename(&m.graph_file)?;
    validate_rel_filename(&m.laws_manifest_file)?;
    if !store_dir.join(&m.laws_manifest_file).is_file() {
        return Err(format!("법령 매니페스트 파일 누락: {}", m.laws_manifest_file));
    }
    for opt_f in [
        &m.provenance_file,
        &m.units_pack_file,
        &m.units_idx_file,
        &m.norms_file,
        &m.norms_search_idx_file,
        &m.norms_idx_file,
        &m.conflicts_file,
        &m.unit_surfaces_file,
        &m.abbreviations_file,
    ]
    .into_iter()
    .flatten()
    {
        validate_rel_filename(opt_f)?;
        if !store_dir.join(opt_f).is_file() {
            return Err(format!("스토어 아티팩트 파일 누락: {opt_f}"));
        }
    }

    let view = KlawGraphView::from_file(&store_dir.join(&m.graph_file))?;
    if view.laws_len() != m.laws_count
        || view.edge_count() != m.edges_count
        || view.ext_sentinels_len() != m.ext_sentinels_count
        || (m.arts_count != 0 && view.arts_len() != m.arts_count)
    {
        return Err("graph 노드/조문/간선/센티넬 수가 매니페스트와 불일치".into());
    }
    Ok((m, view))
}

/// 그래프 백킹 선택 (`KLAW_SERVE_GRAPH_BACKING`).
///
/// `View` 는 `klaw.graph` 파일 바이트 한 벌만 상주시키고 문자열·CSR/CSC 배열을
/// 파싱하지 않는 제로카피 뷰다. `Owned` 는 파싱된 소유 `KlawGraph` 를 상주시킨다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphBackingMode {
    /// 힙 버퍼를 안고 있는 제로카피 뷰(파일을 한 번 읽는다).
    View,
    /// 파싱된 소유 그래프(문자열·CSR/CSC 를 힙에 펼친다).
    Owned,
    /// 읽기 전용 `mmap` 뷰(파일 페이지를 커널이 공유·회수).
    Mmap,
}

impl GraphBackingMode {
    /// 환경변수 문자열 해석. 알 수 없는 값은 `None`(호출자가 기본값으로 처리한다).
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "view" | "zero-copy" | "zerocopy" => Some(Self::View),
            "owned" | "heap" | "parse" => Some(Self::Owned),
            "mmap" | "map" | "file" | "mapped" => Some(Self::Mmap),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::View => "view",
            Self::Owned => "owned",
            Self::Mmap => "mmap",
        }
    }
}

/// 매니페스트의 상대 파일명과 아티팩트 파일 존재성을 먼저 확인한다.
fn precheck_store_files(store_dir: &Path, m: &StoreManifest) -> Result<(), String> {
    validate_rel_filename(&m.graph_file)?;
    validate_rel_filename(&m.laws_manifest_file)?;
    if !store_dir.join(&m.laws_manifest_file).is_file() {
        return Err(format!("법령 매니페스트 파일 누락: {}", m.laws_manifest_file));
    }
    for opt_f in [
        &m.provenance_file,
        &m.units_pack_file,
        &m.units_idx_file,
        &m.norms_file,
        &m.norms_search_idx_file,
        &m.norms_idx_file,
        &m.conflicts_file,
        &m.unit_surfaces_file,
        &m.abbreviations_file,
    ]
    .into_iter()
    .flatten()
    {
        validate_rel_filename(opt_f)?;
        if !store_dir.join(opt_f).is_file() {
            return Err(format!("스토어 아티팩트 파일 누락: {opt_f}"));
        }
    }
    Ok(())
}

fn graph_count_matches(
    m: &StoreManifest,
    laws: usize,
    arts: usize,
    edges: usize,
    ext: usize,
) -> bool {
    laws == m.laws_count
        && edges == m.edges_count
        && ext == m.ext_sentinels_count
        && (m.arts_count == 0 || arts == m.arts_count)
}

/// 그래프 파일을 읽어 SHA-256·구조 불변식·개수 일치를 확인하고 소유 `KlawGraph` 를 만든다.
pub fn open_graph_owned(store_dir: &Path, m: &StoreManifest) -> Result<KlawGraph, String> {
    let gbytes = fs::read(store_dir.join(&m.graph_file))
        .map_err(|e| format!("{} 읽기 실패: {e}", m.graph_file))?;
    let gsha = sha256_bytes(&gbytes);
    if gsha != m.graph_sha256 {
        return Err(format!(
            "graph SHA-256 불일치: expected {}, got {}",
            m.graph_sha256, gsha
        ));
    }
    let graph = KlawGraph::from_bytes(&gbytes)?;
    if !graph_count_matches(
        m,
        graph.laws.len(),
        graph.arts.len(),
        graph.edge_count(),
        graph.ext_sentinels.len(),
    ) {
        return Err("graph 노드/조문/간선/센티넬 수가 매니페스트와 불일치".into());
    }
    Ok(graph)
}

/// 그래프 파일을 한 번 읽어 SHA-256·구조 불변식·개수 일치를 확인하고 제로카피 뷰를 만든다.
///
/// 파일 바이트는 `Arc<[u8]>` 한 벌로만 상주한다(문자열·CSR/CSC 배열 파싱 없음).
/// 그래프 파일을 읽기 전용으로 매핑해 뷰를 연다(로드맵 N7).
///
/// 파일 SHA-256 검증은 매핑한 바이트에 그대로 한다(검증을 건너뛰는 경로 없음).
/// 다만 150MB 를 힙 버퍼로 읽지 않고 페이지를 그대로 해싱하므로 복사·익명 메모리가 없다.
pub fn open_graph_mmap(store_dir: &Path, m: &StoreManifest) -> Result<KlawGraphView, String> {
    let path = store_dir.join(&m.graph_file);
    let view = KlawGraphView::from_file_mmap(&path)?;
    // 매핑 전에 길이를 확인하고, 매핑 뒤 해시로 같은 세대인지 고정한다.
    let mut h = Sha256::new();
    h.update(view.raw_bytes());
    let mut gsha = String::with_capacity(64);
    for b in h.finalize() {
        use std::fmt::Write as _;
        let _ = write!(&mut gsha, "{b:02x}");
    }
    if gsha != m.graph_sha256 {
        return Err(format!(
            "graph SHA-256 불일치: expected {}, got {}",
            m.graph_sha256, gsha
        ));
    }
    if !graph_count_matches(
        m,
        view.laws_len(),
        view.arts_len(),
        view.edge_count(),
        view.ext_sentinels_len(),
    ) {
        return Err("graph 노드/조문/간선/센티넬 수가 매니페스트와 불일치".into());
    }
    Ok(view)
}

pub fn open_graph_view(store_dir: &Path, m: &StoreManifest) -> Result<KlawGraphView, String> {
    let raw = fs::read(store_dir.join(&m.graph_file))
        .map_err(|e| format!("{} 읽기 실패: {e}", m.graph_file))?;
    let data = std::sync::Arc::new(raw);
    let gsha = sha256_bytes(&data);
    if gsha != m.graph_sha256 {
        return Err(format!(
            "graph SHA-256 불일치: expected {}, got {}",
            m.graph_sha256, gsha
        ));
    }
    let view = KlawGraphView::from_shared(data)?;
    if !graph_count_matches(
        m,
        view.laws_len(),
        view.arts_len(),
        view.edge_count(),
        view.ext_sentinels_len(),
    ) {
        return Err("graph 노드/조문/간선/센티넬 수가 매니페스트와 불일치".into());
    }
    Ok(view)
}

/// 그래프 백킹을 골라 스토어를 연다. 두 모드 모두 같은 그래프 파일 SHA-256 검증과
/// 매니페스트 개수 대조를 거친다.
pub fn open_store_backing(
    store_dir: &Path,
    mode: GraphBackingMode,
) -> Result<(StoreManifest, GraphStore), String> {
    let m = load_current_manifest(store_dir)?;
    precheck_store_files(store_dir, &m)?;
    let store = match mode {
        GraphBackingMode::View => GraphStore::view(open_graph_view(store_dir, &m)?),
        GraphBackingMode::Owned => GraphStore::owned(open_graph_owned(store_dir, &m)?),
        GraphBackingMode::Mmap => GraphStore::view(open_graph_mmap(store_dir, &m)?),
    };
    verify_store_artifacts(store_dir, &m)?;
    Ok((m, store))
}

/// 현재 세대의 모든 아티팩트(그래프·법령 매니페스트·프로비넌스·Unit Packfile·규범·역색인·충돌) SHA-256 및 역직렬화 무결성을 검증한다.
pub fn verify_store(store_dir: &Path) -> Result<(StoreManifest, KlawGraph), String> {
    let m = load_current_manifest(store_dir)?;
    precheck_store_files(store_dir, &m)?;
    let graph = open_graph_owned(store_dir, &m)?;
    verify_store_artifacts(store_dir, &m)?;
    Ok((m, graph))
}

/// 그래프 이외 아티팩트의 SHA-256 과 역직렬화 무결성을 검증한다.
fn verify_store_artifacts(store_dir: &Path, m: &StoreManifest) -> Result<(), String> {
    validate_rel_filename(&m.laws_manifest_file)?;
    let lmsha = sha256_file_streaming(&store_dir.join(&m.laws_manifest_file))?;
    if lmsha != m.laws_manifest_sha256 {
        return Err(format!(
            "laws_manifest SHA-256 불일치: expected {}, got {}",
            m.laws_manifest_sha256, lmsha
        ));
    }

    if let Some(pf) = check_optional_pair(store_dir, "provenance", &m.provenance_file, &m.provenance_sha256)? {
        let pbytes = fs::read(store_dir.join(&pf)).map_err(|e| format!("{pf}: {e}"))?;
        let _ = decode_provenance_auto(&pbytes)?;
    }

    let pack_f = check_optional_pair(store_dir, "units_pack", &m.units_pack_file, &m.units_pack_sha256)?;
    let idx_f = check_optional_pair(store_dir, "units_idx", &m.units_idx_file, &m.units_idx_sha256)?;
    match (pack_f, idx_f) {
        (Some(pf), Some(ixf)) => {
            let rd = UnitPackReader::open(&store_dir.join(pf), &store_dir.join(ixf))?;
            if rd.len() != m.unique_units_count {
                return Err(format!(
                    "units.idx 엔트리 수 불일치: {} != {}",
                    rd.len(),
                    m.unique_units_count
                ));
            }
        }
        (None, None) => {}
        _ => return Err("units_pack 과 units_idx 파일 비대칭".into()),
    }

    let norms_f = check_optional_pair(store_dir, "norms", &m.norms_file, &m.norms_sha256)?;
    let norms_sidx_f = check_optional_pair(
        store_dir,
        "norms_search_idx",
        &m.norms_search_idx_file,
        &m.norms_search_idx_sha256,
    )?;
    if let Some(sidx) = norms_sidx_f {
        let Some(nf) = norms_f.as_ref() else {
            return Err("norms_search_idx 파일은 있으나 norms 파일이 없음".into());
        };
        let norms_len = fs::metadata(store_dir.join(nf))
            .map_err(|e| format!("{nf}: {e}"))?
            .len();
        let mut s_rd = NormSearchIndexReader::open(&store_dir.join(&sidx), norms_len)?;
        if s_rd.doc_count() as usize != m.norms_count {
            return Err(format!(
                "norms_search.idx doc_count({}) != norms_count({})",
                s_rd.doc_count(),
                m.norms_count
            ));
        }
        s_rd.verify_full()?;
    }
    // 규범 `law_id -> offset` 색인: 해시·길이·문서 수가 매니페스트와 규범 파일에 모두 맞아야 한다.
    let norms_idx_f = check_optional_pair(
        store_dir,
        "norms_idx",
        &m.norms_idx_file,
        &m.norms_idx_sha256,
    )?;
    if let Some(nidx) = norms_idx_f {
        let Some(nf) = norms_f else {
            return Err("norms_idx 파일은 있으나 norms 파일이 없음".into());
        };
        let norms_len = fs::metadata(store_dir.join(&nf))
            .map_err(|e| format!("{nf}: {e}"))?
            .len();
        let idx = NormIndex::open(&store_dir.join(&nidx))?;
        if idx.doc_count() as usize != m.norms_count {
            return Err(format!(
                "norms.idx doc_count({}) != norms_count({})",
                idx.doc_count(),
                m.norms_count
            ));
        }
        if idx.norms_len() != norms_len {
            return Err(format!(
                "norms.idx 가 가리키는 규범 파일 길이({})가 실제({norms_len})와 다름",
                idx.norms_len()
            ));
        }
        if let Some(want) = m.norms_sha256.as_deref() {
            let got = idx.norms_sha256_hex();
            if !want.eq_ignore_ascii_case(&got) {
                return Err(format!(
                    "norms.idx 가 다른 규범 파일을 가리킵니다: 색인 {got} != 매니페스트 {want}"
                ));
            }
        }
    }
    check_optional_pair(store_dir, "conflicts", &m.conflicts_file, &m.conflicts_sha256)?;
    check_optional_pair(
        store_dir,
        "unit_surfaces",
        &m.unit_surfaces_file,
        &m.unit_surfaces_sha256,
    )?;
    check_optional_pair(
        store_dir,
        "abbreviations",
        &m.abbreviations_file,
        &m.abbreviations_sha256,
    )?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{EdgeInput, EdgeKind, LawNode};

    #[test]
    fn open_store_backing_returns_identical_reads_for_view_and_owned() {
        let dir = std::env::temp_dir().join(format!("klaw_store_backing_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let laws = vec![
            LawNode {
                law_id: "법률:001".into(),
                name: "시험법".into(),
                kind: "법률".into(),
                mst: "100".into(),
                effective: "20260101".into(),
            },
            LawNode {
                law_id: "법률:002".into(),
                name: "다른법".into(),
                kind: "법률".into(),
                mst: "200".into(),
                effective: "20260201".into(),
            },
        ];
        let edges = vec![
            EdgeInput {
                src_law: "법률:002".into(),
                dst_law: "법률:001".into(),
                kind: EdgeKind::Cite,
                src_art_jo: 1,
                dst_art_jo: 2,
                is_external: false,
            },
            EdgeInput {
                src_law: "법률:001".into(),
                dst_law: "외부법".into(),
                kind: EdgeKind::Cite,
                src_art_jo: 1,
                dst_art_jo: 0,
                is_external: true,
            },
        ];
        let arts = vec![
            crate::graph::ArtNode { law_idx: 0, jo: 1, jo_br: 0, ord: 0 },
            crate::graph::ArtNode { law_idx: 1, jo: 2, jo_br: 0, ord: 0 },
        ];
        let g = KlawGraph::build("2026-12-17", laws, arts, edges);
        let rows = vec![
            LawManifestRow {
                kind: "법률".into(),
                bare_id: "001".into(),
                law_id: "법률:001".into(),
                mst: "법률:100".into(),
                effective: "20260101".into(),
                promulgated: "20251201".into(),
                sha256: "abc".into(),
                ordin_shard: None,
                superseded: false,
            },
            LawManifestRow {
                kind: "법률".into(),
                bare_id: "002".into(),
                law_id: "법률:002".into(),
                mst: "법률:200".into(),
                effective: "20260201".into(),
                promulgated: "20260101".into(),
                sha256: "def".into(),
                ordin_shard: None,
                superseded: false,
            },
        ];
        let prov = vec![Provenance12::pack(0x3, true, false, false, false, 0, 1, 1, 0)];
        let m = commit_generation(&dir, 1, &g, &rows, Some(&prov)).unwrap();

        let (mv, view_store) = open_store_backing(&dir, GraphBackingMode::View).unwrap();
        let (mo, owned_store) = open_store_backing(&dir, GraphBackingMode::Owned).unwrap();
        assert_eq!(mv, m);
        assert_eq!(mo, m);
        assert_eq!(view_store.kind(), "view");
        assert_eq!(owned_store.kind(), "owned");
        assert_eq!(view_store.laws_len(), owned_store.laws_len());
        assert_eq!(view_store.edge_count(), owned_store.edge_count());
        assert_eq!(view_store.snap_date(), owned_store.snap_date());
        for idx in 0..view_store.node_count() {
            assert_eq!(view_store.law(idx), owned_store.law(idx));
            assert_eq!(
                view_store.law_arts(idx as u32).collect::<Vec<_>>(),
                owned_store.law_arts(idx as u32).collect::<Vec<_>>()
            );
            assert_eq!(
                view_store.out_edges(idx as u32).count(),
                owned_store.out_edges(idx as u32).count()
            );
            assert_eq!(
                view_store.in_sources(idx as u32).collect::<Vec<_>>(),
                owned_store.in_sources(idx as u32).collect::<Vec<_>>()
            );
        }
        assert_eq!(
            GraphBackingMode::parse("VIEW"),
            Some(GraphBackingMode::View)
        );
        assert_eq!(
            GraphBackingMode::parse(" owned "),
            Some(GraphBackingMode::Owned)
        );
        assert_eq!(GraphBackingMode::parse("mmap2"), None);

        // 변조된 그래프는 두 모드 모두 거부해야 한다(뷰가 SHA 검증을 건너뛰지 않는다).
        let gpath = dir.join(&m.graph_file);
        let mut corrupt = fs::read(&gpath).unwrap();
        let last = corrupt.len() - 1;
        corrupt[last] ^= 0xff;
        fs::write(&gpath, &corrupt).unwrap();
        assert!(open_store_backing(&dir, GraphBackingMode::View).is_err());
        assert!(open_store_backing(&dir, GraphBackingMode::Owned).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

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
        assert_eq!(m.provenance_file.as_deref(), Some("provenance.v1.bin"));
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

    #[test]
    fn deterministic_double_commit_identical_sha256() {
        let base = std::env::temp_dir().join(format!("klaw_store_det_{}", std::process::id()));
        let d1 = base.join("s1");
        let d2 = base.join("s2");
        let _ = fs::remove_dir_all(&base);

        let laws = vec![LawNode {
            law_id: "법률:001".into(),
            name: "결정성법".into(),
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

        let m1 = commit_generation(&d1, 1, &g, &rows, Some(&prov)).unwrap();
        let m2 = commit_generation(&d2, 1, &g, &rows, Some(&prov)).unwrap();
        assert_eq!(m1.graph_sha256, m2.graph_sha256);
        assert_eq!(m1.provenance_sha256, m2.provenance_sha256);
        assert_eq!(
            sha256_file_streaming(&d1.join(&m1.graph_file)).unwrap(),
            sha256_file_streaming(&d2.join(&m2.graph_file)).unwrap()
        );
        assert_eq!(
            sha256_file_streaming(&d1.join(m1.provenance_file.as_deref().unwrap())).unwrap(),
            sha256_file_streaming(&d2.join(m2.provenance_file.as_deref().unwrap())).unwrap()
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn concurrent_32_readers_during_atomic_generation_commit() {
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };
        let dir = std::env::temp_dir().join(format!("klaw_store_conc32_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        let make_graph = |ver: u32| {
            let laws = vec![LawNode {
                law_id: format!("법률:{ver:03}"),
                name: format!("동시성법v{ver}"),
                kind: "법률".into(),
                mst: format!("{ver}00"),
                effective: "20260101".into(),
            }];
            KlawGraph::build("2026-12-14", laws, vec![], vec![])
        };
        let make_rows = |ver: u32| {
            vec![LawManifestRow {
                kind: "법률".into(),
                bare_id: format!("{ver:03}"),
                law_id: format!("법률:{ver:03}"),
                mst: format!("법률:{ver}00"),
                effective: "20260101".into(),
                promulgated: "20251201".into(),
                sha256: format!("sha_{ver}"),
                ordin_shard: None,
                superseded: false,
            }]
        };

        commit_generation(&dir, 1, &make_graph(1), &make_rows(1), None).unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let mut handles = Vec::with_capacity(32);
        for _ in 0..32 {
            let d = dir.clone();
            let s = Arc::clone(&stop);
            handles.push(std::thread::spawn(move || {
                while !s.load(Ordering::Relaxed) {
                    let (m, _) = verify_store(&d).expect("verify_store must succeed under concurrent commit");
                    assert!(m.version == 1 || m.version == 2);
                }
            }));
        }

        std::thread::sleep(std::time::Duration::from_millis(15));
        commit_generation(&dir, 2, &make_graph(2), &make_rows(2), None).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(15));
        stop.store(true, Ordering::Relaxed);

        for h in handles {
            h.join().expect("reader thread panicked");
        }
        let (final_m, _) = verify_store(&dir).unwrap();
        assert_eq!(final_m.version, 2);
        let _ = fs::remove_dir_all(&dir);
    }
}

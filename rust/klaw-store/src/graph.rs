//! 2-해상도 `klaw.graph` 바이너리 포맷 + CSR/CSC + Tarjan SCC + Dominators (`#388` 6절 계약 3).
//!
//! 바이너리 섹션 순서:
//! `header(magic="KLWG", version=1, snap_date)` → `law_table` → `art_table` → `ext_sentinel_table`
//! → `fwd_csr` → `rev_csc` → `edge_meta`

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::Path;
use std::sync::Arc;

pub const GRAPH_MAGIC: &[u8; 4] = b"KLWG";
pub const GRAPH_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum EdgeKind {
    Cite = 0,
    Junyong = 1,
    Delegate = 2,
    Amend = 3,
}

impl EdgeKind {
    fn from_u8(v: u8) -> Result<Self, String> {
        match v {
            0 => Ok(Self::Cite),
            1 => Ok(Self::Junyong),
            2 => Ok(Self::Delegate),
            3 => Ok(Self::Amend),
            other => Err(format!("알 수 없는 EdgeKind: {other}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LawNode {
    pub law_id: String, // "kind:id"
    pub name: String,
    pub kind: String,
    pub mst: String,
    pub effective: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtNode {
    pub law_idx: u32,
    pub jo: u32,
    pub jo_br: u16,
    pub ord: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct EdgeInput {
    pub src_law: String,
    pub dst_law: String,
    pub kind: EdgeKind,
    pub src_art_jo: u32,
    pub dst_art_jo: u32,
    /// true 이면 `dst_law` 는 외부 미해석 센티넬 테이블에 등록한다.
    pub is_external: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeMeta {
    pub kind: EdgeKind,
    pub src_art_jo: u32,
    pub dst_art_jo: u32,
}

/// 2-해상도 불변 그래프 (법령 노드 `0..laws.len()`, 외부 센티넬 `laws.len()..total_nodes`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KlawGraph {
    pub snap_date: String,
    pub laws: Vec<LawNode>,
    pub arts: Vec<ArtNode>,
    pub ext_sentinels: Vec<String>,
    pub fwd_offsets: Vec<u32>,
    pub fwd_targets: Vec<u32>,
    pub fwd_meta: Vec<EdgeMeta>,
    pub rev_offsets: Vec<u32>,
    pub rev_sources: Vec<u32>,
    pub rev_edge_ids: Vec<u32>,
}

impl KlawGraph {
    /// 입력 노드·간선을 결정적으로 정렬해 CSR/CSC 그래프를 구축한다.
    /// `laws` 재정렬·중복 제거 시 `arts` 의 `law_idx`(입력 `laws` 기준 인덱스)를 정렬 뒤 인덱스로 안전하게 재매핑한다.
    pub fn build(snap_date: &str, mut laws: Vec<LawNode>, arts: Vec<ArtNode>, mut edges: Vec<EdgeInput>) -> Self {
        let old_law_ids: Vec<String> = laws.iter().map(|l| l.law_id.clone()).collect();
        laws.sort_by(|a, b| a.law_id.cmp(&b.law_id));
        laws.dedup_by(|a, b| a.law_id == b.law_id);
        let law_idx: HashMap<String, u32> = laws
            .iter()
            .enumerate()
            .map(|(i, l)| (l.law_id.clone(), i as u32))
            .collect();

        let mut ext_set: BTreeSet<String> = BTreeSet::new();
        for e in &edges {
            if e.is_external || !law_idx.contains_key(&e.dst_law) {
                ext_set.insert(e.dst_law.clone());
            }
        }
        let ext_sentinels: Vec<String> = ext_set.into_iter().collect();
        let base_ext = laws.len() as u32;
        let ext_idx: HashMap<String, u32> = ext_sentinels
            .iter()
            .enumerate()
            .map(|(i, s)| (s.clone(), base_ext + i as u32))
            .collect();

        let total_nodes = laws.len() + ext_sentinels.len();
        edges.sort();
        edges.dedup();

        let mut adj: Vec<Vec<(u32, EdgeMeta)>> = vec![Vec::new(); total_nodes];
        for e in edges {
            let Some(&u) = law_idx.get(&e.src_law) else { continue };
            let v = if e.is_external {
                *ext_idx.get(&e.dst_law).unwrap()
            } else if let Some(&id) = law_idx.get(&e.dst_law) {
                id
            } else {
                *ext_idx.get(&e.dst_law).unwrap()
            };
            adj[u as usize].push((
                v,
                EdgeMeta {
                    kind: e.kind,
                    src_art_jo: e.src_art_jo,
                    dst_art_jo: e.dst_art_jo,
                },
            ));
        }

        let mut fwd_offsets = Vec::with_capacity(total_nodes + 1);
        let mut fwd_targets = Vec::new();
        let mut fwd_meta = Vec::new();
        let mut rev_buckets: Vec<Vec<(u32, u32)>> = vec![Vec::new(); total_nodes];

        for (u, list) in adj.into_iter().enumerate() {
            fwd_offsets.push(fwd_targets.len() as u32);
            for (v, meta) in list {
                let eid = fwd_targets.len() as u32;
                fwd_targets.push(v);
                fwd_meta.push(meta);
                rev_buckets[v as usize].push((u as u32, eid));
            }
        }
        fwd_offsets.push(fwd_targets.len() as u32);

        let mut rev_offsets = Vec::with_capacity(total_nodes + 1);
        let mut rev_sources = Vec::new();
        let mut rev_edge_ids = Vec::new();
        for mut list in rev_buckets {
            list.sort_unstable();
            rev_offsets.push(rev_sources.len() as u32);
            for (u, eid) in list {
                rev_sources.push(u);
                rev_edge_ids.push(eid);
            }
        }
        rev_offsets.push(rev_sources.len() as u32);

        let mut remapped_arts = Vec::with_capacity(arts.len());
        for mut a in arts {
            if let Some(new_idx) = old_law_ids
                .get(a.law_idx as usize)
                .and_then(|lid| law_idx.get(lid))
                .copied()
            {
                a.law_idx = new_idx;
                remapped_arts.push(a);
            }
        }
        remapped_arts.sort_by_key(|a| (a.law_idx, a.jo, a.jo_br, a.ord));
        remapped_arts.dedup_by_key(|a| (a.law_idx, a.jo, a.jo_br, a.ord));
        Self {
            snap_date: snap_date.to_string(),
            laws,
            arts: remapped_arts,
            ext_sentinels,
            fwd_offsets,
            fwd_targets,
            fwd_meta,
            rev_offsets,
            rev_sources,
            rev_edge_ids,
        }
    }

    pub fn node_count(&self) -> usize {
        self.laws.len() + self.ext_sentinels.len()
    }

    pub fn edge_count(&self) -> usize {
        self.fwd_targets.len()
    }

    pub fn find_law_idx(&self, law_id: &str) -> Option<u32> {
        self.laws.binary_search_by(|l| l.law_id.as_str().cmp(law_id)).ok().map(|i| i as u32)
    }

    pub fn node_label(&self, idx: u32) -> String {
        let i = idx as usize;
        if i < self.laws.len() {
            self.laws[i].law_id.clone()
        } else {
            let ei = i - self.laws.len();
            format!("ext:{}", self.ext_sentinels[ei])
        }
    }

    /// 1-hop 정방향 인용 목록 `(dst_idx, &EdgeMeta)`.
    pub fn cites(&self, u: u32) -> Vec<(u32, &EdgeMeta)> {
        let s = self.fwd_offsets[u as usize] as usize;
        let e = self.fwd_offsets[u as usize + 1] as usize;
        (s..e).map(|i| (self.fwd_targets[i], &self.fwd_meta[i])).collect()
    }

    /// 1-hop 역방향 피인용 목록 `(src_idx, &EdgeMeta)`.
    pub fn cited_by(&self, v: u32) -> Vec<(u32, &EdgeMeta)> {
        let s = self.rev_offsets[v as usize] as usize;
        let e = self.rev_offsets[v as usize + 1] as usize;
        (s..e).map(|i| (self.rev_sources[i], &self.fwd_meta[self.rev_edge_ids[i] as usize])).collect()
    }

    /// Tarjan 강연결요소(SCC). 크기 >= 2 인 순환 SCC 와 단일 자기루프 SCC 를 결정적 순서로 반환.
    pub fn tarjan_scc(&self) -> Vec<Vec<u32>> {
        let n = self.node_count();
        let mut index = 0u32;
        let mut indices = vec![u32::MAX; n];
        let mut lowlink = vec![0u32; n];
        let mut on_stack = vec![false; n];
        let mut stack: Vec<u32> = Vec::new();
        let mut sccs: Vec<Vec<u32>> = Vec::new();

        // 비재귀 Tarjan (대규모 그래프에서 스택 오버플로 방지)
        for start in 0..n {
            if indices[start] != u32::MAX {
                continue;
            }
            let mut call_stack: Vec<(usize, usize)> = vec![(start, self.fwd_offsets[start] as usize)];
            indices[start] = index;
            lowlink[start] = index;
            index += 1;
            stack.push(start as u32);
            on_stack[start] = true;

            while let Some((v, next_e)) = call_stack.last_mut() {
                let v_id = *v;
                let end_e = self.fwd_offsets[v_id + 1] as usize;
                if *next_e < end_e {
                    let w = self.fwd_targets[*next_e] as usize;
                    *next_e += 1;
                    if indices[w] == u32::MAX {
                        indices[w] = index;
                        lowlink[w] = index;
                        index += 1;
                        stack.push(w as u32);
                        on_stack[w] = true;
                        call_stack.push((w, self.fwd_offsets[w] as usize));
                    } else if on_stack[w] {
                        lowlink[v_id] = lowlink[v_id].min(indices[w]);
                    }
                } else {
                    if lowlink[v_id] == indices[v_id] {
                        let mut comp = Vec::new();
                        while let Some(w) = stack.pop() {
                            on_stack[w as usize] = false;
                            comp.push(w);
                            if w as usize == v_id {
                                break;
                            }
                        }
                        comp.sort_unstable();
                        let has_self_loop = comp.len() == 1 && {
                            let s = self.fwd_offsets[v_id] as usize;
                            let e = self.fwd_offsets[v_id + 1] as usize;
                            self.fwd_targets[s..e].contains(&(v_id as u32))
                        };
                        if comp.len() > 1 || has_self_loop {
                            sccs.push(comp);
                        }
                    }
                    call_stack.pop();
                    if let Some((parent, _)) = call_stack.last() {
                        lowlink[*parent] = lowlink[*parent].min(lowlink[v_id]);
                    }
                }
            }
        }
        sccs.sort();
        sccs
    }

    /// 주어진 루트에서 도달 가능한 노드의 지배자(immediate dominator) 맵을 계산한다.
    pub fn dominators(&self, root: u32) -> BTreeMap<u32, u32> {
        let n = self.node_count();
        let mut reachable = vec![false; n];
        let mut order = Vec::new();
        let mut q = VecDeque::new();
        reachable[root as usize] = true;
        q.push_back(root);
        while let Some(u) = q.pop_front() {
            order.push(u);
            let s = self.fwd_offsets[u as usize] as usize;
            let e = self.fwd_offsets[u as usize + 1] as usize;
            for &v in &self.fwd_targets[s..e] {
                if !reachable[v as usize] {
                    reachable[v as usize] = true;
                    q.push_back(v);
                }
            }
        }
        let mut dom: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
        let all: BTreeSet<u32> = order.iter().copied().collect();
        for &u in &order {
            if u == root {
                dom.insert(u, [root].into_iter().collect());
            } else {
                dom.insert(u, all.clone());
            }
        }
        let mut preds_by_node: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for &u in &order {
            if u == root { continue; }
            let s = self.rev_offsets[u as usize] as usize;
            let e = self.rev_offsets[u as usize + 1] as usize;
            let preds: Vec<u32> = self.rev_sources[s..e]
                .iter()
                .copied()
                .filter(|p| reachable[*p as usize])
                .collect();
            preds_by_node.insert(u, preds);
        }
        let mut changed = true;
        while changed {
            changed = false;
            for &u in &order {
                if u == root { continue; }
                let Some(preds) = preds_by_node.get(&u) else { continue; };
                if preds.is_empty() { continue; }
                let mut inter = dom[&preds[0]].clone();
                for p in &preds[1..] {
                    inter.retain(|x| dom[p].contains(x));
                }
                inter.insert(u);
                if inter != dom[&u] {
                    dom.insert(u, inter);
                    changed = true;
                }
            }
        }
        let mut idom = BTreeMap::new();
        for &u in &order {
            if u == root { continue; }
            let mut strict: Vec<u32> = dom[&u].iter().copied().filter(|&x| x != u).collect();
            strict.sort_by_key(|x| std::cmp::Reverse(dom[x].len()));
            if let Some(&d) = strict.first() {
                idom.insert(u, d);
            }
        }
        idom
    }

    /// 결정적 바이너리 직렬화.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(GRAPH_MAGIC);
        buf.extend_from_slice(&GRAPH_VERSION.to_le_bytes());
        write_str(&mut buf, &self.snap_date);

        buf.extend_from_slice(&(self.laws.len() as u32).to_le_bytes());
        for l in &self.laws {
            write_str(&mut buf, &l.law_id);
            write_str(&mut buf, &l.name);
            write_str(&mut buf, &l.kind);
            write_str(&mut buf, &l.mst);
            write_str(&mut buf, &l.effective);
        }

        buf.extend_from_slice(&(self.arts.len() as u32).to_le_bytes());
        for a in &self.arts {
            buf.extend_from_slice(&a.law_idx.to_le_bytes());
            buf.extend_from_slice(&a.jo.to_le_bytes());
            buf.extend_from_slice(&a.jo_br.to_le_bytes());
            buf.extend_from_slice(&a.ord.to_le_bytes());
        }

        buf.extend_from_slice(&(self.ext_sentinels.len() as u32).to_le_bytes());
        for s in &self.ext_sentinels {
            write_str(&mut buf, s);
        }

        write_u32_vec(&mut buf, &self.fwd_offsets);
        write_u32_vec(&mut buf, &self.fwd_targets);
        buf.extend_from_slice(&(self.fwd_meta.len() as u32).to_le_bytes());
        for m in &self.fwd_meta {
            buf.push(m.kind as u8);
            buf.extend_from_slice(&m.src_art_jo.to_le_bytes());
            buf.extend_from_slice(&m.dst_art_jo.to_le_bytes());
        }

        write_u32_vec(&mut buf, &self.rev_offsets);
        write_u32_vec(&mut buf, &self.rev_sources);
        write_u32_vec(&mut buf, &self.rev_edge_ids);
        buf
    }

    pub fn from_bytes(data: &[u8]) -> Result<Self, String> {
        let mut cur = 0usize;
        if data.len() < 8 || &data[0..4] != GRAPH_MAGIC {
            return Err("klaw.graph 매직 헤더 불일치".into());
        }
        cur += 4;
        let ver = read_u32(data, &mut cur)?;
        if ver != GRAPH_VERSION {
            return Err(format!("지원하지 않는 klaw.graph 버전: {ver}"));
        }
        let snap_date = read_str(data, &mut cur)?;

        let n_laws = read_u32(data, &mut cur)? as usize;
        check_remaining(data, cur, n_laws, 20, "laws table")?;
        let mut laws = Vec::with_capacity(n_laws);
        for _ in 0..n_laws {
            laws.push(LawNode {
                law_id: read_str(data, &mut cur)?,
                name: read_str(data, &mut cur)?,
                kind: read_str(data, &mut cur)?,
                mst: read_str(data, &mut cur)?,
                effective: read_str(data, &mut cur)?,
            });
        }

        let n_arts = read_u32(data, &mut cur)? as usize;
        check_remaining(data, cur, n_arts, 12, "arts table")?;
        let mut arts = Vec::with_capacity(n_arts);
        for _ in 0..n_arts {
            arts.push(ArtNode {
                law_idx: read_u32(data, &mut cur)?,
                jo: read_u32(data, &mut cur)?,
                jo_br: read_u16(data, &mut cur)?,
                ord: read_u16(data, &mut cur)?,
            });
        }

        let n_ext = read_u32(data, &mut cur)? as usize;
        check_remaining(data, cur, n_ext, 4, "ext_sentinels table")?;
        let mut ext_sentinels = Vec::with_capacity(n_ext);
        for _ in 0..n_ext {
            ext_sentinels.push(read_str(data, &mut cur)?);
        }

        let fwd_offsets = read_u32_vec(data, &mut cur)?;
        let fwd_targets = read_u32_vec(data, &mut cur)?;
        let n_meta = read_u32(data, &mut cur)? as usize;
        check_remaining(data, cur, n_meta, 9, "fwd_meta table")?;
        let mut fwd_meta = Vec::with_capacity(n_meta);
        for _ in 0..n_meta {
            let k = read_u8(data, &mut cur)?;
            let src_art_jo = read_u32(data, &mut cur)?;
            let dst_art_jo = read_u32(data, &mut cur)?;
            fwd_meta.push(EdgeMeta {
                kind: EdgeKind::from_u8(k)?,
                src_art_jo,
                dst_art_jo,
            });
        }

        let rev_offsets = read_u32_vec(data, &mut cur)?;
        let rev_sources = read_u32_vec(data, &mut cur)?;
        let rev_edge_ids = read_u32_vec(data, &mut cur)?;
        if cur != data.len() {
            return Err(format!("klaw.graph 트레일링 바이트: {cur} != {}", data.len()));
        }
        let g = Self {
            snap_date,
            laws,
            arts,
            ext_sentinels,
            fwd_offsets,
            fwd_targets,
            fwd_meta,
            rev_offsets,
            rev_sources,
            rev_edge_ids,
        };
        g.validate_invariants()?;
        Ok(g)
    }

    /// 역직렬화된 CSR/CSC 그래프의 모든 인덱스·오프셋 불변식을 검증해 손상 파일에서의 슬라이스 패닉을 차단한다.
    pub fn validate_invariants(&self) -> Result<(), String> {
        let total_nodes = self
            .laws
            .len()
            .checked_add(self.ext_sentinels.len())
            .ok_or_else(|| String::from("klaw.graph 노드 수 오버플로"))?;
        let want_offsets = total_nodes
            .checked_add(1)
            .ok_or_else(|| String::from("klaw.graph 오프셋 길이 오버플로"))?;
        if self.fwd_offsets.len() != want_offsets {
            return Err(format!(
                "fwd_offsets 길이 불일치: {} != {}",
                self.fwd_offsets.len(),
                want_offsets
            ));
        }
        if self.rev_offsets.len() != want_offsets {
            return Err(format!(
                "rev_offsets 길이 불일치: {} != {}",
                self.rev_offsets.len(),
                want_offsets
            ));
        }
        if self.fwd_offsets.first().copied() != Some(0) || self.rev_offsets.first().copied() != Some(0) {
            return Err("CSR/CSC 시작 오프셋이 0이 아닙니다".into());
        }
        if self.fwd_offsets.windows(2).any(|w| w[0] > w[1]) {
            return Err("fwd_offsets 가 단조 비감소가 아닙니다".into());
        }
        if self.rev_offsets.windows(2).any(|w| w[0] > w[1]) {
            return Err("rev_offsets 가 단조 비감소가 아닙니다".into());
        }
        let n_edges = self.fwd_targets.len();
        if *self.fwd_offsets.last().unwrap() as usize != n_edges || self.fwd_meta.len() != n_edges {
            return Err("fwd_offsets 끝값 또는 fwd_meta 길이가 간선 수와 불일치".into());
        }
        let n_rev = self.rev_sources.len();
        if *self.rev_offsets.last().unwrap() as usize != n_rev || self.rev_edge_ids.len() != n_rev {
            return Err("rev_offsets 끝값 또는 rev_edge_ids 길이가 역간선 수와 불일치".into());
        }
        if self.fwd_targets.iter().any(|&v| v as usize >= total_nodes) {
            return Err("fwd_targets 에 범위를 벗어난 노드 인덱스가 있습니다".into());
        }
        if self.rev_sources.iter().any(|&u| u as usize >= total_nodes) {
            return Err("rev_sources 에 범위를 벗어난 노드 인덱스가 있습니다".into());
        }
        if self.rev_edge_ids.iter().any(|&eid| eid as usize >= n_edges) {
            return Err("rev_edge_ids 에 범위를 벗어난 간선 인덱스가 있습니다".into());
        }
        if self.arts.iter().any(|a| a.law_idx as usize >= self.laws.len()) {
            return Err("arts 에 범위를 벗어난 law_idx 가 있습니다".into());
        }
        Ok(())
    }

    pub fn sha256_hex(&self) -> String {
        let mut h = Sha256::new();
        h.update(self.to_bytes());
        let d = h.finalize();
        let mut s = String::with_capacity(64);
        for b in d {
            use std::fmt::Write;
            let _ = write!(&mut s, "{b:02x}");
        }
        s
    }
}

fn write_str(buf: &mut Vec<u8>, s: &str) {
    buf.extend_from_slice(&(s.len() as u32).to_le_bytes());
    buf.extend_from_slice(s.as_bytes());
}

fn write_u32_vec(buf: &mut Vec<u8>, v: &[u32]) {
    buf.extend_from_slice(&(v.len() as u32).to_le_bytes());
    for &x in v {
        buf.extend_from_slice(&x.to_le_bytes());
    }
}

fn read_u8(data: &[u8], cur: &mut usize) -> Result<u8, String> {
    if *cur + 1 > data.len() {
        return Err("EOF reading u8".into());
    }
    let v = data[*cur];
    *cur += 1;
    Ok(v)
}

fn read_u16(data: &[u8], cur: &mut usize) -> Result<u16, String> {
    if *cur + 2 > data.len() {
        return Err("EOF reading u16".into());
    }
    let v = u16::from_le_bytes([data[*cur], data[*cur + 1]]);
    *cur += 2;
    Ok(v)
}

fn read_u32(data: &[u8], cur: &mut usize) -> Result<u32, String> {
    if *cur + 4 > data.len() {
        return Err("EOF reading u32".into());
    }
    let v = u32::from_le_bytes([data[*cur], data[*cur + 1], data[*cur + 2], data[*cur + 3]]);
    *cur += 4;
    Ok(v)
}

fn read_str(data: &[u8], cur: &mut usize) -> Result<String, String> {
    let n = read_u32(data, cur)? as usize;
    if *cur + n > data.len() {
        return Err("EOF reading string".into());
    }
    let s = std::str::from_utf8(&data[*cur..*cur + n]).map_err(|e| e.to_string())?.to_string();
    *cur += n;
    Ok(s)
}

fn check_remaining(data: &[u8], cur: usize, count: usize, min_elem_bytes: usize, what: &str) -> Result<(), String> {
    let need = count
        .checked_mul(min_elem_bytes)
        .and_then(|b| cur.checked_add(b))
        .ok_or_else(|| format!("size overflow reading {what}"))?;
    if need > data.len() {
        return Err(format!("EOF reading {what}"));
    }
    Ok(())
}

fn read_u32_vec(data: &[u8], cur: &mut usize) -> Result<Vec<u32>, String> {
    let n = read_u32(data, cur)? as usize;
    check_remaining(data, *cur, n, 4, "u32 vec")?;
    let byte_len = n * 4;
    let slice = &data[*cur..*cur + byte_len];
    *cur += byte_len;
    let mut out = Vec::with_capacity(n);
    for chunk in slice.chunks_exact(4) {
        out.push(u32::from_le_bytes(chunk.try_into().unwrap()));
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LawNodeView<'a> {
    pub law_id: &'a str,
    pub name: &'a str,
    pub kind: &'a str,
    pub mst: &'a str,
    pub effective: &'a str,
}

/// Zero-copy `KLWG` v1 그래프 뷰 (`Arc<[u8]>` 백킹, 문자열·CSR/CSC 배열 힙 복사 없이 직접 조회).
#[derive(Debug, Clone)]
pub struct KlawGraphView {
    data: Arc<[u8]>,
    snap_date: (usize, usize),
    law_offsets: Vec<u32>,
    arts_off: usize,
    n_arts: usize,
    ext_offsets: Vec<u32>,
    fwd_offsets_off: usize,
    fwd_targets_off: usize,
    fwd_meta_off: usize,
    n_edges: usize,
    rev_offsets_off: usize,
    rev_sources_off: usize,
    rev_edge_ids_off: usize,
    n_rev: usize,
}

#[inline]
fn view_str<'a>(data: &'a [u8], cur: &mut usize) -> Result<&'a str, String> {
    let n = read_u32(data, cur)? as usize;
    if *cur + n > data.len() {
        return Err("EOF reading string".into());
    }
    let s = std::str::from_utf8(&data[*cur..*cur + n]).map_err(|e| e.to_string())?;
    *cur += n;
    Ok(s)
}

#[inline]
fn skip_u32_vec(data: &[u8], cur: &mut usize) -> Result<(usize, usize), String> {
    let n = read_u32(data, cur)? as usize;
    check_remaining(data, *cur, n, 4, "u32 vec")?;
    let off = *cur;
    *cur += n * 4;
    Ok((off, n))
}

#[inline]
fn read_u32_at(data: &[u8], base_off: usize, idx: usize) -> u32 {
    let p = base_off + idx * 4;
    u32::from_le_bytes(data[p..p + 4].try_into().unwrap())
}

impl KlawGraphView {
    pub fn from_file(path: &Path) -> Result<Self, String> {
        let raw = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Self::from_arc(Arc::from(raw))
    }

    pub fn from_arc(data: Arc<[u8]>) -> Result<Self, String> {
        let buf = &data[..];
        let mut cur = 0usize;
        if buf.len() < 8 || &buf[0..4] != GRAPH_MAGIC {
            return Err("klaw.graph 매직 헤더 불일치".into());
        }
        cur += 4;
        let ver = read_u32(buf, &mut cur)?;
        if ver != GRAPH_VERSION {
            return Err(format!("지원하지 않는 klaw.graph 버전: {ver}"));
        }
        let sd_len = read_u32(buf, &mut cur)? as usize;
        if cur + sd_len > buf.len() {
            return Err("EOF reading snap_date".into());
        }
        let _ = std::str::from_utf8(&buf[cur..cur + sd_len]).map_err(|e| e.to_string())?;
        let snap_date = (cur, cur + sd_len);
        cur += sd_len;

        let n_laws = read_u32(buf, &mut cur)? as usize;
        check_remaining(buf, cur, n_laws, 20, "laws table")?;
        let mut law_offsets = Vec::with_capacity(n_laws);
        for _ in 0..n_laws {
            law_offsets.push(cur as u32);
            for _ in 0..5 {
                let _ = view_str(buf, &mut cur)?;
            }
        }

        let n_arts = read_u32(buf, &mut cur)? as usize;
        check_remaining(buf, cur, n_arts, 12, "arts table")?;
        let arts_off = cur;
        cur += n_arts * 12;

        let n_ext = read_u32(buf, &mut cur)? as usize;
        check_remaining(buf, cur, n_ext, 4, "ext_sentinels table")?;
        let mut ext_offsets = Vec::with_capacity(n_ext);
        for _ in 0..n_ext {
            ext_offsets.push(cur as u32);
            let _ = view_str(buf, &mut cur)?;
        }

        let (fwd_offsets_off, n_fwd_off) = skip_u32_vec(buf, &mut cur)?;
        let (fwd_targets_off, n_edges) = skip_u32_vec(buf, &mut cur)?;
        let n_meta = read_u32(buf, &mut cur)? as usize;
        check_remaining(buf, cur, n_meta, 9, "fwd_meta table")?;
        let fwd_meta_off = cur;
        for _ in 0..n_meta {
            let k = read_u8(buf, &mut cur)?;
            let _ = EdgeKind::from_u8(k)?;
            cur += 8;
        }

        let (rev_offsets_off, n_rev_off) = skip_u32_vec(buf, &mut cur)?;
        let (rev_sources_off, n_rev) = skip_u32_vec(buf, &mut cur)?;
        let (rev_edge_ids_off, n_rev_eids) = skip_u32_vec(buf, &mut cur)?;
        if cur != buf.len() {
            return Err(format!("klaw.graph 트레일링 바이트: {cur} != {}", buf.len()));
        }

        let total_nodes = n_laws
            .checked_add(n_ext)
            .ok_or_else(|| String::from("klaw.graph 노드 수 오버플로"))?;
        let want_offsets = total_nodes
            .checked_add(1)
            .ok_or_else(|| String::from("klaw.graph 오프셋 길이 오버플로"))?;
        if n_fwd_off != want_offsets || n_rev_off != want_offsets {
            return Err("CSR/CSC 오프셋 길이 불일치".into());
        }
        if read_u32_at(buf, fwd_offsets_off, 0) != 0 || read_u32_at(buf, rev_offsets_off, 0) != 0 {
            return Err("CSR/CSC 시작 오프셋이 0이 아닙니다".into());
        }
        let mut prev = 0u32;
        for i in 1..n_fwd_off {
            let v = read_u32_at(buf, fwd_offsets_off, i);
            if v < prev {
                return Err("fwd_offsets 가 단조 비감소가 아닙니다".into());
            }
            prev = v;
        }
        if prev as usize != n_edges || n_meta != n_edges {
            return Err("fwd_offsets 끝값 또는 fwd_meta 길이가 간선 수와 불일치".into());
        }
        let mut prev_r = 0u32;
        for i in 1..n_rev_off {
            let v = read_u32_at(buf, rev_offsets_off, i);
            if v < prev_r {
                return Err("rev_offsets 가 단조 비감소가 아닙니다".into());
            }
            prev_r = v;
        }
        if prev_r as usize != n_rev || n_rev_eids != n_rev {
            return Err("rev_offsets 끝값 또는 rev_edge_ids 길이가 역간선 수와 불일치".into());
        }
        for i in 0..n_edges {
            if read_u32_at(buf, fwd_targets_off, i) as usize >= total_nodes {
                return Err("fwd_targets 에 범위를 벗어난 노드 인덱스가 있습니다".into());
            }
        }
        for i in 0..n_rev {
            if read_u32_at(buf, rev_sources_off, i) as usize >= total_nodes {
                return Err("rev_sources 에 범위를 벗어난 노드 인덱스가 있습니다".into());
            }
            if read_u32_at(buf, rev_edge_ids_off, i) as usize >= n_edges {
                return Err("rev_edge_ids 에 범위를 벗어난 간선 인덱스가 있습니다".into());
            }
        }
        for i in 0..n_arts {
            let law_idx = u32::from_le_bytes(buf[arts_off + i * 12..arts_off + i * 12 + 4].try_into().unwrap());
            if law_idx as usize >= n_laws {
                return Err("arts 에 범위를 벗어난 law_idx 가 있습니다".into());
            }
        }

        Ok(Self {
            data,
            snap_date,
            law_offsets,
            arts_off,
            n_arts,
            ext_offsets,
            fwd_offsets_off,
            fwd_targets_off,
            fwd_meta_off,
            n_edges,
            rev_offsets_off,
            rev_sources_off,
            rev_edge_ids_off,
            n_rev,
        })
    }

    pub fn snap_date(&self) -> &str {
        std::str::from_utf8(&self.data[self.snap_date.0..self.snap_date.1]).unwrap_or("")
    }

    pub fn laws_len(&self) -> usize {
        self.law_offsets.len()
    }

    pub fn arts_len(&self) -> usize {
        self.n_arts
    }

    pub fn ext_sentinels_len(&self) -> usize {
        self.ext_offsets.len()
    }

    pub fn node_count(&self) -> usize {
        self.law_offsets.len() + self.ext_offsets.len()
    }

    pub fn edge_count(&self) -> usize {
        self.n_edges
    }

    pub fn rev_edge_count(&self) -> usize {
        self.n_rev
    }

    pub fn law(&self, idx: usize) -> Option<LawNodeView<'_>> {
        let off = *self.law_offsets.get(idx)? as usize;
        let mut cur = off;
        let buf = &self.data[..];
        let law_id = view_str(buf, &mut cur).ok()?;
        let name = view_str(buf, &mut cur).ok()?;
        let kind = view_str(buf, &mut cur).ok()?;
        let mst = view_str(buf, &mut cur).ok()?;
        let effective = view_str(buf, &mut cur).ok()?;
        Some(LawNodeView {
            law_id,
            name,
            kind,
            mst,
            effective,
        })
    }

    #[inline]
    fn law_id_at(&self, idx: usize) -> &str {
        let mut cur = self.law_offsets[idx] as usize;
        view_str(&self.data, &mut cur).unwrap_or("")
    }

    pub fn find_law_idx(&self, law_id: &str) -> Option<u32> {
        let mut lo = 0usize;
        let mut hi = self.law_offsets.len();
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            match self.law_id_at(mid).cmp(law_id) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => return Some(mid as u32),
            }
        }
        None
    }

    pub fn art(&self, idx: usize) -> Option<ArtNode> {
        if idx >= self.n_arts {
            return None;
        }
        let p = self.arts_off + idx * 12;
        let buf = &self.data[p..p + 12];
        Some(ArtNode {
            law_idx: u32::from_le_bytes(buf[0..4].try_into().unwrap()),
            jo: u32::from_le_bytes(buf[4..8].try_into().unwrap()),
            jo_br: u16::from_le_bytes(buf[8..10].try_into().unwrap()),
            ord: u16::from_le_bytes(buf[10..12].try_into().unwrap()),
        })
    }

    pub fn ext_sentinel(&self, idx: usize) -> Option<&str> {
        let mut cur = *self.ext_offsets.get(idx)? as usize;
        view_str(&self.data, &mut cur).ok()
    }

    #[inline]
    fn edge_meta_at(&self, eid: u32) -> EdgeMeta {
        let p = self.fwd_meta_off + (eid as usize) * 9;
        let buf = &self.data[p..p + 9];
        EdgeMeta {
            kind: EdgeKind::from_u8(buf[0]).unwrap_or(EdgeKind::Cite),
            src_art_jo: u32::from_le_bytes(buf[1..5].try_into().unwrap()),
            dst_art_jo: u32::from_le_bytes(buf[5..9].try_into().unwrap()),
        }
    }

    pub fn cites_iter(&self, u: u32) -> impl Iterator<Item = (u32, EdgeMeta)> + '_ {
        let (s, e) = if (u as usize) < self.node_count() {
            (
                read_u32_at(&self.data, self.fwd_offsets_off, u as usize) as usize,
                read_u32_at(&self.data, self.fwd_offsets_off, u as usize + 1) as usize,
            )
        } else {
            (0, 0)
        };
        (s..e).map(move |i| {
            let target = read_u32_at(&self.data, self.fwd_targets_off, i);
            let meta = self.edge_meta_at(i as u32);
            (target, meta)
        })
    }

    pub fn cited_by_iter(&self, v: u32) -> impl Iterator<Item = (u32, EdgeMeta)> + '_ {
        let (s, e) = if (v as usize) < self.node_count() {
            (
                read_u32_at(&self.data, self.rev_offsets_off, v as usize) as usize,
                read_u32_at(&self.data, self.rev_offsets_off, v as usize + 1) as usize,
            )
        } else {
            (0, 0)
        };
        (s..e).map(move |i| {
            let src = read_u32_at(&self.data, self.rev_sources_off, i);
            let eid = read_u32_at(&self.data, self.rev_edge_ids_off, i);
            let meta = self.edge_meta_at(eid);
            (src, meta)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_graph() -> KlawGraph {
        let laws = vec![
            LawNode { law_id: "법률:001".into(), name: "A법".into(), kind: "법률".into(), mst: "100".into(), effective: "20260101".into() },
            LawNode { law_id: "법률:002".into(), name: "B법".into(), kind: "법률".into(), mst: "101".into(), effective: "20260101".into() },
            LawNode { law_id: "대통령령:003".into(), name: "A법 시행령".into(), kind: "대통령령".into(), mst: "102".into(), effective: "20260101".into() },
        ];
        let edges = vec![
            EdgeInput { src_law: "법률:001".into(), dst_law: "법률:002".into(), kind: EdgeKind::Cite, src_art_jo: 1, dst_art_jo: 2, is_external: false },
            EdgeInput { src_law: "법률:002".into(), dst_law: "법률:001".into(), kind: EdgeKind::Junyong, src_art_jo: 2, dst_art_jo: 1, is_external: false },
            EdgeInput { src_law: "법률:001".into(), dst_law: "대통령령:003".into(), kind: EdgeKind::Delegate, src_art_jo: 3, dst_art_jo: 1, is_external: false },
            EdgeInput { src_law: "대통령령:003".into(), dst_law: "미수집법령".into(), kind: EdgeKind::Cite, src_art_jo: 1, dst_art_jo: 0, is_external: true },
        ];
        KlawGraph::build("2026-12-14", laws, vec![], edges)
    }

    #[test]
    fn graph_roundtrip_is_deterministic_and_supports_scc_and_dominators() {
        let g1 = sample_graph();
        let g2 = sample_graph();
        assert_eq!(g1.to_bytes(), g2.to_bytes());
        assert_eq!(g1.sha256_hex(), g2.sha256_hex());

        let dec = KlawGraph::from_bytes(&g1.to_bytes()).unwrap();
        assert_eq!(dec, g1);
        assert_eq!(dec.ext_sentinels, vec!["미수집법령".to_string()]);

        let a = dec.find_law_idx("법률:001").unwrap();
        let b = dec.find_law_idx("법률:002").unwrap();
        let c = dec.find_law_idx("대통령령:003").unwrap();
        assert_eq!(dec.cites(a).len(), 2);
        assert_eq!(dec.cited_by(b).len(), 1);

        let sccs = dec.tarjan_scc();
        assert_eq!(sccs, vec![vec![a, b]]);

        let doms = dec.dominators(a);
        assert_eq!(doms.get(&c), Some(&a));
    }

    #[test]
    fn build_remaps_art_law_idx_across_unsorted_and_duplicate_laws() {
        let laws = vec![
            LawNode { law_id: "법률:900".into(), name: "후순위법".into(), kind: "법률".into(), mst: "1".into(), effective: "20260101".into() },
            LawNode { law_id: "법률:100".into(), name: "선순위법".into(), kind: "법률".into(), mst: "2".into(), effective: "20260101".into() },
            LawNode { law_id: "법률:900".into(), name: "후순위법중복".into(), kind: "법률".into(), mst: "1".into(), effective: "20260101".into() },
        ];
        // 입력 시점 인덱스: 0 -> 법률:900 (제9조), 1 -> 법률:100 (제1조), 2 -> 법률:900 중복 (제9조의2)
        let arts = vec![
            ArtNode { law_idx: 0, jo: 9, jo_br: 0, ord: 0 },
            ArtNode { law_idx: 1, jo: 1, jo_br: 0, ord: 0 },
            ArtNode { law_idx: 2, jo: 9, jo_br: 2, ord: 0 },
        ];
        let g = KlawGraph::build("2026-12-14", laws, arts, vec![]);
        assert_eq!(g.laws.len(), 2);
        let idx_100 = g.find_law_idx("법률:100").unwrap();
        let idx_900 = g.find_law_idx("법률:900").unwrap();
        assert_eq!(idx_100, 0);
        assert_eq!(idx_900, 1);
        assert_eq!(
            g.arts,
            vec![
                ArtNode { law_idx: idx_100, jo: 1, jo_br: 0, ord: 0 },
                ArtNode { law_idx: idx_900, jo: 9, jo_br: 0, ord: 0 },
                ArtNode { law_idx: idx_900, jo: 9, jo_br: 2, ord: 0 },
            ]
        );
    }

    #[test]
    fn from_bytes_rejects_corrupted_csr_invariants() {
        let mut bad = sample_graph();
        bad.fwd_targets[0] = 9999;
        let bytes = bad.to_bytes();
        assert!(KlawGraph::from_bytes(&bytes).is_err());

        let mut bad_off = sample_graph();
        bad_off.fwd_offsets.pop();
        assert!(KlawGraph::from_bytes(&bad_off.to_bytes()).is_err());
    }

    #[test]
    fn zero_copy_graph_view_matches_owned_graph_and_rejects_corruption() {
        let g = sample_graph();
        let bytes = g.to_bytes();
        let view = KlawGraphView::from_arc(Arc::from(bytes.clone())).unwrap();

        assert_eq!(view.snap_date(), g.snap_date);
        assert_eq!(view.laws_len(), g.laws.len());
        assert_eq!(view.arts_len(), g.arts.len());
        assert_eq!(view.ext_sentinels_len(), g.ext_sentinels.len());
        assert_eq!(view.node_count(), g.node_count());
        assert_eq!(view.edge_count(), g.edge_count());

        for (i, l) in g.laws.iter().enumerate() {
            let lv = view.law(i).unwrap();
            assert_eq!(lv.law_id, l.law_id);
            assert_eq!(lv.name, l.name);
            assert_eq!(lv.kind, l.kind);
            assert_eq!(lv.mst, l.mst);
            assert_eq!(lv.effective, l.effective);
            assert_eq!(view.find_law_idx(&l.law_id), g.find_law_idx(&l.law_id));
        }
        assert!(view.find_law_idx("법률:999").is_none());

        for u in 0..g.node_count() as u32 {
            let owned_cites: Vec<(u32, EdgeMeta)> = g.cites(u).into_iter().map(|(v, m)| (v, m.clone())).collect();
            let view_cites: Vec<(u32, EdgeMeta)> = view.cites_iter(u).collect();
            assert_eq!(view_cites, owned_cites);

            let owned_cited_by: Vec<(u32, EdgeMeta)> = g.cited_by(u).into_iter().map(|(v, m)| (v, m.clone())).collect();
            let view_cited_by: Vec<(u32, EdgeMeta)> = view.cited_by_iter(u).collect();
            assert_eq!(view_cited_by, owned_cited_by);
        }

        assert_eq!(view.cites_iter(view.node_count() as u32).count(), 0);
        assert_eq!(view.cited_by_iter(view.node_count() as u32).count(), 0);

        let mut bad = sample_graph();
        bad.fwd_targets[0] = 9999;
        assert!(KlawGraphView::from_arc(Arc::from(bad.to_bytes())).is_err());
    }
}

//! 트랙 간 고정 이진 프레임 규약 (`KEB1` / `KER1`, `#456` 4.2절: `GPU-B` ↔ `GPU-E` ↔ `GPU-F`).
//!
//! - `BatchEarleyReq`: 리틀 엔디안 헤더(`magic = *b"KEB1"`, `bucket_max_len: 16|32|63`,
//!   `start_sym: u8`, `count: u32`, `grammar_sha256: [u8; 32]`) + 문장별 길이 `u8` + 어절별 품사 마스크 `u64` + 전체 SHA-256.
//! - `BatchEarleyResp`: 리틀 엔디안 헤더(`magic = *b"KER1"`, `count: u32`) + 문장별 파싱 성공 플래그(`u8`),
//!   `best_prefix: u8`, 정규 순서 `Dag`(`sym_nodes`, `item_nodes`) + 전체 SHA-256.

use ksem_earley::{Child, Dag, Grammar};
use sha2::{Digest, Sha256};

pub const KEB1_MAGIC: [u8; 4] = *b"KEB1";
pub const KER1_MAGIC: [u8; 4] = *b"KER1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum BucketLen {
    B16 = 16,
    B32 = 32,
    B63 = 63,
}

impl BucketLen {
    /// 길이 버킷 정책 (`6..=16` -> 16, `17..=32` -> 32, `33..=63` -> 63; `n <= 5` 및 `n > 63` 은 CPU 패스트패스 `None`).
    pub fn for_len(n: usize) -> Option<Self> {
        match n {
            6..=16 => Some(Self::B16),
            17..=32 => Some(Self::B32),
            33..=63 => Some(Self::B63),
            _ => None,
        }
    }

    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            16 => Some(Self::B16),
            32 => Some(Self::B32),
            63 => Some(Self::B63),
            _ => None,
        }
    }

    pub fn max_len(self) -> usize {
        self as u8 as usize
    }

    pub fn cells_per_sentence(self) -> usize {
        let m = self.max_len();
        ((m + 1) * (m + 2)) / 2
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WireError {
    TooShort,
    BadMagic,
    BadBucket(u8),
    ChecksumMismatch,
    SentenceExceedsBucket { len: u8, bucket: u8 },
    TruncatedPayload,
    TrailingBytes,
    InvalidFlag(u8),
}

/// 문법 표의 결정적 SHA-256 해시.
pub fn grammar_sha256(g: &Grammar) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update((g.num_syms as u32).to_le_bytes());
    h.update(g.nonterm.to_le_bytes());
    h.update(g.nullable.to_le_bytes());
    h.update((g.elems_sym.map(|x| x as u32).unwrap_or(u32::MAX)).to_le_bytes());
    h.update((g.args_sym.map(|x| x as u32).unwrap_or(u32::MAX)).to_le_bytes());
    h.update((g.rules.len() as u32).to_le_bytes());
    for r in &g.rules {
        h.update((r.lhs as u32).to_le_bytes());
        h.update((r.rhs.len() as u32).to_le_bytes());
        for &s in &r.rhs {
            h.update((s as u32).to_le_bytes());
        }
        h.update(r.req.to_le_bytes());
    }
    h.finalize().into()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchEarleyReq {
    pub bucket_max_len: u8,
    pub start_sym: u8,
    pub grammar_sha256: [u8; 32],
    pub sentences: Vec<Vec<u64>>,
}

impl BatchEarleyReq {
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let Some(bucket) = BucketLen::from_u8(self.bucket_max_len) else {
            return Err(WireError::BadBucket(self.bucket_max_len));
        };
        let bmax = bucket.max_len();
        let mut buf = Vec::with_capacity(74 + self.sentences.len() * 128);
        buf.extend_from_slice(&KEB1_MAGIC);
        buf.push(self.bucket_max_len);
        buf.push(self.start_sym);
        buf.extend_from_slice(&(self.sentences.len() as u32).to_le_bytes());
        buf.extend_from_slice(&self.grammar_sha256);
        for s in &self.sentences {
            if s.len() > bmax {
                return Err(WireError::SentenceExceedsBucket {
                    len: s.len().min(255) as u8,
                    bucket: self.bucket_max_len,
                });
            }
            buf.push(s.len() as u8);
            for &m in s {
                buf.extend_from_slice(&m.to_le_bytes());
            }
        }
        let digest: [u8; 32] = Sha256::digest(&buf).into();
        buf.extend_from_slice(&digest);
        Ok(buf)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, WireError> {
        if bytes.len() < 42 + 32 {
            return Err(WireError::TooShort);
        }
        let (body, tail) = bytes.split_at(bytes.len() - 32);
        let expected: [u8; 32] = Sha256::digest(body).into();
        if expected != tail {
            return Err(WireError::ChecksumMismatch);
        }
        if body[0..4] != KEB1_MAGIC {
            return Err(WireError::BadMagic);
        }
        let bucket_max_len = body[4];
        let Some(bucket) = BucketLen::from_u8(bucket_max_len) else {
            return Err(WireError::BadBucket(bucket_max_len));
        };
        let bmax = bucket.max_len();
        let start_sym = body[5];
        let count = u32::from_le_bytes([body[6], body[7], body[8], body[9]]) as usize;
        let mut grammar_sha256 = [0u8; 32];
        grammar_sha256.copy_from_slice(&body[10..42]);

        let mut pos = 42usize;
        let mut sentences = Vec::with_capacity(count.min((body.len() - 42) + 1));
        for _ in 0..count {
            if pos >= body.len() {
                return Err(WireError::TruncatedPayload);
            }
            let len = body[pos] as usize;
            pos += 1;
            if len > bmax {
                return Err(WireError::SentenceExceedsBucket {
                    len: len as u8,
                    bucket: bucket_max_len,
                });
            }
            let need = len * 8;
            if pos + need > body.len() {
                return Err(WireError::TruncatedPayload);
            }
            let mut masks = Vec::with_capacity(len);
            for _ in 0..len {
                let mut b = [0u8; 8];
                b.copy_from_slice(&body[pos..pos + 8]);
                masks.push(u64::from_le_bytes(b));
                pos += 8;
            }
            sentences.push(masks);
        }
        if pos != body.len() {
            return Err(WireError::TrailingBytes);
        }
        Ok(Self {
            bucket_max_len,
            start_sym,
            grammar_sha256,
            sentences,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EarleyItemResp {
    pub parsed: bool,
    pub best_prefix: u8,
    pub dag: Dag,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchEarleyResp {
    pub items: Vec<EarleyItemResp>,
}

const NONE_U32: u32 = u32::MAX;

impl BatchEarleyResp {
    pub fn encode(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(40 + self.items.len() * 64);
        buf.extend_from_slice(&KER1_MAGIC);
        buf.extend_from_slice(&(self.items.len() as u32).to_le_bytes());
        for it in &self.items {
            buf.push(u8::from(it.parsed));
            buf.push(it.best_prefix);
            if !it.parsed {
                continue;
            }
            buf.extend_from_slice(&(it.dag.sym_nodes.len() as u32).to_le_bytes());
            for sn in &it.dag.sym_nodes {
                buf.extend_from_slice(&(sn.len() as u32).to_le_bytes());
                for &(ri, iid) in sn {
                    buf.extend_from_slice(&(ri as u32).to_le_bytes());
                    buf.extend_from_slice(&iid.map(|x| x as u32).unwrap_or(NONE_U32).to_le_bytes());
                }
            }
            buf.extend_from_slice(&(it.dag.item_nodes.len() as u32).to_le_bytes());
            for in_node in &it.dag.item_nodes {
                buf.extend_from_slice(&(in_node.len() as u32).to_le_bytes());
                for &(prev, child) in in_node {
                    buf.extend_from_slice(&prev.map(|x| x as u32).unwrap_or(NONE_U32).to_le_bytes());
                    match child {
                        Child::Term { m, stem } => {
                            buf.push(0u8);
                            buf.extend_from_slice(&(m as u32).to_le_bytes());
                            buf.extend_from_slice(&(stem as u32).to_le_bytes());
                        }
                        Child::Sym(sid) => {
                            buf.push(1u8);
                            buf.extend_from_slice(&(sid as u32).to_le_bytes());
                        }
                    }
                }
            }
        }
        let digest: [u8; 32] = Sha256::digest(&buf).into();
        buf.extend_from_slice(&digest);
        buf
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, WireError> {
        if bytes.len() < 8 + 32 {
            return Err(WireError::TooShort);
        }
        let (body, tail) = bytes.split_at(bytes.len() - 32);
        let expected: [u8; 32] = Sha256::digest(body).into();
        if expected != tail {
            return Err(WireError::ChecksumMismatch);
        }
        if body[0..4] != KER1_MAGIC {
            return Err(WireError::BadMagic);
        }
        let count = read_u32(body, &mut 4)? as usize;
        let mut pos = 8usize;
        let mut items = Vec::with_capacity(count.min((body.len() - 8) / 2 + 1));
        for _ in 0..count {
            let parsed_b = read_u8(body, &mut pos)?;
            let parsed = match parsed_b {
                0 => false,
                1 => true,
                v => return Err(WireError::InvalidFlag(v)),
            };
            let best_prefix = read_u8(body, &mut pos)?;
            if !parsed {
                items.push(EarleyItemResp {
                    parsed: false,
                    best_prefix,
                    dag: Dag::default(),
                });
                continue;
            }
            let n_sym = read_u32(body, &mut pos)? as usize;
            let mut sym_nodes = Vec::with_capacity(n_sym.min(body.len() - pos + 1));
            for _ in 0..n_sym {
                let deg = read_u32(body, &mut pos)? as usize;
                let mut edges = Vec::with_capacity(deg.min((body.len() - pos) / 8 + 1));
                for _ in 0..deg {
                    let ri = read_u32(body, &mut pos)? as usize;
                    let iid_raw = read_u32(body, &mut pos)?;
                    let iid = if iid_raw == NONE_U32 { None } else { Some(iid_raw as usize) };
                    edges.push((ri, iid));
                }
                sym_nodes.push(edges);
            }
            let n_item = read_u32(body, &mut pos)? as usize;
            let mut item_nodes = Vec::with_capacity(n_item.min(body.len() - pos + 1));
            for _ in 0..n_item {
                let deg = read_u32(body, &mut pos)? as usize;
                let mut edges = Vec::with_capacity(deg.min((body.len() - pos) / 9 + 1));
                for _ in 0..deg {
                    let prev_raw = read_u32(body, &mut pos)?;
                    let prev = if prev_raw == NONE_U32 { None } else { Some(prev_raw as usize) };
                    let kind = read_u8(body, &mut pos)?;
                    let child = match kind {
                        0 => {
                            let m = read_u32(body, &mut pos)? as usize;
                            let stem = read_u32(body, &mut pos)? as usize;
                            Child::Term { m, stem }
                        }
                        1 => {
                            let sid = read_u32(body, &mut pos)? as usize;
                            Child::Sym(sid)
                        }
                        v => return Err(WireError::InvalidFlag(v)),
                    };
                    edges.push((prev, child));
                }
                item_nodes.push(edges);
            }
            items.push(EarleyItemResp {
                parsed: true,
                best_prefix,
                dag: Dag {
                    sym_nodes,
                    item_nodes,
                },
            });
        }
        if pos != body.len() {
            return Err(WireError::TrailingBytes);
        }
        Ok(Self { items })
    }
}

fn read_u8(body: &[u8], pos: &mut usize) -> Result<u8, WireError> {
    if *pos >= body.len() {
        return Err(WireError::TruncatedPayload);
    }
    let v = body[*pos];
    *pos += 1;
    Ok(v)
}

fn read_u32(body: &[u8], pos: &mut usize) -> Result<u32, WireError> {
    if *pos + 4 > body.len() {
        return Err(WireError::TruncatedPayload);
    }
    let v = u32::from_le_bytes([body[*pos], body[*pos + 1], body[*pos + 2], body[*pos + 3]]);
    *pos += 4;
    Ok(v)
}

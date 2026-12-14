//! 샤드 파일을 그룹 단위로 읽는다. 한 번 훑어 그룹 열쇠별 줄 자리(오프셋)만 모으고, 그룹마다 그 줄만 다시 읽는다.
//! 메모리는 (줄 수 × 자리) + 가장 큰 그룹 하나다. 그룹 순서는 파이썬 defaultdict 처럼 처음 나온 순서다.
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::Value;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};

/// 플랫폼 독립 위치 지정 읽기 (Unix `pread`, Windows `OVERLAPPED seek_read`).
#[cfg_attr(not(windows), allow(unused_mut))]
pub fn read_exact_at_file(file: &File, mut buf: &mut [u8], mut off: u64) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.read_exact_at(buf, off)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        while !buf.is_empty() {
            let n = file.seek_read(buf, off)?;
            if n == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "failed to fill whole buffer",
                ));
            }
            buf = &mut buf[n..];
            off += n as u64;
        }
        Ok(())
    }
    #[cfg(not(any(unix, windows)))]
    {
        use std::io::{Read, Seek, SeekFrom};
        let mut c = file.try_clone()?;
        c.seek(SeekFrom::Start(off))?;
        c.read_exact(buf)
    }
}

pub struct Grouped {
    file: File,
    pub groups: Vec<Vec<(u64, u32)>>,
}

#[derive(Deserialize)]
struct K<'a> {
    #[serde(borrow)]
    fam: Option<&'a RawValue>,
    #[serde(borrow)]
    subj: Option<&'a RawValue>,
    #[serde(borrow)]
    act: Option<&'a RawValue>,
    #[serde(borrow)]
    kind: Option<&'a RawValue>,
    #[serde(borrow)]
    term: Option<&'a RawValue>,
    #[serde(borrow)]
    scope_key: Option<&'a RawValue>,
}

#[derive(Clone, Copy)]
pub enum Kind {
    Norm,
    Qty,
    Def,
    Dl,
}

fn need<'a>(r: Option<&'a RawValue>, k: &str) -> &'a str {
    r.unwrap_or_else(|| panic!("레코드에 키 {k:?} 가 없다")).get()
}

/// 그룹 열쇠: 열쇠 값들의 JSON 원문(orjson 이 쓴 것이라 같은 값이면 같은 글)
fn key_of(kind: Kind, line: &[u8]) -> String {
    let k: K = serde_json::from_slice(line).unwrap_or_else(|e| panic!("샤드 줄을 읽지 못함: {e}"));
    let mut s = String::new();
    let mut add = |x: &str| {
        s.push_str(x);
        s.push('\u{0}');
    };
    match kind {
        Kind::Norm => {
            add(need(k.fam, "fam"));
            add(need(k.subj, "subj"));
            add(need(k.act, "act"));
        }
        Kind::Qty => {
            add(need(k.fam, "fam"));
            add(need(k.subj, "subj"));
            add(need(k.act, "act"));
            add(need(k.kind, "kind"));
        }
        Kind::Def => {
            add(need(k.fam, "fam"));
            add(need(k.term, "term"));
            add(k.scope_key.map_or("\"\"", |r| r.get()));
        }
        Kind::Dl => add(need(k.fam, "fam")),
    }
    s
}

impl Grouped {
    pub fn open(path: &str, kind: Kind) -> Grouped {
        let file = File::open(path).unwrap_or_else(|e| panic!("{path}: {e}"));
        let mut rd = BufReader::with_capacity(1 << 20, file.try_clone().unwrap());
        let mut index: HashMap<String, usize> = HashMap::new();
        let mut groups: Vec<Vec<(u64, u32)>> = Vec::new();
        let mut buf = Vec::new();
        let mut off = 0u64;
        loop {
            buf.clear();
            let n = rd.read_until(b'\n', &mut buf).unwrap();
            if n == 0 {
                break;
            }
            let line = buf.strip_suffix(b"\n").unwrap_or(&buf);
            let key = key_of(kind, line);
            let g = *index.entry(key).or_insert_with(|| {
                groups.push(Vec::new());
                groups.len() - 1
            });
            groups[g].push((off, line.len() as u32));
            off += n as u64;
        }
        Grouped { file, groups }
    }

    /// 그룹의 줄들 (원문 바이트)
    pub fn read_raw(&self, g: usize) -> Vec<Vec<u8>> {
        self.groups[g]
            .iter()
            .map(|&(off, len)| {
                let mut buf = vec![0u8; len as usize];
                read_exact_at_file(&self.file, &mut buf, off).unwrap();
                buf
            })
            .collect()
    }

    pub fn read(&self, g: usize) -> Vec<Value> {
        let mut buf = Vec::new();
        self.groups[g]
            .iter()
            .map(|&(off, len)| {
                buf.resize(len as usize, 0);
                read_exact_at_file(&self.file, &mut buf, off).unwrap();
                serde_json::from_slice::<Value>(&buf).unwrap_or_else(|e| panic!("샤드 줄을 읽지 못함: {e}"))
            })
            .collect()
    }
}

//! 입력: 법령의 글 단위와, 다른 법령에 그 조항이 있는지 볼 색인.

use klaw_syntax::Lattice;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// 조·호의 번호는 `번호 × 1000 + 가지번호`(제3조의2 = 3002)입니다. 0은 "그 자리가 없음".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Place {
    #[serde(default)]
    pub art: u32,
    #[serde(default)]
    pub para: u32,
    #[serde(default)]
    pub item: u32,
    #[serde(default)]
    pub mok: u32,
}

#[derive(Debug, Deserialize)]
pub struct Unit {
    #[serde(flatten)]
    pub place: Place,
    /// `article` `para` `item` `mok`
    pub kind: String,
    pub text: String,
    pub lattice: Lattice,
}

#[derive(Debug, Deserialize)]
pub struct Law {
    pub id: String,
    pub name: String,
    pub units: Vec<Unit>,
}

type Items = Vec<(u32, Vec<u32>)>;

#[derive(Debug, Deserialize)]
pub struct Entry {
    pub id: String,
    pub name: String,
    /// 조 → [(항, [(호, [목])])]
    pub arts: HashMap<u32, Vec<(u32, Items)>>,
}

/// 말뭉치에 있는 모든 법령의 이름과 조항 번호
#[derive(Default)]
pub struct Index {
    pub laws: Vec<Entry>,
    by_name: HashMap<String, Option<usize>>,
    ids: HashMap<String, usize>,
}

/// 법령 이름 비교: 띄어쓰기와 가운뎃점의 모양을 보지 않습니다
pub fn key(name: &str) -> String {
    name.chars().filter(|c| !c.is_whitespace()).map(|c| if matches!(c, '·' | '・' | '‧') { 'ㆍ' } else { c }).collect()
}

impl Index {
    pub fn new(laws: Vec<Entry>) -> Index {
        let mut by_name: HashMap<String, Option<usize>> = HashMap::new();
        for (i, l) in laws.iter().enumerate() {
            by_name.entry(key(&l.name)).and_modify(|v| *v = None).or_insert(Some(i));
        }
        let ids = laws.iter().enumerate().map(|(i, l)| (l.id.clone(), i)).collect();
        Index { laws, by_name, ids }
    }

    pub fn by_id(&self, id: &str) -> Option<usize> {
        self.ids.get(id).copied()
    }

    /// 이름이 같은 법령이 둘 이상이면 어느 것인지 모르므로 None
    pub fn find(&self, name: &str) -> Option<usize> {
        self.by_name.get(&key(name)).copied().flatten()
    }

    pub fn has(&self, law: usize, p: Place) -> bool {
        let Some(paras) = self.laws[law].arts.get(&p.art) else { return false };
        if p.para == 0 && p.item == 0 {
            return true;
        }
        // 항 없이 호만 적은 인용은 어느 항에든 그 호가 있으면 된다
        paras.iter().filter(|(no, _)| p.para == 0 || *no == p.para).any(|(_, items)| {
            p.item == 0 || items.iter().any(|(no, moks)| *no == p.item && (p.mok == 0 || moks.contains(&p.mok)))
        })
    }
}

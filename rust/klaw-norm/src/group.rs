//! ksemcheck.group_conflicts 포팅. 충돌 후보마다 옆 기록 한 줄만 받아, 그룹마다 건수·등급·항 쌍과
//! 대표·첫 후보의 옆 기록 자리(파일, 오프셋)만 쥔다. 표시 문자열은 쓸 때 옆 기록을 다시 읽어 만든다.
use crate::py::{arr, dumps, js, Obj};
use crate::rec::label_art;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::io::Write;

const GROUP_SCHEMA: u32 = 2;
const GRADES: [&str; 4] = ["A", "B", "C", "M"];

fn grade_order(g: &str) -> u8 {
    match g {
        "A" => 0,
        "B" => 1,
        "C" => 2,
        "M" => 3,
        _ => panic!("알 수 없는 등급 {g:?}"),
    }
}

/// 옆 기록 한 줄의 자리: (파일 번호, 오프셋, 길이)
pub type Loc = (u32, u64, u32);

struct G {
    sk: u32, // (scope, kind) 이름표 번호
    x_first: bool, // 첫 후보에서 x 가 a 쪽인가
    first_loc: Loc,
    members: u64,
    grades: Vec<(u8, u64)>,
    rd: u64,
    rt: u64,
    paras: BTreeSet<(i128, i128)>,
    rep_rank: (u8, bool, bool),
    rep_pp: (i128, i128),
    rep_loc: Loc,
    first: usize,
}

#[derive(Default)]
pub struct Grouper {
    groups: Vec<G>,
    index: HashMap<Box<str>, u32>,
    group_of: Vec<u32>,
    counts: Vec<(String, u64)>,
    sk_names: Vec<(String, String)>,
    sk_index: HashMap<(String, String), u32>,
}

fn int(v: &Value) -> i128 {
    v.as_number().map(|n| n.to_string()).and_then(|s| s.parse().ok()).expect("정수")
}

pub fn parse_side(line: &[u8]) -> Vec<Value> {
    match serde_json::from_slice::<Value>(line).expect("옆 기록") {
        Value::Array(a) => a,
        _ => panic!("옆 기록이 배열이 아니다"),
    }
}

impl Grouper {
    pub fn add(&mut self, line: &[u8], loc: Loc) {
        let a = parse_side(line);
        let law = |o: usize| a[o].as_str().expect("법령 ID 가 문자열이 아니다");
        let (la, aa, pa) = (law(0), int(&a[1]), int(&a[3]));
        let (lb, ab, pb) = (law(4), int(&a[5]), int(&a[7]));
        let kind = a[8].as_str().unwrap();
        let scope = a[9].as_str().unwrap();
        let grade = a[10].as_str().unwrap();
        let rd = a[11].as_bool().unwrap();
        let rt = a[12].as_bool().unwrap();
        let i = self.group_of.len();
        let ck = format!("{grade}/{kind}/{scope}");
        match self.counts.iter_mut().find(|c| c.0 == ck) {
            Some(c) => c.1 += 1,
            None => self.counts.push((ck, 1)),
        }
        let o = (la, aa).cmp(&(lb, ab)) as i8;
        let ((xl, xa), (yl, ya)) = if o <= 0 { ((la, aa), (lb, ab)) } else { ((lb, ab), (la, aa)) };
        let key = format!("{xl}\u{0}{xa}\u{0}{yl}\u{0}{ya}\u{0}{kind}\u{0}{scope}");
        let gi = match self.index.get(key.as_str()) {
            Some(&g) => g as usize,
            None => {
                let skk = (scope.to_string(), kind.to_string());
                let sk = match self.sk_index.get(&skk) {
                    Some(&s) => s,
                    None => {
                        self.sk_names.push(skk.clone());
                        let s = (self.sk_names.len() - 1) as u32;
                        self.sk_index.insert(skk, s);
                        s
                    }
                };
                self.groups.push(G {
                    sk,
                    x_first: o <= 0,
                    first_loc: loc,
                    members: 0,
                    grades: Vec::new(),
                    rd: 0,
                    rt: 0,
                    paras: BTreeSet::new(),
                    rep_rank: (u8::MAX, true, true),
                    rep_pp: (0, 0),
                    rep_loc: loc,
                    first: i,
                });
                self.index.insert(key.into_boxed_str(), (self.groups.len() - 1) as u32);
                self.groups.len() - 1
            }
        };
        let pp = if o < 0 { (pa, pb) } else if o > 0 { (pb, pa) } else { (pa.min(pb), pa.max(pb)) };
        let g = &mut self.groups[gi];
        let go = grade_order(grade);
        let rank = (go, rd, rt);
        if g.members == 0 || rank < g.rep_rank {
            g.rep_rank = rank;
            g.rep_pp = pp;
            g.rep_loc = loc;
        }
        g.members += 1;
        g.paras.insert(pp);
        match g.grades.iter_mut().find(|e| e.0 == go) {
            Some(e) => e.1 += 1,
            None => g.grades.push((go, 1)),
        }
        g.rd += rd as u64;
        g.rt += rt as u64;
        self.group_of.push(gi as u32);
    }

    /// conflict_groups.jsonl 을 정렬 순서로 쓰고, 후보마다 pair_group 번호를 돌려준다.
    /// read(loc) 는 옆 기록 한 줄을 다시 읽는다.
    pub fn finish<W: Write>(&self, w: &mut W, read: &dyn Fn(Loc) -> Vec<u8>) -> (usize, Vec<u32>) {
        let mut order: Vec<usize> = (0..self.groups.len()).collect();
        order.sort_by_key(|&k| {
            let g = &self.groups[k];
            (g.rep_rank.0, std::cmp::Reverse(g.members), g.first)
        });
        let mut num = vec![0u32; self.groups.len()];
        for (n, &k) in order.iter().enumerate() {
            num[k] = n as u32;
            let g = &self.groups[k];
            let (scope, kind) = &self.sk_names[g.sk as usize];
            let first = parse_side(&read(g.first_loc));
            let side_obj = |o: usize| {
                Obj::new()
                    .raw("law", &dumps(&first[o + 2]))
                    .s("law_id", first[o].as_str().unwrap())
                    .s("art", &label_art(int(&first[o + 1])))
                    .end()
            };
            let (x, y) = if g.x_first { (side_obj(0), side_obj(4)) } else { (side_obj(4), side_obj(0)) };
            let rep_side = parse_side(&read(g.rep_loc));
            let grades = format!(
                "{{{}}}",
                g.grades.iter().map(|(k, v)| format!("{}: {}", js(GRADES[*k as usize]), v)).collect::<Vec<_>>().join(", ")
            );
            let paras = arr(g.paras.iter().map(|(a, b)| format!("[{a}, {b}]")));
            let rep = Obj::new()
                .raw("a", &dumps(&rep_side[13]))
                .raw("b", &dumps(&rep_side[14]))
                .raw("para_pair", &format!("[{}, {}]", g.rep_pp.0, g.rep_pp.1))
                .end();
            let line = Obj::new()
                .n("pair_group", n)
                .n("schema", GROUP_SCHEMA)
                .s("scope", scope)
                .s("kind", kind)
                .raw("x", &x)
                .raw("y", &y)
                .raw("grades", &grades)
                .n("reading_dependent_count", g.rd)
                .n("readings_truncated_count", g.rt)
                .raw("para_pairs", &paras)
                .s("grade", GRADES[g.rep_rank.0 as usize])
                .n("members", g.members)
                .raw("rep", &rep)
                .b("rep_covers_all", g.paras.len() == 1)
                .end();
            writeln!(w, "{line}").unwrap();
        }
        (self.groups.len(), self.group_of.iter().map(|&g| num[g as usize]).collect())
    }

    pub fn counts_json(&self) -> String {
        format!("{{{}}}", self.counts.iter().map(|(k, v)| format!("{}: {}", js(k), v)).collect::<Vec<_>>().join(", "))
    }
}

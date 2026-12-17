//! 법령 dict (klawc.parse_law_xml / skeleton 의 결과) 가운데 kfine·kcap 이 읽는 부분만 담는다.
//! 그리고 `klawc.units`, `ksemcheck.level_of`.

use crate::pyre::Re;
use crate::re;
use serde_json::Value;

#[derive(Debug, Default)]
pub struct Item {
    pub no: i64,
    pub text: String,
    pub subs: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Para {
    pub no: i64,
    pub text: String,
    pub deleted: bool,
    pub items: Vec<Item>,
}

#[derive(Debug, Default)]
pub struct Article {
    pub code: i64,
    pub title: String,
    /// `a.get("text")` (없으면 None)
    pub text: Option<String>,
    pub deleted: bool,
    pub paras: Vec<Para>,
    /// skeleton 이 남긴 과태료 조 본문: (all, [(항, 본문)])
    pub fine_text: Option<(String, Vec<(i64, String)>)>,
}

#[derive(Debug, Default)]
pub struct Annex {
    pub kind: i64,
    pub code: i64,
    pub title: String,
    pub text: String,
}

#[derive(Debug, Default)]
pub struct Law {
    pub id: String,
    pub name: String,
    pub kind: Option<String>,
    pub context: bool,
    pub articles: Vec<Article>,
    pub annexes: Vec<Annex>,
    /// sorted({a["code"] for a in articles})
    pub codes_sorted: Vec<i64>,
}

fn s_of(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    }
}

fn i_of(v: Option<&Value>, what: &str) -> i64 {
    match v {
        Some(Value::Number(n)) => n
            .to_string()
            .parse::<i64>()
            .unwrap_or_else(|_| panic!("{} 이(가) i64 밖: {}", what, n)),
        Some(Value::Bool(b)) => *b as i64,
        _ => panic!("{} 이(가) 정수가 아니다: {:?}", what, v),
    }
}

/// 파이썬 truthiness
fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.to_string().trim_start_matches('-').trim_matches(|c| c == '0' || c == '.') != "",
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

fn arr(v: Option<&Value>) -> &[Value] {
    match v {
        Some(Value::Array(a)) => a,
        _ => &[],
    }
}

fn para_array_has_text(ps: &[Value]) -> bool {
    ps.iter().any(|p| {
        p.get("text").and_then(|x| x.as_str()).is_some_and(|s| !s.is_empty())
            || arr(p.get("items")).iter().any(|it| {
                it.get("text").and_then(|x| x.as_str()).is_some_and(|s| !s.is_empty())
                    || arr(it.get("subs"))
                        .iter()
                        .any(|s| s.get("text").and_then(|x| x.as_str()).is_some_and(|t| !t.is_empty()))
            })
    })
}

impl Law {
    pub fn from_value(v: &Value) -> Law {
        let id = match v.get("id") {
            Some(Value::String(s)) => s.clone(),
            other => panic!("id 가 문자열이 아니다: {:?}", other),
        };
        let context = truthy(v.get("context"));
        let mut articles = Vec::new();
        let mut codes_sorted = Vec::new();
        for a in arr(v.get("articles")) {
            let code = i_of(a.get("code"), "조 번호");
            codes_sorted.push(code);
            let fine_text = match a.get("fine_text") {
                Some(Value::Object(ft)) if !ft.is_empty() => {
                    let all = s_of(ft.get("all"));
                    let ps = arr(ft.get("paras"))
                        .iter()
                        .map(|p| {
                            let p = p.as_array().expect("fine_text.paras 는 [항, 본문]");
                            (i_of(p.first(), "fine_text 항"), s_of(p.get(1)))
                        })
                        .collect();
                    Some((all, ps))
                }
                _ => None,
            };
            let text = match a.get("text") {
                Some(Value::String(s)) => Some(s.clone()),
                _ => None,
            };
            let deleted = truthy(a.get("deleted"));
            let raw_paras = arr(a.get("paras"));
            // 문맥 골격(`context: true`)에서 조·항·호·목 본문이 모두 비어 있으면
            // `codes_sorted` 와 `fine_text` 만 보존하고 빈 `Para`/`Item` 트리는 적재하지 않는다 (#576).
            if context && text.as_deref().unwrap_or("").is_empty() && !para_array_has_text(raw_paras) {
                if fine_text.is_some() {
                    articles.push(Article {
                        code,
                        title: String::new(),
                        text: Some(String::new()),
                        deleted,
                        paras: Vec::new(),
                        fine_text,
                    });
                }
                continue;
            }
            let paras = raw_paras
                .iter()
                .map(|p| Para {
                    no: i_of(p.get("no"), "항 번호"),
                    text: s_of(p.get("text")),
                    deleted: truthy(p.get("deleted")),
                    items: arr(p.get("items"))
                        .iter()
                        .map(|it| Item {
                            no: i_of(it.get("no"), "호 번호"),
                            text: s_of(it.get("text")),
                            subs: arr(it.get("subs")).iter().map(|s| s_of(s.get("text"))).collect(),
                        })
                        .collect(),
                })
                .collect();
            articles.push(Article {
                code,
                title: s_of(a.get("title")),
                text,
                deleted,
                paras,
                fine_text,
            });
        }
        // `kcap` 은 별표를 읽지 않고 `kfine::law_fines` 는 `l.context` 이면 즉시 반환하므로 문맥 법령의 빈 별표는 생략한다 (#576).
        let annexes = if context {
            Vec::new()
        } else {
            arr(v.get("annexes"))
                .iter()
                .map(|x| Annex {
                    kind: i_of(x.get("kind"), "별표 구분"),
                    code: i_of(x.get("code"), "별표 번호"),
                    title: s_of(x.get("title")),
                    text: s_of(x.get("text")),
                })
                .collect()
        };
        codes_sorted.sort();
        codes_sorted.dedup();
        Law {
            id,
            name: s_of(v.get("name")),
            kind: match v.get("kind") {
                Some(Value::String(s)) => Some(s.clone()),
                _ => None,
            },
            context,
            articles,
            annexes,
            codes_sorted,
        }
    }
}

re!(heading, r"^\s*제\d+조(?:의\d+)?(?:\([^)]*\))?");

/// klawc.units: (조, 항, 호, 본문)
pub fn units(law: &Law) -> Vec<(i64, i64, i64, String)> {
    let mut out = Vec::new();
    for a in &law.articles {
        if a.deleted {
            continue;
        }
        out.push((a.code, 0, 0, heading().sub1(a.text.as_deref().unwrap_or(""), "")));
        for p in &a.paras {
            if p.deleted {
                continue;
            }
            out.push((a.code, p.no, 0, p.text.clone()));
            for it in &p.items {
                out.push((a.code, p.no, it.no, format!("{} {}", it.text, it.subs.join(" "))));
            }
        }
    }
    out
}

const LEVEL: [(&str, i64); 17] = [
    ("헌법", 0),
    ("법률", 1),
    ("대통령령", 2),
    ("총리령", 3),
    ("부령", 3),
    ("대법원규칙", 3),
    ("국회규칙", 3),
    ("헌법재판소규칙", 3),
    ("중앙선거관리위원회규칙", 3),
    ("감사원규칙", 3),
    ("훈령", 4),
    ("예규", 4),
    ("고시", 4),
    ("공고", 4),
    ("지침", 4),
    ("조례", 5),
    ("규칙", 6),
];

re!(kind_code, r"C\d{4}");

/// ksemcheck.level_of
pub fn level_of(kind: Option<&str>, name: &str) -> i64 {
    let k = kind.unwrap_or("");
    let kt = k.trim();
    if kind_code().is_full(kt) {
        return if kt == "C0001" { 5 } else { 6 };
    }
    if matches!(kt, "학칙" | "학교규정" | "학교규칙" | "규정" | "내규" | "세칙" | "요령")
        || kt.starts_with("학교")
        || kt.contains("공단")
        || kt.contains("공공기관")
    {
        return 4;
    }
    if let Some(kind) = kind {
        if let Some((_, v)) = LEVEL.iter().find(|(n, _)| *n == kind) {
            return *v;
        }
    }
    // 긴 이름부터 (sorted(key=len, reverse=True) 는 안정 정렬: 같은 길이는 표 순서)
    let mut keys: Vec<(&str, i64)> = LEVEL.to_vec();
    keys.sort_by(|a, b| b.0.chars().count().cmp(&a.0.chars().count()));
    for (n, v) in keys {
        if k.contains(n) {
            return v;
        }
    }
    if name.ends_with("시행령") {
        return 2;
    }
    if name.ends_with("시행규칙") {
        return 3;
    }
    if name.ends_with("조례") {
        return 5;
    }
    1
}

pub fn _unused(_: &Re) {}

#[cfg(test)]
mod level_tests {
    use super::level_of;

    #[test]
    fn school_and_public_rules_map_to_level_4() {
        assert_eq!(level_of(Some("학교규정"), "학칙"), 4);
        assert_eq!(level_of(Some("학교규칙"), "대학원 시행규칙"), 4);
        assert_eq!(level_of(Some("공단규정"), "인사규정"), 4);
        assert_eq!(level_of(Some("법률"), "민법"), 1);
    }

    #[test]
    fn context_law_prunes_empty_paras_while_preserving_codes_and_fine_text() {
        let raw: serde_json::Value = serde_json::from_str(
            r#"{"id":"CTX1","name":"문맥시험법","kind":"법률","context":true,"annexes":[{"kind":1,"code":1000,"title":"","text":""}],"articles":[{"code":1000,"title":"목적","text":"","deleted":false,"paras":[{"no":1,"text":"","deleted":false,"items":[{"no":1000,"text":"","subs":[{"no":1,"text":""}]}]}]},{"code":20000,"title":"과태료","text":"","deleted":false,"paras":[{"no":1,"text":"","deleted":false,"items":[]}],"fine_text":{"all":"1천만원 이하의 과태료를 부과한다.","paras":[[1,"1천만원 이하의 과태료를 부과한다."]]}}]}"#,
        )
        .unwrap();
        let law = super::Law::from_value(&raw);
        assert!(law.context);
        assert_eq!(law.codes_sorted, vec![1000, 20000]);
        assert!(law.annexes.is_empty());
        assert_eq!(law.articles.len(), 1);
        assert_eq!(law.articles[0].code, 20000);
        assert!(law.articles[0].paras.is_empty());
        assert!(law.articles[0].fine_text.is_some());
    }
}

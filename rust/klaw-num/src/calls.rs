//! `klaw-num call`: 함수 하나를 JSON 인자로 부른다. 대조기(compare.py)와 단위 시험이 쓴다.
//! 파이썬 쪽 값의 JSON 꼴: 튜플 → 배열, Fraction → [분자, 분모], frozenset → 정렬한 배열.

use crate::frac::Frac;
use crate::json::J;
use crate::karith::{self, Parsed, E};
use crate::pyre::{byte_idx, char_idx};
use crate::{kcap, kfine, laws};
use num_bigint::BigInt;

fn s(a: &[J], i: usize) -> Result<&str, String> {
    match a.get(i) {
        Some(J::Str(s)) => Ok(s),
        x => Err(format!("인자 {} 는 문자열이어야 한다: {:?}", i, x)),
    }
}
fn int(a: &[J], i: usize) -> Result<BigInt, String> {
    match a.get(i) {
        Some(J::Int(v)) => Ok(v.clone()),
        x => Err(format!("인자 {} 는 정수여야 한다: {:?}", i, x)),
    }
}
fn usz(a: &[J], i: usize) -> Result<usize, String> {
    num_traits::ToPrimitive::to_usize(&int(a, i)?).ok_or_else(|| "음수 위치".to_string())
}
fn i64_(a: &[J], i: usize) -> Result<i64, String> {
    num_traits::ToPrimitive::to_i64(&int(a, i)?).ok_or_else(|| "i64 밖".to_string())
}
fn boolean(a: &[J], i: usize, d: bool) -> Result<bool, String> {
    match a.get(i) {
        None => Ok(d),
        Some(J::Bool(b)) => Ok(*b),
        x => Err(format!("인자 {} 는 참거짓이어야 한다: {:?}", i, x)),
    }
}
fn arr(a: &[J], i: usize) -> Result<&[J], String> {
    match a.get(i) {
        None => Ok(&[]),
        Some(J::Arr(v)) => Ok(v),
        x => Err(format!("인자 {} 는 배열이어야 한다: {:?}", i, x)),
    }
}
fn exprs(a: &[J], i: usize) -> Result<Vec<Parsed>, String> {
    arr(a, i)?
        .iter()
        .map(|x| match x {
            J::Arr(p) if p.len() == 2 => {
                let e = if p[0] == J::Null { None } else { Some(E::from_j(&p[0]).ok_or("식 트리")?) };
                let r = match &p[1] {
                    J::Str(s) => Some(s.clone()),
                    _ => None,
                };
                Ok((e, r))
            }
            _ => Err("exprs 칸은 [트리, 이유]".to_string()),
        })
        .collect()
}
fn ints(v: Vec<BigInt>) -> J {
    J::Arr(v.into_iter().map(J::Int).collect())
}
fn frac(q: &Frac) -> J {
    J::Arr(vec![J::Int(q.n.clone()), J::Int(q.d.clone())])
}
fn opt_e(e: &Option<E>) -> J {
    e.as_ref().map(|e| e.to_j()).unwrap_or(J::Null)
}
fn paras_j(p: &kfine::Paras) -> J {
    match p {
        None => J::Null,
        Some(v) => J::Arr(v.iter().map(|&x| J::i(x)).collect()),
    }
}
fn loc_j(l: &Option<kcap::Loc>) -> J {
    match l {
        None => J::Null,
        Some((a, p, i)) => J::Arr(vec![J::i(*a), J::i(*p), J::i(*i)]),
    }
}

pub fn call(name: &str, a: &[J]) -> Result<J, String> {
    Ok(match name {
        "karith.number" => opt_e(&karith::number(s(a, 0)?)),
        "karith.tokens" => match karith::tokens(s(a, 0)?) {
            None => J::Null,
            Some(t) => J::Arr(t.iter().map(karith::tok_j).collect()),
        },
        "karith.parse_expr" => {
            let (e, r) = karith::parse_expr(s(a, 0)?, &exprs(a, 1)?, boolean(a, 2, true)?);
            J::Arr(vec![opt_e(&e), J::opt_s(r.as_deref())])
        }
        "karith.sane" => J::Bool(karith::sane(s(a, 0)?)),
        "karith.unwrap" => J::Str(karith::unwrap(s(a, 0)?)),
        "karith.is_arith" => J::Bool(karith::is_arith(s(a, 0)?)),
        "karith.box_lines" => match karith::box_lines(s(a, 0)?) {
            None => J::Null,
            Some(v) => J::Arr(v.into_iter().map(J::Str).collect()),
        },
        "karith.formulas" => J::Arr(karith::formulas(s(a, 0)?).iter().map(|f| f.to_j()).collect()),
        "karith.has_table" => J::Bool(karith::has_table(s(a, 0)?)),
        "karith.phrases" => J::Arr(karith::phrases(s(a, 0)?, &exprs(a, 1)?).iter().map(|c| c.to_j()).collect()),
        "karith.show" => {
            let e = match a.first() {
                None | Some(J::Null) => None,
                Some(j) => Some(E::from_j(j).ok_or("식 트리")?),
            };
            J::Str(karith::show(e.as_ref()))
        }
        "karith.krw" => J::Int(karith::krw(s(a, 0)?).map_err(|_| "ValueError".to_string())?),
        "ksem.arith_of" => {
            let ar: Vec<String> = arr(a, 2)?
                .iter()
                .map(|x| match x {
                    J::Str(s) => Ok(s.clone()),
                    _ => Err("arith 는 문자열 목록".to_string()),
                })
                .collect::<Result<_, _>>()?;
            karith::arith_of(s(a, 0)?, s(a, 1)?, &ar)
        }
        "kfine.won" => J::Int(kfine::won_checked(s(a, 0)?).map_err(|e| e.to_string())?),
        "kfine.amounts" => J::Arr(
            kfine::amounts(s(a, 0)?)
                .into_iter()
                .map(|(v, st, en)| J::Arr(vec![J::Int(v), J::i(st as i64), J::i(en as i64)]))
                .collect(),
        ),
        "kfine.law_caps" => ints(kfine::law_caps(s(a, 0)?)),
        "kfine.fine_caps" => ints(kfine::fine_caps(s(a, 0)?)),
        "kfine.table_fines" => ints(kfine::table_fines(s(a, 0)?)),
        "kfine.table_fine_hits" => J::Arr(
            kfine::table_fine_hits(s(a, 0)?)
                .into_iter()
                .map(|(v, p)| J::Arr(vec![J::Int(v), J::i(p as i64)]))
                .collect(),
        ),
        "kfine.table_context" => {
            let t = s(a, 0)?;
            let tl = kfine::Lines::new(t);
            let (b, f) = kfine::table_context(t, byte_idx(t, usz(a, 1)?), byte_idx(t, usz(a, 2)?), &tl);
            J::Arr(vec![J::Str(b), J::Str(f)])
        }
        "kfine.row_span" => {
            let t = s(a, 0)?;
            let tl = kfine::Lines::new(t);
            let (lo, hi) = kfine::row_span(&tl, byte_idx(t, usz(a, 1)?));
            J::Arr(vec![J::i(lo as i64), J::i(hi as i64)])
        }
        "kfine.row_text" => {
            let t = s(a, 0)?;
            let tl = kfine::Lines::new(t);
            J::Str(kfine::row_text(&tl, byte_idx(t, usz(a, 1)?)))
        }
        "kfine.label" => J::Str(kfine::label(&int(a, 0)?)),
        "kfine.paras_at" => {
            let t = s(a, 0)?;
            paras_j(&kfine::paras_at(t, byte_idx(t, usz(a, 1)?)))
        }
        "kfine.parent_cites" => {
            let codes: Vec<i64> = arr(a, 1)?
                .iter()
                .map(|x| match x {
                    J::Int(v) => num_traits::ToPrimitive::to_i64(v).ok_or("i64 밖".to_string()),
                    _ => Err("codes 는 정수 목록".to_string()),
                })
                .collect::<Result<_, _>>()?;
            let r = kfine::parent_cites(s(a, 0)?, &codes);
            if boolean(a, 2, false)? {
                J::Arr(r.iter().map(|(c, p)| J::Arr(vec![J::i(*c), paras_j(p)])).collect())
            } else {
                J::Arr(r.iter().map(|(c, _)| J::i(*c)).collect())
            }
        }
        "kfine.sentence_fines" => ints(kfine::sentence_fines(s(a, 0)?)),
        "kfine.fine_clauses" => J::Arr(kfine::fine_clauses(s(a, 0)?).into_iter().map(J::s).collect()),
        "kfine.local_fines" => J::Arr(
            kfine::local_fines(s(a, 0)?, s(a, 1).unwrap_or(""))
                .into_iter()
                .map(|(v, k)| J::Arr(vec![J::Int(v), J::s(k.name())]))
                .collect(),
        ),
        "kcap.value" => match kcap::value(s(a, 0)?) {
            None => J::Null,
            Some((k, q)) => J::Arr(vec![J::s(k), frac(&q)]),
        },
        "kcap.caps_for" => {
            thread_local! {
                static CC: std::cell::RefCell<kcap::CapsCache> = std::cell::RefCell::new(kcap::CapsCache::default());
            }
            let r = CC.with(|c| kcap::caps_for(s(a, 0).unwrap_or(""), s(a, 1).unwrap_or(""), &mut c.borrow_mut()));
            J::Arr(
                r
                    .into_iter()
                    .map(|c| {
                        J::Arr(vec![
                            J::s(c.kind),
                            J::Arr(c.bounds.iter().map(|(u, st, q)| J::Arr(vec![J::Bool(*u), J::Bool(*st), frac(q)])).collect()),
                            J::Str(c.ctext),
                            J::Str(c.pre),
                        ])
                    })
                    .collect(),
            )
        }
        "kcap.values" => {
            let kids: Vec<String> = arr(a, 2)?
                .iter()
                .map(|x| match x {
                    J::Str(s) => Ok(s.clone()),
                    _ => Err("kids 는 문자열 목록".to_string()),
                })
                .collect::<Result<_, _>>()?;
            match kcap::values(s(a, 0)?, s(a, 1)?, &kids, None)? {
                Ok(v) => J::Arr(v.iter().map(|(k, q, t)| J::Arr(vec![J::s(k), frac(q), J::s(t)])).collect()),
                Err(w) => J::Arr(vec![J::Null, J::s(w)]),
            }
        }
        "kcap.definitions" => J::Arr(
            kcap::definitions(s(a, 0)?)
                .into_iter()
                .map(|(w, l, v, b)| J::Arr(vec![J::Str(w), loc_j(&l), J::opt_s(v.as_deref()), J::opt_s(b)]))
                .collect(),
        ),
        "kcap.loc" => loc_j(&Some(kcap::loc(s(a, 0)?))),
        "kcap.locstr" => J::Str(kcap::locstr(i64_(a, 0)?, i64_(a, 1)?, i64_(a, 2)?)),
        "kcap.fmt" => {
            let q = match a.get(1) {
                Some(J::Arr(v)) if v.len() == 2 => match (&v[0], &v[1]) {
                    (J::Int(n), J::Int(d)) => Frac::new(n.clone(), d.clone()),
                    _ => return Err("분수".into()),
                },
                _ => return Err("분수".into()),
            };
            J::Str(kcap::fmt(s(a, 0)?, &q))
        }
        "level_of" => {
            let k = match a.first() {
                Some(J::Str(s)) => Some(s.as_str()),
                _ => None,
            };
            J::i(laws::level_of(k, s(a, 1).unwrap_or("")))
        }
        _ => return Err(format!("모르는 함수: {}", name)),
    })
}

pub fn _unused() -> usize {
    char_idx("", 0)
}

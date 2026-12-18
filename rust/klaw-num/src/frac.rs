//! `fractions.Fraction` 을 큰 정수 유리수로 옮긴 것: 문자열 읽기, `round`, `int`, `float`, `format(x, "g")`.

use crate::pyre::Re;
use num_bigint::{BigInt, Sign};
use num_integer::Integer;
use num_traits::{One, Signed, ToPrimitive, Zero};
use std::cmp::Ordering;
use std::sync::OnceLock;

/// `Fraction("1e10000000")` 이 만들 수 있는 지수의 상한(#754). 십진 10만 자리는 넉넉하다.
const MAX_EXP: usize = 100_000;
/// 정수부·소수부·분모의 자릿수 상한(#817). 예전에는 지수만 막아 `9` 가 100만 자리인 소수·정수가
/// 크기 제한 없이 거듭제곱과 큰 정수를 만들었다.
const MAX_DIGITS: usize = 100_000;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Frac {
    pub n: BigInt,
    pub d: BigInt,
}

impl Frac {
    pub fn new(n: BigInt, d: BigInt) -> Frac {
        assert!(!d.is_zero(), "ZeroDivisionError");
        let g = n.gcd(&d);
        let (mut n, mut d) = if g.is_zero() { (n, d) } else { (n / &g, d / &g) };
        if d.is_negative() {
            n = -n;
            d = -d;
        }
        Frac { n, d }
    }
    pub fn int(v: BigInt) -> Frac {
        Frac { n: v, d: BigInt::one() }
    }
    pub fn from_i64(v: i64) -> Frac {
        Frac::int(BigInt::from(v))
    }
    pub fn zero() -> Frac {
        Frac::from_i64(0)
    }
    pub fn is_zero(&self) -> bool {
        self.n.is_zero()
    }
    pub fn add(&self, o: &Frac) -> Frac {
        Frac::new(&self.n * &o.d + &o.n * &self.d, &self.d * &o.d)
    }
    pub fn mul(&self, o: &Frac) -> Frac {
        Frac::new(&self.n * &o.n, &self.d * &o.d)
    }
    pub fn div(&self, o: &Frac) -> Frac {
        Frac::new(&self.n * &o.d, &self.d * &o.n)
    }
    pub fn mul_i(&self, k: i64) -> Frac {
        self.mul(&Frac::from_i64(k))
    }
    /// 파이썬 `round(Fraction)`: 반올림은 짝수 쪽 (banker's rounding)
    pub fn round(&self) -> BigInt {
        let (fl, r) = self.n.div_mod_floor(&self.d);
        let two_r: BigInt = &r * 2;
        match two_r.cmp(&self.d) {
            Ordering::Less => fl,
            Ordering::Greater => fl + 1,
            Ordering::Equal => {
                if fl.is_even() {
                    fl
                } else {
                    fl + 1
                }
            }
        }
    }
    /// 파이썬 `int(Fraction)`: 0 쪽으로 버림
    pub fn trunc(&self) -> BigInt {
        &self.n / &self.d
    }
    /// 파이썬 `str(Fraction)`
    pub fn to_str(&self) -> String {
        if self.d.is_one() {
            self.n.to_string()
        } else {
            format!("{}/{}", self.n, self.d)
        }
    }
    /// `float(Fraction)` = 정수 나눗셈의 정확한 반올림(짝수 쪽)
    pub fn to_f64(&self) -> f64 {
        if self.n.is_zero() {
            return 0.0;
        }
        let neg = self.n.is_negative();
        let n = self.n.abs();
        let d = &self.d;
        let k: i64 = 55 + d.bits() as i64 - n.bits() as i64;
        let (num, den) = if k >= 0 {
            (&n << (k as usize), d.clone())
        } else {
            (n.clone(), d << ((-k) as usize))
        };
        let (q, r) = num.div_rem(&den);
        let extra = q.bits() as i64 - 53;
        assert!(extra >= 1);
        let mut m: BigInt = &q >> (extra as usize);
        let low: BigInt = &q - (&m << (extra as usize));
        let half: BigInt = BigInt::one() << ((extra - 1) as usize);
        let up = match low.cmp(&half) {
            Ordering::Greater => true,
            Ordering::Less => false,
            Ordering::Equal => !r.is_zero() || m.is_odd(),
        };
        if up {
            m += 1;
        }
        let mut e = extra - k;
        // 반올림으로 가수가 54비트가 되면 한 칸 접고 지수를 올린다.
        if m.bits() > 53 {
            m >>= 1;
            e += 1;
        }
        // #867: 정규수는 비트를 직접 만들고, 비정규 구간은 최소 비정규 단위(2^-1074)로 반올림해
        // `가수 × 2^e` 의 밑수 거듭제곱이 0 으로 떨어지는 것을 피한다.
        if e >= -1074 {
            let exp = e + 1075;
            if exp >= 2047 {
                return if neg { f64::NEG_INFINITY } else { f64::INFINITY };
            }
            let frac = (&m - (BigInt::one() << 52usize)).to_u64().unwrap();
            let v = f64::from_bits(((exp as u64) << 52) | frac);
            return if neg { -v } else { v };
        }
        // e < -1074: 비정규 구간. 53비트 가수 m 을 다시 반올림하면 2단계 반올림(double rounding)으로
        // 절반 경계 근처 값이 어긋나므로, 원 분수 n/d 를 최소 비정규 단위(2^-1074)로 한 번만 반올림한다.
        if (n.bits() as i64) - (d.bits() as i64) < -1076 {
            return if neg { -0.0 } else { 0.0 };
        }
        let (q2, r2) = (&n << 1074usize).div_rem(d);
        let two_r2: BigInt = &r2 << 1usize;
        let up2 = match two_r2.cmp(d) {
            Ordering::Greater => true,
            Ordering::Less => false,
            Ordering::Equal => q2.is_odd(),
        };
        let kint = if up2 { q2 + 1 } else { q2 };
        if kint.is_zero() {
            return if neg { -0.0 } else { 0.0 };
        }
        let v = f64::from_bits(kint.to_u64().unwrap());
        if neg {
            -v
        } else {
            v
        }
    }
    pub fn from_f64(x: f64) -> Frac {
        // 무한대·NaN 을 거대한 유한 분수로 바꾸면 그 값이 그대로 결과에 나간다(#754).
        assert!(x.is_finite(), "유한한 수가 아니다: {}", x);
        if x == 0.0 {
            return Frac::zero();
        }
        let bits = x.to_bits();
        let neg = bits >> 63 == 1;
        let ex = ((bits >> 52) & 0x7ff) as i64;
        let mant = bits & ((1u64 << 52) - 1);
        let (m, e) = if ex == 0 { (mant, -1074) } else { (mant | (1u64 << 52), ex - 1075) };
        let mut n = BigInt::from(m);
        let mut d = BigInt::one();
        if e >= 0 {
            n <<= e as usize;
        } else {
            d <<= (-e) as usize;
        }
        if neg {
            n = -n;
        }
        Frac::new(n, d)
    }
    /// `Fraction(s)` 문자열 읽기. 받지 않는 문자열은 None (파이썬 ValueError).
    pub fn parse(s: &str) -> Option<Frac> {
        static R: OnceLock<Re> = OnceLock::new();
        let r = R.get_or_init(|| {
            Re::new(
                r"\s*(?P<sign>[-+]?)(?=\d|\.\d)(?P<num>\d*|\d+(?:_\d+)*)(?:(?:\s*/\s*(?P<denom>\d+(?:_\d+)*))?|(?:\.(?P<decimal>\d*|\d+(?:_\d+)*))?(?:[Ee](?P<exp>[-+]?\d+(?:_\d+)*))?)\s*",
            )
        });
        let m = r.fullmatch(s)?;
        let digit_count = |t: &str| t.chars().filter(|&c| c != '_').count();
        // #817: 자릿수 상한을 넘는 정수부·소수부·분모는 받지 않는다.
        for g in ["num", "denom", "decimal"] {
            if digit_count(m.g(r.idx(g)).unwrap_or("")) > MAX_DIGITS {
                return None;
            }
        }
        let mut num = dec_int(m.g(r.idx("num")).unwrap_or(""));
        let mut den = BigInt::one();
        if let Some(dn) = m.g(r.idx("denom")).filter(|x| !x.is_empty()) {
            den = dec_int(dn);
            if den.is_zero() {
                return None; // ZeroDivisionError
            }
        } else {
            if let Some(dec) = m.g(r.idx("decimal")).filter(|x| !x.is_empty()) {
                let dec: String = dec.chars().filter(|&c| c != '_').collect();
                let scale = num_traits::pow(BigInt::from(10), dec.chars().count());
                num = num * &scale + dec_int(&dec);
                den *= scale;
            }
            if let Some(ex) = m.g(r.idx("exp")).filter(|x| !x.is_empty()) {
                let (neg, body) = match ex.chars().next() {
                    Some('-') => (true, &ex[1..]),
                    Some('+') => (false, &ex[1..]),
                    _ => (false, ex),
                };
                // 지수 몸통이 지나치게 길면 큰 정수를 만들기 전에 거절한다.
                if digit_count(body) > 7 {
                    return None;
                }
                let e = dec_int(body).to_usize()?;
                // 지수에 상한이 없으면 `1e10000000` 이 기가바이트짜리 거듭제곱을 만든다(#754).
                if e > MAX_EXP {
                    return None;
                }
                let p = num_traits::pow(BigInt::from(10), e);
                if neg {
                    den *= p;
                } else {
                    num *= p;
                }
            }
        }
        if m.g(r.idx("sign")) == Some("-") {
            num = -num;
        }
        Some(Frac::new(num, den))
    }
}

impl PartialOrd for Frac {
    fn partial_cmp(&self, o: &Frac) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Frac {
    fn cmp(&self, o: &Frac) -> Ordering {
        (&self.n * &o.d).cmp(&(&o.n * &self.d))
    }
}

/// 유니코드 10진 숫자열(밑줄 허용) → 정수. 빈 문자열은 0.
pub fn dec_int(s: &str) -> BigInt {
    let mut digits = String::with_capacity(s.len());
    for c in s.chars() {
        if c == '_' {
            continue;
        }
        let v = klaw_xml::py::decimal_value(c).expect("10진 숫자");
        digits.push(char::from_digit(v, 10).unwrap());
    }
    if digits.is_empty() {
        return BigInt::zero();
    }
    BigInt::parse_bytes(digits.as_bytes(), 10).unwrap()
}

/// 파이썬 `format(x, "g")` (정밀도 6)
pub fn fmt_g(x: f64) -> String {
    if x == 0.0 {
        return if x.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x < 0.0 { "-inf".into() } else { "inf".into() };
    }
    const P: i64 = 6;
    let neg = x < 0.0;
    let q = Frac::from_f64(x.abs());
    // 10^e <= q < 10^(e+1)
    let mut e: i64 = (x.abs().log10().floor()) as i64;
    let ten = |k: i64| -> Frac {
        if k >= 0 {
            Frac::int(num_traits::pow(BigInt::from(10), k as usize))
        } else {
            Frac::new(BigInt::one(), num_traits::pow(BigInt::from(10), (-k) as usize))
        }
    };
    while q < ten(e) {
        e -= 1;
    }
    while q >= ten(e + 1) {
        e += 1;
    }
    let mut dd = q.mul(&ten(P - 1 - e)).round();
    if dd == num_traits::pow(BigInt::from(10), P as usize) {
        dd = num_traits::pow(BigInt::from(10), (P - 1) as usize);
        e += 1;
    }
    let digits = dd.to_string(); // P 자리
    let body = if -4 <= e && e < P {
        // 고정 소수점: 소수 P-1-e 자리
        let frac_n = (P - 1 - e) as usize;
        let s = if e >= 0 {
            let (a, b) = digits.split_at((e + 1) as usize);
            if b.is_empty() { a.to_string() } else { format!("{}.{}", a, b) }
        } else {
            format!("0.{}{}", "0".repeat((-e - 1) as usize), digits)
        };
        let _ = frac_n;
        strip_zeros(&s)
    } else {
        let (a, b) = digits.split_at(1);
        let m = strip_zeros(&format!("{}.{}", a, b));
        format!("{}e{}{:02}", m, if e < 0 { '-' } else { '+' }, e.abs())
    };
    if neg {
        format!("-{}", body)
    } else {
        body
    }
}

fn strip_zeros(s: &str) -> String {
    if s.contains('.') {
        let t = s.trim_end_matches('0');
        t.trim_end_matches('.').to_string()
    } else {
        s.to_string()
    }
}

pub fn big_sign(b: &BigInt) -> Sign {
    b.sign()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn g() {
        assert_eq!(fmt_g(10.0), "10");
        assert_eq!(fmt_g(0.15), "0.15");
        assert_eq!(fmt_g(1234567.0), "1.23457e+06");
        assert_eq!(fmt_g(0.0001), "0.0001");
        assert_eq!(fmt_g(0.00001), "1e-05");
        assert_eq!(fmt_g(100.0 / 3.0), "33.3333");
        assert_eq!(fmt_g(123456.0), "123456");
        assert_eq!(fmt_g(1234565.0), "1.23456e+06");
        assert_eq!(Frac::new(1.into(), 3.into()).to_f64(), 1.0 / 3.0);
        assert_eq!(Frac::parse("1.50").unwrap(), Frac::new(3.into(), 2.into()));
        assert!(Frac::parse(".").is_none());
        assert!(Frac::parse("1.2.3").is_none());
        assert_eq!(Frac::parse("1.").unwrap(), Frac::from_i64(1));
        assert_eq!(Frac::new(5.into(), 2.into()).round(), BigInt::from(2));
        assert_eq!(Frac::new(7.into(), 2.into()).round(), BigInt::from(4));
    }
}

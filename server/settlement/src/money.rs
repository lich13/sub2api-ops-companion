use crate::error::{Error, Result};
use num_bigint::BigInt;
use num_integer::Integer;
use num_traits::{One, Signed, ToPrimitive, Zero};
use serde_json::{Value, json};
use std::{borrow::Cow, collections::BTreeMap, str::FromStr, sync::LazyLock};

const POW10_I128: [i128; 39] = {
    let mut table = [1_i128; 39];
    let mut i = 1;
    while i < 39 {
        table[i] = table[i - 1] * 10;
        i += 1;
    }
    table
};

const POW10_U128: [u128; 39] = {
    let mut table = [1_u128; 39];
    let mut i = 1;
    while i < 39 {
        table[i] = table[i - 1] * 10;
        i += 1;
    }
    table
};

static POW10: LazyLock<[BigInt; 65]> =
    LazyLock::new(|| std::array::from_fn(|i| BigInt::from(10u8).pow(i as u32)));

fn pow_cow(n: i64) -> Cow<'static, BigInt> {
    if let Ok(idx) = usize::try_from(n)
        && let Some(v) = POW10.get(idx)
    {
        Cow::Borrowed(v)
    } else {
        Cow::Owned(BigInt::from(10u8).pow(n as u32))
    }
}

fn decimal_len_u128(x: u128) -> i64 {
    if x == 0 { 1 } else { i64::from(x.ilog10()) + 1 }
}

fn decimal_len_abs(x: &BigInt) -> i64 {
    debug_assert!(!x.is_negative());
    if x.is_zero() {
        return 1;
    }
    let mut d = (((x.bits() - 1) as f64) * std::f64::consts::LOG10_2) as i64 + 1;
    if d > 1 && *x < *pow_cow(d - 1) {
        d -= 1;
    } else if *x >= *pow_cow(d) {
        d += 1;
    }
    d
}

#[derive(Clone, Debug)]
enum Coeff {
    Small(i128),
    Big(BigInt),
}

impl PartialEq for Coeff {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Small(a), Self::Small(b)) => a == b,
            (Self::Big(a), Self::Big(b)) => a == b,
            (Self::Small(a), Self::Big(b)) | (Self::Big(b), Self::Small(a)) => {
                b.to_i128() == Some(*a)
            }
        }
    }
}

impl Eq for Coeff {}

impl Coeff {
    fn from_bigint(b: BigInt) -> Self {
        match b.to_i128() {
            Some(v) => Self::Small(v),
            None => Self::Big(b),
        }
    }
    fn to_bigint(&self) -> BigInt {
        match self {
            Self::Small(v) => BigInt::from(*v),
            Self::Big(b) => b.clone(),
        }
    }
    fn to_bigint_cow(&self) -> Cow<'_, BigInt> {
        match self {
            Self::Small(v) => Cow::Owned(BigInt::from(*v)),
            Self::Big(b) => Cow::Borrowed(b),
        }
    }
    fn is_zero(&self) -> bool {
        match self {
            Self::Small(v) => *v == 0,
            Self::Big(b) => b.is_zero(),
        }
    }
    fn is_positive(&self) -> bool {
        match self {
            Self::Small(v) => *v > 0,
            Self::Big(b) => b.is_positive(),
        }
    }
    fn is_negative(&self) -> bool {
        match self {
            Self::Small(v) => *v < 0,
            Self::Big(b) => b.is_negative(),
        }
    }
    fn bit_len(&self) -> u64 {
        match self {
            Self::Small(0) => 0,
            Self::Small(v) => 128 - u64::from(v.unsigned_abs().leading_zeros()),
            Self::Big(b) => b.bits(),
        }
    }
    fn add_small(&mut self, rhs: i128) {
        match self {
            Self::Small(v) => {
                if let Some(sum) = v.checked_add(rhs) {
                    *v = sum;
                } else {
                    *self = Self::Big(BigInt::from(*v) + rhs);
                }
            }
            Self::Big(b) => *b += rhs,
        }
    }
    fn mul_pow10(&mut self, exp: i64) {
        if exp == 0 || self.is_zero() {
            return;
        }
        match self {
            Self::Small(v) => {
                if let Ok(idx) = usize::try_from(exp)
                    && let Some(&factor) = POW10_I128.get(idx)
                    && let Some(prod) = v.checked_mul(factor)
                {
                    *v = prod;
                    return;
                }
                *self = Self::Big(BigInt::from(*v) * pow_cow(exp).as_ref());
            }
            Self::Big(b) => {
                if let Ok(idx) = usize::try_from(exp)
                    && let Some(&factor) = POW10_U128.get(idx)
                {
                    *b *= factor;
                } else {
                    *b *= pow_cow(exp).as_ref();
                }
            }
        }
    }
    fn scaled_bigint(&self, exp: i64) -> BigInt {
        if exp == 0 {
            return self.to_bigint();
        }
        if self.is_zero() {
            return BigInt::zero();
        }
        match self {
            Self::Small(v) => {
                if let Ok(idx) = usize::try_from(exp)
                    && let Some(&factor) = POW10_I128.get(idx)
                    && let Some(prod) = v.checked_mul(factor)
                {
                    return BigInt::from(prod);
                }
                BigInt::from(*v) * pow_cow(exp).as_ref()
            }
            Self::Big(b) => b * pow_cow(exp).as_ref(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decimal {
    coeff: Coeff,
    scale: i64,
    negative_zero: bool,
}

impl Decimal {
    pub fn zero() -> Self {
        Self {
            coeff: Coeff::Small(0),
            scale: 0,
            negative_zero: false,
        }
    }
    pub fn is_zero(&self) -> bool {
        self.coeff.is_zero()
    }
    pub fn positive(&self) -> bool {
        self.coeff.is_positive()
    }
    pub fn bit_len(&self) -> u64 {
        self.coeff.bit_len()
    }
    pub(crate) fn scale(&self) -> i64 {
        self.scale
    }
    pub(crate) fn scaled_bigint(&self, target_scale: i64) -> BigInt {
        self.coeff.scaled_bigint(target_scale - self.scale)
    }
    pub(crate) fn coeff_bigint(&self) -> BigInt {
        self.coeff.to_bigint()
    }
    pub fn parse(s: &str) -> Result<Self> {
        let s = s.trim();
        if s.len() <= 16
            && ["nan", "snan", "infinity", "inf"].contains(
                &s.trim_start_matches(['-', '+'])
                    .to_ascii_lowercase()
                    .as_str(),
            )
        {
            return Err(Error::invalid("消费记录包含无效或负数金额"));
        }
        let (mantissa, exponent) = if let Some(i) = s.find(['e', 'E']) {
            (
                &s[..i],
                s[i + 1..]
                    .parse::<i64>()
                    .map_err(|_| Error::invalid("消费金额无效"))?,
            )
        } else {
            (s, 0)
        };
        let negative = mantissa.starts_with('-');
        let mantissa = mantissa.trim_start_matches(['-', '+']);
        let mut pieces = mantissa.split('.');
        let whole = pieces.next().unwrap_or("");
        let fraction = pieces.next().unwrap_or("");
        if pieces.next().is_some()
            || (whole.is_empty() && fraction.is_empty())
            || !whole
                .bytes()
                .chain(fraction.bytes())
                .all(|b| b.is_ascii_digit())
        {
            return Err(Error::invalid("消费金额无效"));
        }
        let scale = (fraction.len() as i64)
            .checked_sub(exponent)
            .ok_or_else(|| Error::invalid("消费金额无效"))?;
        // Bound exponent work; source NUMERIC and accepted CSV amounts are far below this.
        if scale.abs() > 10000 || whole.len() + fraction.len() > 10000 {
            return Err(Error::invalid("消费金额无效"));
        }
        let mut acc: u128 = 0;
        let mut sig_digits: usize = 0;
        let mut overflow = false;
        for b in whole.bytes().chain(fraction.bytes()) {
            if sig_digits == 0 && b == b'0' {
                continue;
            }
            sig_digits += 1;
            if sig_digits <= 38 {
                acc = acc * 10 + u128::from(b - b'0');
            } else {
                overflow = true;
                break;
            }
        }
        let coeff = if sig_digits == 0 {
            Coeff::Small(0)
        } else if !overflow {
            // 10^38 - 1 < i128::MAX (~1.7e38), so <= 38 decimal digits always fit in i128.
            Coeff::Small(acc as i128)
        } else {
            Coeff::from_bigint(
                BigInt::from_str(&format!("{whole}{fraction}"))
                    .map_err(|_| Error::invalid("消费金额无效"))?,
            )
        };
        if negative && !coeff.is_zero() {
            return Err(Error::invalid("消费记录包含无效或负数金额"));
        }
        Ok(Self {
            coeff,
            scale,
            negative_zero: negative,
        })
    }
    pub fn add(&mut self, other: &Self) {
        match self.scale.cmp(&other.scale) {
            std::cmp::Ordering::Equal => match (&mut self.coeff, &other.coeff) {
                (Coeff::Small(a), Coeff::Small(b)) => {
                    if let Some(sum) = a.checked_add(*b) {
                        *a = sum;
                    } else {
                        self.coeff = Coeff::Big(BigInt::from(*a) + *b);
                    }
                }
                (Coeff::Big(a), Coeff::Small(b)) => *a += *b,
                (Coeff::Small(a), Coeff::Big(b)) => {
                    self.coeff = Coeff::from_bigint(b + *a);
                }
                (Coeff::Big(a), Coeff::Big(b)) => *a += b,
            },
            std::cmp::Ordering::Less => {
                let diff = other.scale - self.scale;
                self.coeff.mul_pow10(diff);
                match (&mut self.coeff, &other.coeff) {
                    (Coeff::Small(a), Coeff::Small(b)) => {
                        if let Some(sum) = a.checked_add(*b) {
                            *a = sum;
                        } else {
                            self.coeff = Coeff::Big(BigInt::from(*a) + *b);
                        }
                    }
                    (Coeff::Big(a), Coeff::Small(b)) => *a += *b,
                    (Coeff::Small(a), Coeff::Big(b)) => {
                        self.coeff = Coeff::from_bigint(b + *a);
                    }
                    (Coeff::Big(a), Coeff::Big(b)) => *a += b,
                }
                self.scale = other.scale;
            }
            std::cmp::Ordering::Greater => {
                let diff = self.scale - other.scale;
                if let Coeff::Small(b) = other.coeff
                    && let Ok(idx) = usize::try_from(diff)
                    && let Some(&factor) = POW10_I128.get(idx)
                    && let Some(scaled) = b.checked_mul(factor)
                {
                    self.coeff.add_small(scaled);
                } else {
                    let scaled = other.coeff.scaled_bigint(diff);
                    let mut sum = self.coeff.to_bigint();
                    sum += scaled;
                    self.coeff = Coeff::from_bigint(sum);
                }
            }
        }
        self.negative_zero = false;
    }
    /// Add a decimal string in-place without allocating for ordinary non-negative
    /// ASCII decimals (`<=38` digits).
    pub fn add_str(&mut self, s: &str) -> Result<()> {
        if self.scale >= 0 && !s.is_empty() && s.len() <= 39 {
            let mut acc: u128 = 0;
            let mut digits: usize = 0;
            let mut frac: Option<usize> = None;
            let mut plain = true;
            for b in s.bytes() {
                if b.is_ascii_digit() {
                    if digits < 38 {
                        acc = acc * 10 + u128::from(b - b'0');
                        digits += 1;
                        if let Some(f) = &mut frac {
                            *f += 1;
                        }
                    } else {
                        plain = false;
                        break;
                    }
                } else if b == b'.' && frac.is_none() {
                    frac = Some(0);
                } else {
                    plain = false;
                    break;
                }
            }
            if plain && digits > 0 {
                let scale = frac.unwrap_or(0) as i64;
                if acc == 0 {
                    if scale > self.scale {
                        self.coeff.mul_pow10(scale - self.scale);
                        self.scale = scale;
                    }
                    self.negative_zero = false;
                    return Ok(());
                }
                let acc_i128 = acc as i128;
                match self.scale.cmp(&scale) {
                    std::cmp::Ordering::Equal => {
                        self.coeff.add_small(acc_i128);
                        self.negative_zero = false;
                        return Ok(());
                    }
                    std::cmp::Ordering::Less => {
                        self.coeff.mul_pow10(scale - self.scale);
                        self.coeff.add_small(acc_i128);
                        self.scale = scale;
                        self.negative_zero = false;
                        return Ok(());
                    }
                    std::cmp::Ordering::Greater if self.scale - scale <= 38 => {
                        let factor = POW10_I128[(self.scale - scale) as usize];
                        if let Some(scaled) = acc_i128.checked_mul(factor) {
                            self.coeff.add_small(scaled);
                            self.negative_zero = false;
                            return Ok(());
                        }
                    }
                    _ => {}
                }
            }
        }
        self.add(&Self::parse(s)?);
        Ok(())
    }
    pub fn subtract(&self, other: &Self) -> Self {
        let scale = self.scale.max(other.scale);
        let d_self = scale - self.scale;
        let d_other = scale - other.scale;
        let coeff = if let (Coeff::Small(a), Coeff::Small(b)) = (&self.coeff, &other.coeff)
            && let (Ok(ia), Ok(ib)) = (usize::try_from(d_self), usize::try_from(d_other))
            && let (Some(&fa), Some(&fb)) = (POW10_I128.get(ia), POW10_I128.get(ib))
            && let (Some(sa), Some(sb)) = (a.checked_mul(fa), b.checked_mul(fb))
            && let Some(diff) = sa.checked_sub(sb)
        {
            Coeff::Small(diff)
        } else {
            Coeff::from_bigint(
                self.coeff.scaled_bigint(d_self) - other.coeff.scaled_bigint(d_other),
            )
        };
        Self {
            coeff,
            scale,
            negative_zero: false,
        }
    }
    pub fn multiply(&self, other: &Self) -> Self {
        let coeff = match (&self.coeff, &other.coeff) {
            (Coeff::Small(a), Coeff::Small(b)) => match a.checked_mul(*b) {
                Some(prod) => Coeff::Small(prod),
                None => Coeff::Big(BigInt::from(*a) * *b),
            },
            (Coeff::Small(a), Coeff::Big(b)) | (Coeff::Big(b), Coeff::Small(a)) => {
                Coeff::from_bigint(b * *a)
            }
            (Coeff::Big(a), Coeff::Big(b)) => Coeff::from_bigint(a * b),
        };
        Self {
            coeff,
            scale: self.scale + other.scale,
            negative_zero: false,
        }
    }
    pub fn round_in_place(&mut self, precision: u32) {
        if precision == 0 {
            self.coeff = Coeff::Small(0);
            self.scale = 0;
            self.negative_zero = false;
            return;
        }
        // 2^(3p) < 10^p: ordinary amounts need no decimal length check to
        // prove that they already fit the requested significant digits.
        if self.coeff.bit_len() <= u64::from(precision) * 3 {
            return;
        }
        match &self.coeff {
            Coeff::Small(v) => {
                let negative = *v < 0;
                let abs = v.unsigned_abs();
                let count = decimal_len_u128(abs);
                if count <= i64::from(precision) {
                    return;
                }
                let n = (count - i64::from(precision)) as usize;
                let d = POW10_U128[n];
                let mut q = abs / d;
                let r = abs % d;
                let half = d / 2;
                if r > half || (r == half && (q & 1) == 1) {
                    q += 1;
                }
                let mut scale = self.scale - n as i64;
                if decimal_len_u128(q) > i64::from(precision) {
                    q /= 10;
                    scale -= 1;
                }
                self.coeff = if negative {
                    Coeff::from_bigint(-BigInt::from(q))
                } else if q <= i128::MAX as u128 {
                    Coeff::Small(q as i128)
                } else {
                    Coeff::Big(BigInt::from(q))
                };
                self.scale = scale;
                self.negative_zero = false;
            }
            Coeff::Big(b) => {
                let negative = b.is_negative();
                let abs = b.abs();
                let count = decimal_len_abs(&abs);
                if count <= i64::from(precision) {
                    return;
                }
                let n = count - i64::from(precision);
                let d = pow_cow(n);
                let (mut q, r) = abs.div_rem(d.as_ref());
                let twice = &r * 2u8;
                if twice > *d || (twice == *d && q.is_odd()) {
                    q += 1u8;
                }
                let mut scale = self.scale - n;
                if decimal_len_abs(&q) > i64::from(precision) {
                    q /= 10u8;
                    scale -= 1;
                }
                if negative && !q.is_zero() {
                    q = -q;
                }
                self.coeff = Coeff::from_bigint(q);
                self.scale = scale;
                self.negative_zero = false;
            }
        }
    }
    pub fn fen_half_up(&self) -> Result<i64> {
        if self.is_zero() {
            return Ok(0);
        }
        let shift = self.scale - 2;
        if shift <= 0 {
            let exp = -shift;
            if let Coeff::Small(v) = self.coeff
                && let Ok(idx) = usize::try_from(exp)
                && let Some(&factor) = POW10_I128.get(idx)
                && let Some(prod) = v.checked_mul(factor)
            {
                return i64::try_from(prod).map_err(|_| Error::invalid("金额超出范围"));
            }
            return self
                .coeff
                .scaled_bigint(exp)
                .to_i64()
                .ok_or_else(|| Error::invalid("金额超出范围"));
        }
        if let Coeff::Small(v) = self.coeff
            && let Ok(idx) = usize::try_from(shift)
            && let Some(&d) = POW10_I128.get(idx)
        {
            let half = d / 2;
            if let Some(biased) = v.checked_add(half) {
                return i64::try_from(biased.div_euclid(d))
                    .map_err(|_| Error::invalid("金额超出范围"));
            }
        }
        let d = pow_cow(shift);
        let half: BigInt = d.as_ref() >> 1;
        let biased = self.coeff.to_bigint() + half;
        biased
            .div_floor(d.as_ref())
            .to_i64()
            .ok_or_else(|| Error::invalid("金额超出范围"))
    }
}

impl std::fmt::Display for Decimal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let digits = match &self.coeff {
            Coeff::Small(v) => v.unsigned_abs().to_string(),
            Coeff::Big(b) => b.abs().to_string(),
        };
        let adjusted = digits.len() as i64 - self.scale - 1;
        let sign = if self.coeff.is_negative() || self.negative_zero {
            "-"
        } else {
            ""
        };
        if self.scale >= 0 && adjusted >= -6 {
            if self.scale == 0 {
                return write!(f, "{sign}{digits}");
            }
            let point = digits.len() as i64 - self.scale;
            if point > 0 {
                write!(
                    f,
                    "{sign}{}.{}",
                    &digits[..point as usize],
                    &digits[point as usize..]
                )
            } else {
                write!(f, "{sign}0.{}{digits}", "0".repeat((-point) as usize))
            }
        } else {
            let body = if digits.len() > 1 {
                format!("{}.{}", &digits[..1], &digits[1..])
            } else {
                digits
            };
            write!(f, "{sign}{body}E{adjusted:+}")
        }
    }
}

pub fn valid_decimal_ascii(
    s: &str,
    max_int: usize,
    max_frac: usize,
    allow_leading_zero: bool,
) -> bool {
    if s.is_empty() {
        return false;
    }
    let int_part = match s.split_once('.') {
        Some((i, f)) => {
            if max_frac == 0
                || f.is_empty()
                || f.len() > max_frac
                || !f.bytes().all(|b| b.is_ascii_digit())
            {
                return false;
            }
            i
        }
        None => s,
    };
    if int_part.is_empty()
        || int_part.len() > max_int
        || !int_part.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    if !allow_leading_zero && int_part.len() > 1 && int_part.starts_with('0') {
        return false;
    }
    true
}

pub fn valid_amount(s: &str) -> bool {
    valid_decimal_ascii(s, 10, 2, false)
}

pub fn cents(s: &str) -> Result<i64> {
    if !valid_amount(s) {
        return Err(Error::invalid("金额须为非负数，最多两位小数"));
    }
    let (whole, frac) = match s.split_once('.') {
        Some((w, f)) => (w, f),
        None => (s, ""),
    };
    let w: i64 = whole.parse().map_err(|_| Error::invalid("金额超出范围"))?;
    let f: i64 = match frac.len() {
        0 => 0,
        1 => i64::from(frac.as_bytes()[0] - b'0') * 10,
        2 => i64::from(frac.as_bytes()[0] - b'0') * 10 + i64::from(frac.as_bytes()[1] - b'0'),
        _ => unreachable!(),
    };
    w.checked_mul(100)
        .and_then(|v| v.checked_add(f))
        .ok_or_else(|| Error::invalid("金额超出范围"))
}

pub(crate) fn round_cents_ratio(numer: &BigInt, denom: &BigInt) -> Result<i64> {
    debug_assert!(denom.is_positive());
    let biased = numer * 200u16 + denom;
    let two_denom = denom * 2u8;
    biased
        .div_floor(&two_denom)
        .to_i64()
        .ok_or_else(|| Error::invalid("金额超出范围"))
}

pub(crate) fn from_ratio_ints(numer: &BigInt, denom: &BigInt, precision: u32) -> Decimal {
    if numer.is_zero() {
        return Decimal::zero();
    }
    debug_assert!(!denom.is_zero());
    let negative = numer.is_negative() != denom.is_negative();
    let n = numer.abs();
    let d = denom.abs();
    let mut e = decimal_len_abs(&n) - decimal_len_abs(&d);
    if (e >= 0 && n < &d * pow_cow(e).as_ref()) || (e < 0 && &n * pow_cow(-e).as_ref() < d) {
        e -= 1;
    }
    let mut scale = i64::from(precision) - 1 - e;
    let (nn, dd) = if scale >= 0 {
        (&n * pow_cow(scale).as_ref(), d)
    } else {
        (n, d * pow_cow(-scale).as_ref())
    };
    let (mut q, rem) = nn.div_rem(&dd);
    let twice = &rem * 2u8;
    if twice > dd || (twice == dd && q.is_odd()) {
        q += 1u8;
    }
    if decimal_len_abs(&q) > i64::from(precision) {
        q /= 10u8;
        scale -= 1;
    }
    while rem.is_zero() && scale > 0 && !q.is_zero() && (&q % 10u8).is_zero() {
        q /= 10u8;
        scale -= 1;
    }
    if negative && !q.is_zero() {
        q = -q;
    }
    Decimal {
        coeff: Coeff::from_bigint(q),
        scale,
        negative_zero: false,
    }
}

pub(crate) fn integer_largest_remainder(
    numerators: &[(i64, BigInt)],
    denom: &BigInt,
    target: i64,
) -> Result<BTreeMap<i64, i64>> {
    let mut amounts = BTreeMap::new();
    let mut ranked = Vec::with_capacity(numerators.len());
    let mut floor_sum = 0_i64;
    for (uid, num) in numerators {
        let (floor, rem) = num.div_mod_floor(denom);
        let amount = floor
            .to_i64()
            .ok_or_else(|| Error::invalid("金额超出范围"))?;
        floor_sum = floor_sum
            .checked_add(amount)
            .ok_or_else(|| Error::invalid("金额超出范围"))?;
        ranked.push((*uid, rem));
        amounts.insert(*uid, amount);
    }
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let remainder = target - floor_sum;
    for (uid, _) in ranked.iter().take(remainder.max(0) as usize) {
        *amounts
            .get_mut(uid)
            .expect("ranked users come from the same allocation map") += 1;
    }
    Ok(amounts)
}

pub fn allocate(
    cost: i64,
    weights: &BTreeMap<i64, Decimal>,
    creditor: i64,
    precision: u32,
) -> Result<Value> {
    let positive: Vec<(i64, &Decimal)> = weights
        .iter()
        .filter(|(_, v)| v.positive())
        .map(|(u, v)| (*u, v))
        .collect();
    if positive.is_empty() {
        return Ok(
            json!([{"user_id":creditor,"consumption":"0","amount_fen":cost,"share":"0","self_covered":true}]),
        );
    }
    let max_scale = positive.iter().map(|(_, v)| v.scale).max().unwrap_or(0);
    let mut scaled = Vec::with_capacity(positive.len());
    let mut total_scaled = BigInt::zero();
    for (uid, v) in &positive {
        let w = v.scaled_bigint(max_scale);
        total_scaled += &w;
        scaled.push((*uid, w));
    }
    let cost_big = BigInt::from(cost);
    let numerators: Vec<(i64, BigInt)> = scaled
        .iter()
        .map(|(uid, w)| (*uid, w * &cost_big))
        .collect();
    let amounts = integer_largest_remainder(&numerators, &total_scaled, cost)?;
    let mut total_dec = Decimal {
        coeff: Coeff::from_bigint(total_scaled),
        scale: max_scale,
        negative_zero: false,
    };
    total_dec.round_in_place(precision);
    let total_c = total_dec.coeff.to_bigint_cow();
    let total_s = total_dec.scale;
    Ok(Value::Array(
        positive
            .into_iter()
            .map(|(uid, v)| {
                let mut first = (*v).clone();
                first.round_in_place(precision);
                let first_c = first.coeff.to_bigint_cow();
                let share = match total_s.cmp(&first.scale) {
                    std::cmp::Ordering::Equal => {
                        from_ratio_ints(first_c.as_ref(), total_c.as_ref(), precision)
                    }
                    std::cmp::Ordering::Greater => {
                        let num = first_c.as_ref() * pow_cow(total_s - first.scale).as_ref();
                        from_ratio_ints(&num, total_c.as_ref(), precision)
                    }
                    std::cmp::Ordering::Less => {
                        let den = total_c.as_ref() * pow_cow(first.scale - total_s).as_ref();
                        from_ratio_ints(first_c.as_ref(), &den, precision)
                    }
                };
                json!({"user_id":uid,"consumption":v.to_string(),"amount_fen":amounts[&uid],"share":share.to_string(),"self_covered":uid==creditor})
            })
            .collect(),
    ))
}

pub fn allocate_matched(weights: &BTreeMap<i64, Decimal>, creditor: i64) -> Result<Value> {
    let positive: Vec<(i64, &Decimal)> = weights
        .iter()
        .filter(|(_, v)| v.positive())
        .map(|(u, v)| (*u, v))
        .collect();
    if positive.is_empty() {
        return Ok(json!([]));
    }
    let max_scale = positive.iter().map(|(_, v)| v.scale).max().unwrap_or(0);
    let mut scaled = Vec::with_capacity(positive.len());
    let mut total_scaled = BigInt::zero();
    for (uid, v) in &positive {
        let w = v.scaled_bigint(max_scale);
        total_scaled += &w;
        scaled.push((*uid, w));
    }
    let target = Decimal {
        coeff: Coeff::from_bigint(total_scaled.clone()),
        scale: max_scale,
        negative_zero: false,
    }
    .fen_half_up()?;
    let (numerators, denom): (Vec<(i64, BigInt)>, BigInt) = if max_scale >= 0 {
        (
            scaled.iter().map(|(uid, w)| (*uid, w * 100u8)).collect(),
            pow_cow(max_scale).into_owned(),
        )
    } else {
        let factor = pow_cow(-max_scale);
        (
            scaled
                .iter()
                .map(|(uid, w)| (*uid, w * 100u8 * factor.as_ref()))
                .collect(),
            BigInt::one(),
        )
    };
    let amounts = integer_largest_remainder(&numerators, &denom, target)?;
    Ok(Value::Array(
        positive
            .into_iter()
            .zip(scaled)
            .map(|((uid, v), (_, w))| {
                let share = from_ratio_ints(&w, &total_scaled, 28);
                json!({"user_id":uid,"consumption":v.to_string(),"amount_fen":amounts[&uid],"share":share.to_string(),"self_covered":uid==creditor})
            })
            .collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_decimal_ascii_enforces_digit_length_and_leading_zero_rules() {
        for ok in ["0", "9", "10", "9999999999", "0.01", "12.3"] {
            assert!(
                valid_decimal_ascii(ok, 10, 2, false),
                "expected valid: {ok}"
            );
        }
        for bad in [
            "",
            ".",
            ".5",
            "5.",
            "1.2.3",
            "00",
            "01",
            "01.5",
            "-1",
            "+1",
            " 1",
            "1\n",
            "1.234",
            "10000000000",
        ] {
            assert!(
                !valid_decimal_ascii(bad, 10, 2, false),
                "expected invalid: {bad:?}"
            );
        }
        assert!(valid_decimal_ascii("00", 10, 18, true));
        assert!(valid_decimal_ascii("01.000000000000000001", 10, 18, true));
        assert!(!valid_decimal_ascii("1.0000000000000000001", 10, 18, true));
        assert!(!valid_decimal_ascii("1.0", 10, 0, false));
    }

    #[test]
    fn decimal_len_and_u128_parse_boundary_match_bigint_strings() {
        assert_eq!(decimal_len_abs(&BigInt::zero()), 1);
        for k in 0..=80_u32 {
            let p = BigInt::from(10u8).pow(k);
            assert_eq!(decimal_len_abs(&p), i64::from(k) + 1);
            if k > 0 {
                let below = &p - 1u8;
                assert_eq!(decimal_len_abs(&below), below.to_string().len() as i64);
            }
            let above = &p + 1u8;
            assert_eq!(decimal_len_abs(&above), above.to_string().len() as i64);
        }
        for b in 1..=256_u32 {
            let v = BigInt::one() << b;
            let below = &v - 1u8;
            assert_eq!(decimal_len_abs(&v), v.to_string().len() as i64);
            assert_eq!(decimal_len_abs(&below), below.to_string().len() as i64);
        }
        let d38 = "9".repeat(38);
        let d39 = "9".repeat(39);
        assert_eq!(Decimal::parse(&d38).unwrap().to_string(), d38);
        assert_eq!(Decimal::parse(&d39).unwrap().to_string(), d39);
        assert_eq!(
            Decimal::parse(&format!("{d38}e-18")).unwrap().to_string(),
            format!("{}.{}", &d38[..20], &d38[20..])
        );
        assert_eq!(
            Decimal::parse(&format!("{d39}e-18")).unwrap().to_string(),
            format!("{}.{}", &d39[..21], &d39[21..])
        );
        assert_eq!(Decimal::parse("1e-18").unwrap().to_string(), "1E-18");
        assert_eq!(Decimal::parse("-0.00e5").unwrap().to_string(), "-0E+3");
        assert_eq!(Decimal::parse("0000.0000").unwrap().to_string(), "0.0000");

        let samples = [
            "0",
            "0.00",
            "0.00000000",
            "-0.0",
            "12",
            "12.340",
            ".5",
            "5.",
            "0.00000001",
            "1e-18",
            "999999999999999999999999999999.12345678",
            &format!("{d39}.0001"),
        ];
        for first in samples {
            for second in samples {
                let mut fast = Decimal::zero();
                fast.add_str(first).unwrap();
                fast.add_str(second).unwrap();
                let mut reference = Decimal::zero();
                reference.add(&Decimal::parse(first).unwrap());
                reference.add(&Decimal::parse(second).unwrap());
                assert_eq!(fast, reference, "{first} + {second}");
            }
        }
        for bad in ["", ".", "1.2.3", "-0.01", "nan", "1e99999"] {
            let mut d = Decimal::zero();
            assert_eq!(
                d.add_str(bad).unwrap_err().message,
                Decimal::parse(bad).unwrap_err().message,
                "bad={bad:?}"
            );
        }
    }

    #[test]
    fn round_in_place_handles_carry_overflow_and_negative_symmetry() {
        // Carry overflow in Small path: 999.95 rounded to 4 sig digits -> 1000 (4 digits, scale 0)
        let mut a = Decimal::parse("999.95").unwrap();
        a.round_in_place(4);
        assert_eq!(a.to_string(), "1000");

        // Carry overflow in Big path (> 38 digits): 999...995 (41 digits = 9.99...E+40) rounded to 40 sig digits -> 1.00...E+41
        let big_9s = format!("{}5", "9".repeat(40));
        let mut b = Decimal::parse(&big_9s).unwrap();
        b.round_in_place(40);
        assert_eq!(b.to_string(), format!("1.{}E+41", "0".repeat(39)));

        // Negative rounding symmetry via subtract (Small path)
        let neg = Decimal::parse("0")
            .unwrap()
            .subtract(&Decimal::parse("12.345").unwrap());
        let mut neg_r = neg.clone();
        neg_r.round_in_place(4);
        assert_eq!(neg_r.to_string(), "-12.34");
        let neg_odd = Decimal::parse("0")
            .unwrap()
            .subtract(&Decimal::parse("12.355").unwrap());
        let mut neg_odd_r = neg_odd.clone();
        neg_odd_r.round_in_place(4);
        assert_eq!(neg_odd_r.to_string(), "-12.36");
        let mut neg_carry = Decimal::parse("0")
            .unwrap()
            .subtract(&Decimal::parse("999.95").unwrap());
        neg_carry.round_in_place(4);
        assert_eq!(neg_carry.to_string(), "-1000");

        // Negative rounding symmetry in Big path
        let neg_big = Decimal::parse("0")
            .unwrap()
            .subtract(&Decimal::parse(&big_9s).unwrap());
        let mut neg_big_r = neg_big.clone();
        neg_big_r.round_in_place(40);
        assert_eq!(neg_big_r.to_string(), format!("-1.{}E+41", "0".repeat(39)));

        // from_ratio_ints preserves negative sign
        let neg_ratio = from_ratio_ints(&BigInt::from(-1), &BigInt::from(4), 28);
        assert_eq!(neg_ratio.to_string(), "-0.25");
        let neg_denom = from_ratio_ints(&BigInt::from(3), &BigInt::from(-8), 28);
        assert_eq!(neg_denom.to_string(), "-0.375");
        let pos_both_neg = from_ratio_ints(&BigInt::from(-3), &BigInt::from(-8), 28);
        assert_eq!(pos_both_neg.to_string(), "0.375");

        // Direct cents() parsing and fen_half_up exactness
        assert_eq!(cents("0").unwrap(), 0);
        assert_eq!(cents("0.01").unwrap(), 1);
        assert_eq!(cents("12.3").unwrap(), 1230);
        assert_eq!(cents("9999999999.99").unwrap(), 999_999_999_999);
        assert_eq!(Decimal::parse("0.015").unwrap().fen_half_up().unwrap(), 2);
        assert_eq!(Decimal::parse("0.014").unwrap().fen_half_up().unwrap(), 1);
        assert_eq!(
            Decimal::parse("1e2").unwrap().fen_half_up().unwrap(),
            10_000
        );
        assert_eq!(
            Decimal::parse("0")
                .unwrap()
                .subtract(&Decimal::parse("0.015").unwrap())
                .fen_half_up()
                .unwrap(),
            -1
        );
        assert_eq!(
            Decimal::parse("0")
                .unwrap()
                .subtract(&Decimal::parse("0.016").unwrap())
                .fen_half_up()
                .unwrap(),
            -2
        );
    }
}

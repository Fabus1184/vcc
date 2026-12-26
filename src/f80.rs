//! `long double`: the 80-bit numbers of the x87, for constants.
use std::cmp::Ordering;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct F80 {
    /// Sign and exponent.
    high: u16,
    mantissa: u64,
}

const BIAS: i32 = 16383;

impl F80 {
    /// 2^e times a mantissa with its first bit set.
    fn new(mantissa: u64, e: i32) -> F80 {
        F80 { high: (e + BIAS + 63) as u16, mantissa }
    }
    pub fn int(v: u64) -> F80 {
        Self::scaled(v, 0).unwrap()
    }
    /// v times 2^e, or None if that is out of range.
    pub fn scaled(v: u64, e: i32) -> Option<F80> {
        if v == 0 {
            return Some(F80 { high: 0, mantissa: 0 });
        }
        let shift = v.leading_zeros();
        let e = e.checked_sub(shift as i32)?;
        (1..2 * BIAS + 1).contains(&e.checked_add(BIAS + 63)?).then(|| Self::new(v << shift, e))
    }
    pub fn signed(v: i64) -> F80 {
        let x = Self::int(v.unsigned_abs());
        if v < 0 { x.neg() } else { x }
    }
    pub fn double(f: f64) -> F80 {
        let bits = f.to_bits();
        let (e, m) = ((bits >> 52 & 0x7ff) as i32, bits & ((1 << 52) - 1));
        let x = match e {
            0x7ff => F80 { high: 0x7fff, mantissa: 1 << 63 | m << 11 },
            0 => Self::scaled(m, -1074).unwrap(),
            _ => Self::scaled(m | 1 << 52, e - 1075).unwrap(),
        };
        if f.is_sign_negative() { x.neg() } else { x }
    }
    pub fn neg(self) -> F80 {
        F80 { high: self.high ^ 0x8000, ..self }
    }
    /// None if one of them is not a number.
    pub fn order(self, o: F80) -> Option<Ordering> {
        let nan = |x: F80| x.high & 0x7fff == 0x7fff && x.mantissa << 1 != 0;
        let key = |x: F80| {
            let size = ((x.high & 0x7fff) as i128) << 64 | x.mantissa as i128;
            if x.high & 0x8000 != 0 { -size } else { size }
        };
        (!nan(self) && !nan(o)).then(|| key(self).cmp(&key(o)))
    }
    fn exponent(self) -> i32 {
        (self.high & 0x7fff) as i32 - BIAS
    }
    /// The nearest double and the nearest float; each is rounded only once.
    pub fn to_double(self) -> f64 {
        self.scale(self.mantissa as f64)
    }
    pub fn to_float(self) -> f32 {
        self.scale(self.mantissa as f32 as f64) as f32
    }
    fn scale(self, m: f64) -> f64 {
        let e = (self.exponent() - 63).clamp(-2200, 2200);
        let f = m * 2f64.powi(e / 2) * 2f64.powi(e - e / 2);
        if self.high & 0x8000 != 0 { -f } else { f }
    }
    /// Truncated.
    pub fn to_int(self) -> i64 {
        let e = self.exponent();
        let v = if (0..64).contains(&e) { self.mantissa >> (63 - e) } else { 0 } as i64;
        if self.high & 0x8000 != 0 { v.wrapping_neg() } else { v }
    }
    /// As it is in memory, with the padding.
    pub fn bytes(self) -> Vec<u8> {
        [&self.mantissa.to_le_bytes()[..], &self.high.to_le_bytes(), &[0; 6]].concat()
    }

    /// The number nearest to a decimal one.
    pub fn parse(s: &str) -> Option<F80> {
        let (number, e) = s.split_once(['e', 'E']).unwrap_or((s, "0"));
        let (whole, part) = number.split_once('.').unwrap_or((number, ""));
        let e = e.parse::<i64>().ok()? - part.len() as i64;
        let mut n = Big(vec![0]);
        for c in whole.chars().chain(part.chars()) {
            n.times(10, c.to_digit(10)?);
        }
        if n.bits() == 0 {
            return Some(Self::int(0));
        }
        if e.abs() > 20000 {
            return None;
        }
        let mut d = Big(vec![1]);
        (0..e.abs()).for_each(|_| if e > 0 { n.times(10, 0) } else { d.times(10, 0) });
        // n / d is between 1 and 2 after this.
        let mut power = n.bits() as i32 - d.bits() as i32;
        if power > 0 { d.shift(power as usize) } else { n.shift(-power as usize) }
        if n.cmp(&d).is_lt() {
            n.shift(1);
            power -= 1;
        }
        let mut m = 0u64;
        // Close to zero there are fewer digits.
        let digits = power + BIAS + 63;
        if digits < 0 {
            return Some(Self::int(0));
        }
        let digits = digits.min(64);
        for _ in 0..digits {
            m <<= 1;
            if n.cmp(&d).is_ge() {
                n.minus(&d);
                m |= 1;
            }
            n.shift(1);
        }
        let up = match n.cmp(&d) {
            Ordering::Greater => true,
            Ordering::Equal => m & 1 == 1,
            Ordering::Less => false,
        };
        if digits < 64 {
            let mantissa = m + up as u64;
            return Some(F80 { high: (mantissa >> 63) as u16, mantissa });
        }
        match m.checked_add(up as u64) {
            Some(m) => Self::scaled(m, power - 63),
            None => Self::scaled(1, power + 1),
        }
    }
}

/// A large natural number, lowest digits first.
struct Big(Vec<u32>);

impl Big {
    fn trim(&mut self) {
        while self.0.last() == Some(&0) {
            self.0.pop();
        }
    }
    fn bits(&self) -> usize {
        self.0.iter().rposition(|&d| d != 0).map_or(0, |i| i * 32 + 32 - self.0[i].leading_zeros() as usize)
    }
    fn times(&mut self, by: u32, plus: u32) {
        let mut carry = plus as u64;
        for d in &mut self.0 {
            carry += *d as u64 * by as u64;
            *d = carry as u32;
            carry >>= 32;
        }
        self.0.push(carry as u32);
        self.trim();
    }
    fn shift(&mut self, n: usize) {
        let mut carry = 0;
        for d in &mut self.0 {
            let v = (*d as u64) << (n % 32) | carry;
            *d = v as u32;
            carry = v >> 32;
        }
        self.0.push(carry as u32);
        self.0.splice(0..0, std::iter::repeat(0).take(n / 32));
        self.trim();
    }
    fn cmp(&self, o: &Big) -> Ordering {
        self.0.len().cmp(&o.0.len()).then_with(|| self.0.iter().rev().cmp(o.0.iter().rev()))
    }
    fn minus(&mut self, o: &Big) {
        let mut borrow = 0i64;
        for (i, d) in self.0.iter_mut().enumerate() {
            borrow += *d as i64 - *o.0.get(i).unwrap_or(&0) as i64;
            *d = borrow as u32;
            borrow >>= 32;
        }
        self.trim();
    }
}

#[cfg(test)]
mod tests {
    use super::F80;

    #[test]
    fn rounds_once() {
        for (s, high, mantissa) in [
            ("0.1", 0x3ffb, 0xcccccccccccccccd),
            ("1", 0x3fff, 1 << 63),
            ("18446744073709551615.4", 0x403e, u64::MAX),
            ("18446744073709551615.5", 0x403f, 1 << 63),
            ("1.18973149535723176502126385303097021e+4932", 0x7ffe, u64::MAX),
            ("3.36210314311209350626267781732175260e-4932", 1, 1 << 63),
            ("3.64519953188247460252840593361941982e-4951", 0, 1),
            ("1e-5000", 0, 0),
            ("0.000", 0, 0),
        ] {
            assert_eq!(F80::parse(s), Some(F80 { high, mantissa }), "{s}");
        }
        assert_eq!(F80::parse("1e5000"), None);
        for f in [0.1, -2.5, 5e-324, 1.7976931348623157e308, 2.2250738585072014e-308, f64::INFINITY] {
            assert_eq!(F80::double(f).to_double(), f);
        }
        assert_eq!(F80::parse("0.1").unwrap().to_float(), 0.1);
        assert_eq!(F80::signed(-7).to_int(), -7);
    }
}

//! EE single-precision arithmetic on raw bit patterns, as `tools/eemu.py`'s
//! `f_*` functions model the Emotion Engine's FPU (`docs/engine/field.md`, "EE
//! floating point"): no denormals (exponent 0 is zero), no infinities or NaNs
//! (exponent 255 is a number), overflow to +/-[`FMAX`] and underflow to a
//! signed zero, division by zero +/-[`FMAX`], every result the exact one
//! truncated toward zero to 24 bits, worked on the integer mantissas.
//! `madd.s`/`msub.s` round the product first, so the game's multiply-adds are
//! a [`mul`] then an [`add`].

use std::cmp::Ordering;

/// The EE's largest float, what overflow and division by zero give.
pub const FMAX: u32 = 0x7fff_ffff;
const SIGN: u32 = 0x8000_0000;
const FRACTION: u32 = 0x007f_ffff;
const HIDDEN: u32 = 0x0080_0000;
/// Exponent bias plus the 23 fraction bits: value = mantissa * 2^(exp - 150).
const BIAS: i32 = 150;

/// (sign bit, exponent field, mantissa with the hidden bit), the mantissa 0
/// when the exponent field is 0.
fn unpack(v: u32) -> (u32, i32, u64) {
    let e = (v >> 23) & 0xff;
    let m = if e == 0 { 0 } else { u64::from(v & FRACTION | HIDDEN) };
    (v >> 31, e as i32, m)
}

/// [`unpack`] with a 32-bit mantissa, for the forms that need no more: the
/// Vita's CPU is 32-bit, and 64-bit shifts, counts and divisions there are
/// several instructions or a library call.
fn unpack32(v: u32) -> (u32, i32, u32) {
    let e = (v >> 23) & 0xff;
    let m = if e == 0 { 0 } else { v & FRACTION | HIDDEN };
    (v >> 31, e as i32, m)
}

/// The float of sign `sign`, exponent field `exp` and 24-bit mantissa `m`:
/// over 255 is +/-[`FMAX`], under 1 a signed zero.
fn pack(sign: u32, exp: i32, m: u32) -> u32 {
    if exp > 255 {
        return sign << 31 | FMAX;
    }
    if exp < 1 {
        return sign << 31;
    }
    sign << 31 | (exp as u32) << 23 | (m & FRACTION)
}

/// [`round`] for a magnitude that fits in 32 bits.
fn round32(sign: u32, n: u32, e2: i32) -> u32 {
    if n == 0 {
        return sign << 31;
    }
    let len = (32 - n.leading_zeros()) as i32;
    let m = if len >= 24 { n >> (len - 24) } else { n << (24 - len) };
    pack(sign, e2 + len - 24 + BIAS, m)
}

/// The float of sign `sign` and exact magnitude `n * 2^e2`, truncated.
fn round(sign: u32, n: u128, e2: i32) -> u32 {
    if n == 0 {
        return sign << 31;
    }
    let len = (128 - n.leading_zeros()) as i32;
    let m = if len >= 24 { n >> (len - 24) } else { n << (24 - len) } as u32;
    let exp = e2 + len - 24 + BIAS;
    if exp > 255 {
        return sign << 31 | FMAX;
    }
    if exp < 1 {
        return sign << 31;
    }
    sign << 31 | (exp as u32) << 23 | (m & FRACTION)
}

/// `add.s`. Up to 7 exponents apart the exact sum fits in 32 bits; further
/// apart only y's bits at and above x's last one are needed, y's lower bits
/// counting just as "some": truncated toward zero, the same sign adds
/// `floor(y / 2^d)` to x's mantissa, the other sign takes `ceil(y / 2^d)`
/// off it (or, the result a binade lower, `ceil(y / 2^(d - 1))` off twice
/// x's: from a gap of 2 the difference is at least `2^(22 + d)`).
pub fn add(a: u32, b: u32) -> u32 {
    let (sa, ea, ma) = unpack32(a);
    let (sb, eb, mb) = unpack32(b);
    match (ma, mb) {
        (0, 0) => return a & b & SIGN, // -0 only when both are -0
        (0, _) => return b,
        (_, 0) => return a,
        _ => {}
    }
    // x has the larger exponent.
    let ((sx, ex, mx), (sy, ey, my)) = if ea >= eb { ((sa, ea, ma), (sb, eb, mb)) } else { ((sb, eb, mb), (sa, ea, ma)) };
    let d = (ex - ey) as u32;
    if d < 8 {
        // mx << d is under 2^31: the exact sum.
        let big = mx << d;
        let (negative, mag) = if sx == sy {
            (sx == 1, big + my)
        } else if big >= my {
            (sx == 1, big - my)
        } else {
            (sy == 1, my - big)
        };
        // An exact zero is +0.
        return round32(u32::from(negative && mag != 0), mag, ey - BIAS);
    }
    // floor(y / 2^k), and whether y has bits below 2^k (y is not 0).
    let shr = |k: u32| if k >= 32 { 0 } else { my >> k };
    let below = |k: u32| k >= 32 || my & ((1 << k) - 1) != 0;
    if sx == sy {
        let s = mx + shr(d);
        return if s >> 24 != 0 { pack(sx, ex + 1, s >> 1) } else { pack(sx, ex, s) };
    }
    let r = mx - shr(d) - u32::from(below(d));
    if r & HIDDEN != 0 {
        return pack(sx, ex, r);
    }
    pack(sx, ex - 1, (mx << 1) - shr(d - 1) - u32::from(below(d - 1)))
}

/// `sub.s`.
pub fn sub(a: u32, b: u32) -> u32 {
    add(a, b ^ SIGN)
}

/// `mul.s`.
pub fn mul(a: u32, b: u32) -> u32 {
    let (sa, ea, ma) = unpack32(a);
    let (sb, eb, mb) = unpack32(b);
    if ma == 0 || mb == 0 {
        return (sa ^ sb) << 31;
    }
    // 24-bit mantissas: the product (one 32 x 32 multiply) has 47 or 48
    // bits.
    let p = u64::from(ma) * u64::from(mb);
    if p >> 47 != 0 { pack(sa ^ sb, ea + eb - 126, (p >> 24) as u32) } else { pack(sa ^ sb, ea + eb - 127, (p >> 23) as u32) }
}

/// `div.s`.
pub fn div(a: u32, b: u32) -> u32 {
    let (sa, ea, ma) = unpack32(a);
    let (sb, eb, mb) = unpack32(b);
    if mb == 0 {
        return (sa ^ sb) << 31 | FMAX;
    }
    if ma == 0 {
        return (sa ^ sb) << 31;
    }
    // ma / mb is above 1/2 (both in 2^23..2^24), so floor(ma * 2^24 / mb)
    // has 24 or 25 bits, and truncating it to 24 truncates the exact
    // quotient. That floor through f64 (one hardware division, where the
    // Vita has no 64-bit integer one): the quotient is under 2^25, so the
    // f64's error is under 2^-28, while a quotient that is not a whole
    // number is at least 1/mb > 2^-24 from one.
    let q = (f64::from(ma) * 16_777_216.0 / f64::from(mb)) as u32;
    round32(sa ^ sb, q, ea - eb - 24)
}

/// `sqrt.s`: the square root of the magnitude, truncated.
pub fn sqrt(v: u32) -> u32 {
    let (_, e, m) = unpack(v);
    let t = 60 + ((e - BIAS - 60) & 1);
    let root = (u128::from(m) << t).isqrt();
    round(0, root, (e - BIAS - t) / 2)
}

/// `rsqrt.s` (and VU1's `ERSQRT` as `tools/vu.py` runs it, with `a` 1):
/// `a / sqrt(b)` rounded once, as eemu's `f_rsqrt`: `floor(A / sqrt(B)) =
/// isqrt(A * A / B)`. The numerator's `2^120` and the denominator's `2^t`
/// cancel exactly, so the quotient fits in 128 bits.
pub fn rsqrt(a: u32, b: u32) -> u32 {
    let (sa, ea, ma) = unpack(a);
    let (_, eb, mb) = unpack(b);
    if mb == 0 {
        return sa << 31 | FMAX;
    }
    let t = 60 + ((eb - BIAS - 60) & 1);
    let q = ((u128::from(ma) * u128::from(ma)) << (120 - t)) / u128::from(mb);
    round(sa, q.isqrt(), ea - BIAS - 60 - (eb - BIAS - t) / 2)
}

/// `__ieee754_sqrtf` (`INF SLUS_202.67:0x00124ab0`): newlib's bit-by-bit
/// square root, rounding to nearest; exponent 0 comes back unchanged, a
/// negative number gives [`FMAX`] (the EE's 0/0).
pub fn sqrtf(v: u32) -> u32 {
    if v & 0x7f80_0000 == 0 {
        return v;
    }
    if v & SIGN != 0 {
        return FMAX;
    }
    let mut ix = (v >> 23) as i32 - 127;
    let mut m = u64::from(v & FRACTION | HIDDEN) << (ix & 1);
    ix >>= 1;
    m <<= 1;
    let (mut q, mut s, mut r) = (0u64, 0u64, 0x0100_0000u64);
    while r != 0 {
        let t = s + r;
        if m >= t {
            m -= t;
            s = t + r;
            q += r;
        }
        m <<= 1;
        r >>= 1;
    }
    if m != 0 {
        q += q & 1;
    }
    ((q >> 1) as i64 + 0x3f00_0000 + (i64::from(ix) << 23)) as u32
}

/// `cvt.s.w`.
pub fn from_int(i: i32) -> u32 {
    round32(u32::from(i < 0), i.unsigned_abs(), 0)
}

/// A u32 to float as the compiled code does it: `cvt.s.w`, halving (the
/// low bit kept as a sticky bit) and doubling when the top bit is set.
pub fn from_u32(x: u32) -> u32 {
    match i32::try_from(x) {
        Ok(i) => from_int(i),
        Err(_) => {
            let h = from_int((x >> 1 | x & 1) as i32);
            add(h, h)
        }
    }
}

/// `cvt.w.s`: truncate toward zero, saturating at the int range.
pub fn to_int(v: u32) -> i32 {
    let (s, e, m) = unpack(v);
    let e = e - BIAS;
    let mag: u128 = if m == 0 {
        0
    } else if e >= 0 {
        if e > 40 { u128::MAX } else { u128::from(m) << e }
    } else if e <= -64 {
        0
    } else {
        u128::from(m >> -e)
    };
    if s == 1 && m != 0 {
        if mag > 0x8000_0000 { i32::MIN } else { (mag as i64).wrapping_neg() as i32 }
    } else if mag > 0x7fff_ffff {
        i32::MAX
    } else {
        mag as i32
    }
}

/// `c.lt.s` / `c.le.s` / `c.eq.s` as an ordering of exact values: both
/// zeros (any pattern with exponent 0) are equal.
pub fn cmp(a: u32, b: u32) -> Ordering {
    key(a).cmp(&key(b))
}

/// A float's value order: for normalised numbers the pattern's magnitude
/// bits order like the value, exponent 255 included.
fn key(v: u32) -> i64 {
    if v & 0x7f80_0000 == 0 {
        return 0;
    }
    let mag = i64::from(v & !SIGN);
    if v & SIGN != 0 { -mag } else { mag }
}

/// `a < b`.
pub fn lt(a: u32, b: u32) -> bool {
    cmp(a, b) == Ordering::Less
}

/// `a <= b`.
pub fn le(a: u32, b: u32) -> bool {
    cmp(a, b) != Ordering::Greater
}

/// `c.eq.s`: exact values, both zeros equal.
pub fn eq(a: u32, b: u32) -> bool {
    cmp(a, b) == Ordering::Equal
}

/// `c.lt.s` against zero.
pub fn negative(a: u32) -> bool {
    key(a) < 0
}

/// The value as a double: exponent 255 stays a finite number, exponent 0
/// is +0.
pub fn to_f64(v: u32) -> f64 {
    let (s, e, m) = unpack(v);
    let x = m as f64 * f64::from(e - BIAS).exp2();
    if s == 1 && m != 0 { -x } else { x }
}

/// An `f32` constant's bits, for the constants the code loads with lui/ori.
pub const fn bits(x: f32) -> u32 {
    x.to_bits()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: u32 = 0x3f80_0000;

    /// The 128-bit forms these replaced, kept as the reference.
    mod wide {
        use super::super::{BIAS, SIGN, round, unpack};
        pub fn add(a: u32, b: u32) -> u32 {
            let (sa, ea, ma) = unpack(a);
            let (sb, eb, mb) = unpack(b);
            match (ma, mb) {
                (0, 0) => return a & b & SIGN,
                (0, _) => return b,
                (_, 0) => return a,
                _ => {}
            }
            let ((sx, ex, mx, x), (sy, ey, my)) =
                if ea >= eb { ((sa, ea, ma, a), (sb, eb, mb)) } else { ((sb, eb, mb, b), (sa, ea, ma)) };
            let d = (ex - ey) as u32;
            if d > 64 {
                return if sx == sy { x } else { x - 1 };
            }
            let signed = |s: u32, m: i128| if s == 1 { -m } else { m };
            let n = signed(sx, i128::from(mx) << d) + signed(sy, i128::from(my));
            round(u32::from(n < 0), n.unsigned_abs(), ey - BIAS)
        }
        pub fn mul(a: u32, b: u32) -> u32 {
            let (sa, ea, ma) = unpack(a);
            let (sb, eb, mb) = unpack(b);
            round(sa ^ sb, u128::from(ma * mb), ea + eb - 2 * BIAS)
        }
        pub fn div(a: u32, b: u32) -> u32 {
            let (sa, ea, ma) = unpack(a);
            let (sb, eb, mb) = unpack(b);
            if mb == 0 {
                return (sa ^ sb) << 31 | super::super::FMAX;
            }
            round(sa ^ sb, (u128::from(ma) << 60) / u128::from(mb), ea - eb - 60)
        }
        pub fn from_int(i: i32) -> u32 {
            round(u32::from(i < 0), u128::from(i.unsigned_abs()), 0)
        }
    }

    /// The 32-bit forms give the 128-bit forms' bits: random patterns, and
    /// pairs with every exponent gap, near-equal magnitudes and edges.
    #[test]
    fn narrow_forms_match_the_wide_ones() {
        let mut x = 0x2545_f491_4f6c_dd1du64;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u32
        };
        let edges = [0, SIGN, 1, FMAX, FMAX | SIGN, 0x0080_0000, 0x0080_0001, 0x7f00_0000, 0x3f80_0000, 0xbf80_0000];
        let mut check = |a: u32, b: u32| {
            assert_eq!(add(a, b), wide::add(a, b), "add {a:#x} {b:#x}");
            assert_eq!(mul(a, b), wide::mul(a, b), "mul {a:#x} {b:#x}");
            assert_eq!(div(a, b), wide::div(a, b), "div {a:#x} {b:#x}");
        };
        for &a in &edges {
            for &b in &edges {
                check(a, b);
            }
        }
        for _ in 0..2_000_000 {
            let (a, b) = (next(), next());
            check(a, b);
            // b at every exponent gap from a, either sign, and a nudged.
            let gap = next() % 70;
            let eb = ((a >> 23) & 0xff).saturating_sub(gap);
            let b2 = (b & (SIGN | FRACTION)) | eb << 23;
            check(a, b2);
            check(a, (a ^ SIGN).wrapping_add(next() % 5));
        }
        for i in (i32::MIN..=i32::MAX).step_by(9973) {
            assert_eq!(from_int(i), wide::from_int(i), "from_int {i}");
        }
        assert_eq!(from_int(i32::MIN), wide::from_int(i32::MIN));
    }

    #[test]
    fn truncates_toward_zero() {
        // 1 + 2^-24 is below 1's last bit: stays 1; 1 - 2^-24 truncates to
        // the float below 1, not back up to 1.
        let tiny = 0x3380_0000; // 2^-24
        assert_eq!(add(ONE, tiny), ONE);
        assert_eq!(sub(ONE, tiny), 0x3f7f_ffff);
        // 1/3 truncates (IEEE rounds 0x3eaaaaab).
        assert_eq!(div(ONE, bits(3.0)), 0x3eaa_aaaa);
        assert_eq!(div(bits(-1.0), bits(3.0)), 0xbeaa_aaaa);
        // A product truncated: (1 + 2^-23)^2 = 1 + 2^-22 + 2^-46.
        assert_eq!(mul(0x3f80_0001, 0x3f80_0001), 0x3f80_0002);
    }

    #[test]
    fn far_apart_operands() {
        let big = bits(1.0e30);
        assert_eq!(add(big, ONE), big);
        assert_eq!(sub(big, ONE), big - 1);
        assert_eq!(add(bits(-1.0e30), ONE), bits(-1.0e30) - 1);
        // A power of two drops into the binade below.
        assert_eq!(sub(0x7000_0000, ONE), 0x6fff_ffff);
    }

    #[test]
    fn no_denormals_infinities_or_nans() {
        // Exponent 0 is zero whatever the mantissa.
        assert_eq!(add(0x0000_0001, ONE), ONE);
        assert_eq!(mul(0x0000_1234, ONE), 0);
        assert_eq!(cmp(0x0000_1234, 0x8000_0000), Ordering::Equal);
        // Underflow gives a signed zero, overflow and x/0 Fmax.
        assert_eq!(mul(0x0080_0000, 0x0080_0000), 0);
        assert_eq!(mul(0x8080_0000, 0x0080_0000), SIGN);
        assert_eq!(mul(0x7f00_0000, 0x7f00_0000), FMAX);
        assert_eq!(div(bits(-2.0), 0), SIGN | FMAX);
        assert_eq!(div(0, 0), FMAX);
        // Exponent 255 is a number.
        assert_eq!(cmp(0x7f80_0000, 0x7f7f_ffff), Ordering::Greater);
        assert_eq!(sub(0x7f80_0000, 0x7f80_0000), 0);
        // Zeros: -0 only from -0 + -0.
        assert_eq!(add(SIGN, SIGN), SIGN);
        assert_eq!(add(SIGN, 0), 0);
        assert_eq!(sub(ONE, ONE), 0);
    }

    #[test]
    fn conversions() {
        assert_eq!(from_int(600), bits(600.0));
        assert_eq!(from_int(-7), bits(-7.0));
        assert_eq!(from_int(0x0100_0001), bits(16_777_216.0)); // truncated
        assert_eq!(from_int(-0x0100_0001), bits(-16_777_216.0));
        assert_eq!(from_int(i32::MIN), 0xcf00_0000);
        assert_eq!(to_int(bits(27.99)), 27);
        assert_eq!(to_int(bits(-27.99)), -27);
        assert_eq!(to_int(bits(3.0e9)), i32::MAX);
        assert_eq!(to_int(bits(-3.0e9)), i32::MIN);
        assert_eq!(to_int(bits(0.5)), 0);
        assert_eq!(to_int(SIGN), 0);
    }

    #[test]
    fn square_roots() {
        assert_eq!(sqrtf(bits(4.0)), bits(2.0));
        assert_eq!(sqrt(bits(4.0)), bits(2.0));
        // sqrt(2): newlib rounds to nearest (0x3fb504f3), sqrt.s truncates.
        assert_eq!(sqrtf(bits(2.0)), 0x3fb5_04f3);
        assert_eq!(sqrt(bits(2.0)), 0x3fb5_04f3);
        assert_eq!(sqrtf(bits(3.0)), 0x3fdd_b3d7);
        assert_eq!(sqrt(bits(3.0)), 0x3fdd_b3d7);
        assert_eq!(sqrtf(bits(5.0)), 0x400f_1bbd);
        assert_eq!(sqrt(bits(5.0)), 0x400f_1bbc);
        assert_eq!(sqrtf(bits(-4.0)), FMAX);
        assert_eq!(sqrt(bits(-4.0)), bits(2.0));
        assert_eq!(sqrtf(0x0000_0005), 0x0000_0005);
        assert_eq!(sqrt(0x0000_0005), 0);
    }
}

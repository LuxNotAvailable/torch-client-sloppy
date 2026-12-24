//! Java's arithmetic where it differs from Rust's, `java.util.Random`
//! ([`JavaRandom`]) and vanilla's `LegacyRandomSource`
//! ([`RandomSource`], what `RandomSource.create(seed)` gives).
//!
//! Same as Rust, no helper needed: `(int) f` is `f as i32` (saturates,
//! NaN to 0), `%` on floats, `Math.min`/`max` on ints. Int `%` and `/`
//! overflow on `MIN / -1`: Java wraps, use `wrapping_rem`/`wrapping_div`.

/// `java.lang.Math`, where Rust's std doesn't match it.
pub struct JMath;

impl JMath {
    /// `Math.round(float)`: `floor(f + 1/2)` computed exactly (Rust rounds
    /// halves away from zero: -2.5 is -3 there, -2 here); NaN is 0, out of
    /// range saturates.
    pub fn round(f: f32) -> i32 {
        round_exact(f as f64) as i32
    }

    /// `Math.round(double)`.
    pub fn round_d(d: f64) -> i64 {
        round_exact(d) as i64
    }

    /// `Math.max(double, double)`: NaN wins, `+0.0` beats `-0.0` (Rust's
    /// `f64::max` drops NaN).
    pub fn max_d(a: f64, b: f64) -> f64 {
        if a.is_nan() || b.is_nan() {
            f64::NAN
        } else if a == b {
            if a.is_sign_negative() { b } else { a }
        } else if a > b {
            a
        } else {
            b
        }
    }

    /// `Math.min(double, double)`: NaN wins, `-0.0` beats `+0.0`.
    pub fn min_d(a: f64, b: f64) -> f64 {
        if a.is_nan() || b.is_nan() {
            f64::NAN
        } else if a == b {
            if a.is_sign_negative() { a } else { b }
        } else if a < b {
            a
        } else {
            b
        }
    }

    /// `Math.max(float, float)`.
    pub fn max(a: f32, b: f32) -> f32 {
        JMath::max_d(a as f64, b as f64) as f32
    }

    /// `Math.min(float, float)`.
    pub fn min(a: f32, b: f32) -> f32 {
        JMath::min_d(a as f64, b as f64) as f32
    }

    /// `Math.signum`: 0 stays 0 (Rust's `signum` gives 1 for +0).
    pub fn signum(f: f32) -> f32 {
        if f > 0.0 {
            1.0
        } else if f < 0.0 {
            -1.0
        } else {
            f
        }
    }

    /// `Math.signum(double)`.
    pub fn signum_d(d: f64) -> f64 {
        if d > 0.0 {
            1.0
        } else if d < 0.0 {
            -1.0
        } else {
            d
        }
    }

    /// `Math.floorMod(int, int)`: the sign of `y`.
    pub fn floor_mod(x: i32, y: i32) -> i32 {
        let r = x.wrapping_rem(y);
        if r != 0 && ((r < 0) != (y < 0)) {
            r + y
        } else {
            r
        }
    }

    /// `Math.floorDiv(int, int)`.
    pub fn floor_div(x: i32, y: i32) -> i32 {
        let q = x.wrapping_div(y);
        if (x.wrapping_rem(y) != 0) && ((x < 0) != (y < 0)) {
            q - 1
        } else {
            q
        }
    }

    /// `Math.floorMod(long, long)`.
    pub fn floor_mod_l(x: i64, y: i64) -> i64 {
        let r = x.wrapping_rem(y);
        if r != 0 && ((r < 0) != (y < 0)) {
            r + y
        } else {
            r
        }
    }

    /// `Math.toRadians`.
    pub fn to_radians(deg: f64) -> f64 {
        deg * 0.017453292519943295
    }

    /// `Math.toDegrees`.
    pub fn to_degrees(rad: f64) -> f64 {
        rad * 57.29577951308232
    }
}

/// `floor(d + 1/2)` without the rounding `d + 0.5` does
/// (0.49999999999999994 + 0.5 is 1.0).
fn round_exact(d: f64) -> f64 {
    // 2^52 and up (and inf, NaN) are already whole.
    if d.is_nan() || d.abs() >= 4_503_599_627_370_496.0 {
        return d;
    }
    let f = d.floor();
    if d >= f + 0.5 { f + 1.0 } else { f }
}

/// `String.hashCode()`, over UTF-16 code units as Java does.
pub fn string_hash(s: &str) -> i32 {
    s.encode_utf16()
        .fold(0i32, |h, c| h.wrapping_mul(31).wrapping_add(c as i32))
}

/// Java's 48-bit LCG. `LEGACY` picks vanilla's `LegacyRandomSource`
/// ([`RandomSource`]) over `java.util.Random` ([`JavaRandom`]): same
/// stream, but `nextDouble` and `nextInt(origin, bound)` differ.
#[derive(Clone, Debug)]
pub struct Lcg48<const LEGACY: bool> {
    seed: u64,
    next_gaussian: Option<f64>,
}

/// `java.util.Random`: `new Random(seed)`.
pub type JavaRandom = Lcg48<false>;

/// Vanilla's `LegacyRandomSource`: `RandomSource.create(seed)`.
pub type RandomSource = Lcg48<true>;

/// Vanilla's name for [`RandomSource`].
pub type LegacyRandomSource = Lcg48<true>;

const MULTIPLIER: u64 = 0x5_DEEC_E66D;
const MASK: u64 = (1 << 48) - 1;

impl<const LEGACY: bool> Lcg48<LEGACY> {
    pub fn new(seed: i64) -> Self {
        Lcg48 {
            seed: (seed as u64 ^ MULTIPLIER) & MASK,
            next_gaussian: None,
        }
    }

    /// `setSeed`: also drops the spare gaussian.
    pub fn set_seed(&mut self, seed: i64) {
        *self = Self::new(seed);
    }

    /// `next(bits)`.
    pub fn next(&mut self, bits: u32) -> i32 {
        self.seed = self.seed.wrapping_mul(MULTIPLIER).wrapping_add(0xB) & MASK;
        (self.seed >> (48 - bits)) as i64 as i32
    }

    pub fn next_int(&mut self) -> i32 {
        self.next(32)
    }

    /// `nextInt(bound)`: in `0..bound`. Panics if `bound <= 0`, as Java
    /// throws.
    pub fn next_int_bounded(&mut self, bound: i32) -> i32 {
        assert!(bound > 0, "bound must be positive");
        if bound & (bound - 1) == 0 {
            return ((bound as i64 * self.next(31) as i64) >> 31) as i32;
        }
        loop {
            let bits = self.next(31);
            let val = bits % bound;
            if bits.wrapping_sub(val).wrapping_add(bound - 1) >= 0 {
                return val;
            }
        }
    }

    /// `nextInt(origin, bound)`: in `origin..bound`. Panics if
    /// `origin >= bound`, as Java throws.
    pub fn next_int_range(&mut self, origin: i32, bound: i32) -> i32 {
        assert!(origin < bound, "bound - origin is non positive");
        if LEGACY {
            // `RandomSource.nextInt(origin, bound)`.
            return origin.wrapping_add(self.next_int_bounded(bound.wrapping_sub(origin)));
        }
        // `java.util.Random` (JDK 17+): `RandomSupport.boundedNextInt`.
        let mut r = self.next_int();
        let n = bound.wrapping_sub(origin);
        let m = n.wrapping_sub(1);
        if n & m == 0 {
            return (r & m).wrapping_add(origin);
        }
        if n > 0 {
            let mut u = ((r as u32) >> 1) as i32;
            loop {
                r = u % n;
                if u.wrapping_add(m).wrapping_sub(r) >= 0 {
                    return r.wrapping_add(origin);
                }
                u = ((self.next_int() as u32) >> 1) as i32;
            }
        }
        while r < origin || r >= bound {
            r = self.next_int();
        }
        r
    }

    /// `RandomSource.nextIntBetweenInclusive(min, max)`.
    pub fn next_int_between_inclusive(&mut self, min: i32, max: i32) -> i32 {
        self.next_int_bounded(max.wrapping_sub(min).wrapping_add(1))
            .wrapping_add(min)
    }

    pub fn next_long(&mut self) -> i64 {
        let hi = self.next(32) as i64;
        let lo = self.next(32) as i64;
        (hi << 32).wrapping_add(lo)
    }

    pub fn next_boolean(&mut self) -> bool {
        self.next(1) != 0
    }

    pub fn next_float(&mut self) -> f32 {
        self.next(24) as f32 * 5.960_464_5e-8
    }

    /// `nextDouble`: 53 random bits times 2^-53 for `java.util.Random`;
    /// vanilla's `combined * 1.110223E-16F` is float maths, so only ~24
    /// bits survive.
    pub fn next_double(&mut self) -> f64 {
        let hi = self.next(26) as i64;
        let lo = self.next(27) as i64;
        let combined = (hi << 27) + lo;
        if LEGACY {
            (combined as f32 * 1.110_223e-16_f32) as f64
        } else {
            combined as f64 * (1.0 / (1u64 << 53) as f64)
        }
    }

    /// `nextGaussian`: Marsaglia's polar method, a spare kept for the next
    /// call.
    pub fn next_gaussian(&mut self) -> f64 {
        if let Some(g) = self.next_gaussian.take() {
            return g;
        }
        loop {
            let a = 2.0 * self.next_double() - 1.0;
            let b = 2.0 * self.next_double() - 1.0;
            let s = a * a + b * b;
            if s < 1.0 && s != 0.0 {
                let m = (-2.0 * s.ln() / s).sqrt();
                self.next_gaussian = Some(b * m);
                return a * m;
            }
        }
    }

    /// `RandomSource.triangle(double mode, double deviation)`.
    pub fn triangle(&mut self, mode: f64, deviation: f64) -> f64 {
        mode + deviation * (self.next_double() - self.next_double())
    }

    /// `RandomSource.triangle(float, float)` (newer vanilla; not in 1.21.1).
    pub fn triangle_f(&mut self, mode: f32, deviation: f32) -> f32 {
        mode + deviation * (self.next_float() - self.next_float())
    }

    /// `RandomSource.fork()`.
    pub fn fork(&mut self) -> Self {
        Self::new(self.next_long())
    }

    /// `consumeCount(n)`: skips `n` `nextInt()` calls.
    pub fn consume_count(&mut self, n: i32) {
        for _ in 0..n {
            self.next_int();
        }
    }
}

impl RandomSource {
    /// `RandomSource.create(seed)`.
    pub fn create(seed: i64) -> RandomSource {
        RandomSource::new(seed)
    }

    /// `forkPositional()`: a `LegacyPositionalRandomFactory`.
    pub fn fork_positional(&mut self) -> PositionalRandomFactory {
        PositionalRandomFactory {
            seed: self.next_long(),
        }
    }
}

/// `LegacyRandomSource.LegacyPositionalRandomFactory`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PositionalRandomFactory {
    pub seed: i64,
}

impl PositionalRandomFactory {
    /// `at(x, y, z)`.
    pub fn at(self, x: i32, y: i32, z: i32) -> RandomSource {
        RandomSource::new(super::mth::Mth::get_seed(x, y, z) ^ self.seed)
    }

    /// `fromHashOf(name)`.
    pub fn from_hash_of(self, name: &str) -> RandomSource {
        RandomSource::new(string_hash(name) as i64 ^ self.seed)
    }

    /// `fromSeed(seed)`.
    pub fn from_seed(self, seed: i64) -> RandomSource {
        RandomSource::new(seed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_matches_java() {
        // Values printed by java.util.Random.
        assert_eq!(JavaRandom::new(0).next_float(), 0.730_967_76);
        let mut r = JavaRandom::new(0);
        let ints: Vec<i32> = (0..3).map(|_| r.next_int_bounded(10)).collect();
        assert_eq!(ints, [0, 8, 9]);
        let mut r = JavaRandom::new(0);
        assert_eq!((r.next_int_bounded(16), r.next_int_bounded(16)), (11, 13));
        assert_eq!(JavaRandom::new(42).next_int(), -1_170_105_035);
        assert_eq!(JavaRandom::new(42).next_double(), 0.727_563_680_032_868_1);
        assert_eq!(JavaRandom::new(42).next_long(), -5_025_562_857_975_149_833);
        // Java's StrictMath.log can differ from Rust's ln in the last bit.
        let mut r = JavaRandom::new(42);
        assert!((r.next_gaussian() - 1.141_905_315_473_054_7).abs() < 1e-14);
        assert!((r.next_gaussian() - 0.919_407_948_982_787_9).abs() < 1e-14);
        let mut r = JavaRandom::new(-7);
        assert!(!r.next_boolean());
        assert_eq!(r.next_float(), 0.901_497_54);
        // new Random(7).nextInt(0, 8): JDK 17's boundedNextInt.
        assert_eq!(JavaRandom::new(7).next_int_range(0, 8), 1);
        assert_eq!(JavaRandom::new(7).next_int_range(-3, 100), 21);
    }

    /// Values from 1.21.1's `LegacyRandomSource`/`BitRandomSource` code
    /// run in Java.
    #[test]
    fn legacy_random_source_matches_vanilla() {
        // RandomSource.create(42).nextDouble(): float maths, not 2^-53.
        assert_eq!(
            RandomSource::create(42).next_double(),
            0.727_563_679_218_292_2
        );
        let mut r = RandomSource::create(42);
        assert!((r.next_gaussian() - 1.141_905_249_038_952_5).abs() < 1e-14);
        assert!((r.next_gaussian() - 0.919_407_969_973_102_7).abs() < 1e-14);
        // create(0).nextInt(5, 10) twice, then nextInt(-3, 100).
        let mut r = RandomSource::create(0);
        assert_eq!(r.next_int_range(5, 10), 5);
        assert_eq!(r.next_int_range(5, 10), 8);
        assert_eq!(r.next_int_range(-3, 100), 39);
        // create(7).nextInt(0, 8): origin + nextInt(8), unlike java.util.Random.
        assert_eq!(RandomSource::create(7).next_int_range(0, 8), 5);
        // create(3).triangle(1f, 2f).
        assert_eq!(
            RandomSource::create(3).triangle_f(1.0, 2.0).to_bits(),
            1_068_182_670
        );
        // f = create(9).forkPositional(); f.at(1, 2, 3).nextInt(), f.fromHashOf("minecraft:x").nextInt().
        let f = RandomSource::create(9).fork_positional();
        assert_eq!(f.at(1, 2, 3).next_int(), 1_379_856_940);
        assert_eq!(f.from_hash_of("minecraft:x").next_int(), 1_590_712_653);
    }

    #[test]
    fn math_matches_java() {
        assert_eq!(JMath::round(-2.5), -2);
        assert_eq!(JMath::round(2.5), 3);
        // Math.round(0.49999997f), Math.round(0.49999999999999994): exact, 0.
        assert_eq!(JMath::round(0.499_999_97), 0);
        assert_eq!(JMath::round_d(0.499_999_999_999_999_94), 0);
        // Math.round(NaN) 0, round(1e20f) MAX, round(-1e20) Long.MIN.
        assert_eq!(JMath::round(f32::NAN), 0);
        assert_eq!(JMath::round(1e20), i32::MAX);
        assert_eq!(JMath::round_d(-1e20), i64::MIN);
        assert_eq!((JMath::round(-0.5), JMath::round_d(-2.5)), (0, -2));
        assert_eq!(JMath::round(8_388_609.0), 8_388_609);
        assert_eq!(
            JMath::round_d(4_503_599_627_370_497.0),
            4_503_599_627_370_497
        );
        // Math.floorMod(MIN, -1) 0, floorDiv(MIN, -1) MIN: wraps, no panic.
        assert_eq!(JMath::floor_mod(i32::MIN, -1), 0);
        assert_eq!(JMath::floor_div(i32::MIN, -1), i32::MIN);
        assert_eq!(JMath::floor_mod_l(i64::MIN, -1), 0);
        // Math.max(1.0, NaN) NaN; max(-0.0, 0.0) 0.0; min(0.0, -0.0) -0.0.
        assert!(JMath::max_d(1.0, f64::NAN).is_nan());
        assert!(JMath::max_d(-0.0, 0.0).is_sign_positive());
        assert!(JMath::min_d(0.0, -0.0).is_sign_negative());
        assert_eq!(JMath::floor_mod(-1, 4), 3);
        assert_eq!(JMath::floor_mod(1, -4), -3);
        assert_eq!(JMath::floor_mod(-4, 4), 0);
        assert_eq!(JMath::floor_div(-1, 4), -1);
        assert_eq!(JMath::floor_div(7, 2), 3);
        assert_eq!(JMath::signum(0.0), 0.0);
        assert_eq!(string_hash("hello"), 99_162_322);
        assert_eq!(string_hash("create:belt"), -528_284_471);
    }
}

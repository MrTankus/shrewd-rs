//! Deterministic datasets shared by the runtime and memory benchmarks.
//!
//! Only `Shrewd` is public, so each dataset is shaped to make the router pick one specific
//! strategy. `packed` asserts that choice, so a routing change fails loudly instead of
//! silently benchmarking a different encoding.

#![allow(dead_code)]

use std::fmt::Debug;
use std::mem::size_of;

use shrewd_rs::{Element, Shrewd};

/// Lengths chosen by where the *packed* data (1-2 bytes per element for these datasets) lands
/// in the cache hierarchy, sized for a desktop-class core (~48 KiB L1d, 1 MiB L2, 32 MiB L3):
/// 4Ki -> L1, 256Ki -> L2, 4Mi -> L3. `pack` reads 8 bytes per element of input, so its
/// working set is 8x larger than these labels suggest.
pub const LENS: [usize; 3] = [1 << 12, 1 << 18, 1 << 22];

/// `LENS` plus a length whose packed data (64-128 MiB) is past any L3, so reads come from DRAM.
/// Kept out of `pack`, where each sample would clone 512 MiB of input.
pub const READ_LENS: [usize; 4] = [1 << 12, 1 << 18, 1 << 22, 1 << 26];

/// Reads per sample in the random-access benchmarks: ~1 µs or more per sample, far above
/// timer resolution. Indices are generated on the fly and never repeat between samples, so
/// this count does not bound the set of cache lines touched.
pub const RANDOM_READS: usize = 1024;

/// splitmix64: fast, reproducible, and good enough to defeat branch prediction.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E3779B97F4A7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }

    /// Uniform in `0..bound`.
    pub fn below(&mut self, bound: u64) -> u64 {
        self.next_u64() % bound
    }
}

/// A value type the benchmarks run on: `i64` or `f64`.
pub trait Value: Element + Copy + Default + Debug + Send + Sync + 'static {
    /// Addition that cannot overflow-panic, so sums can be returned to keep work alive. It must
    /// be reorderable, so a sum measures reading the values, not the additions.
    fn add(self, other: Self) -> Self;
    /// Bits of the value, mixed into the next index of a dependent read chain.
    fn mix(self) -> u64;
    /// The values a plain `Vec` of this type is built from.
    fn vec_data(len: usize) -> Vec<Self>;
    /// For `f64`, the number of decimal places the values are stored with, read from the scale
    /// byte of `to_bytes` (`None`: bit patterns); always `None` for `i64`.
    fn decimal_places(packed: &Shrewd<Self>) -> Option<u8>;
}

impl Value for i64 {
    #[inline(always)]
    fn add(self, other: Self) -> Self {
        self.wrapping_add(other)
    }

    #[inline(always)]
    fn mix(self) -> u64 {
        self as u64
    }

    fn vec_data(len: usize) -> Vec<Self> {
        Size::generate(len)
    }

    fn decimal_places(_packed: &Shrewd<Self>) -> Option<u8> {
        None
    }
}

impl Value for f64 {
    // Adds the bit patterns as integers. `f64` additions would each wait for the previous one
    // (the compiler may not reorder them), so a sum would measure addition latency instead of
    // how fast the values are read. Integer additions are reordered and vectorized, as for i64.
    #[inline(always)]
    fn add(self, other: Self) -> Self {
        f64::from_bits(self.to_bits().wrapping_add(other.to_bits()))
    }

    #[inline(always)]
    fn mix(self) -> u64 {
        self.to_bits()
    }

    fn vec_data(len: usize) -> Vec<Self> {
        F64Random::generate(len)
    }

    fn decimal_places(packed: &Shrewd<Self>) -> Option<u8> {
        // `f64` bytes start with the format version, the f64 marker (5) and the scale: 0-18
        // decimal places, or 255 for bit patterns.
        match packed.to_bytes()[2] {
            255 => None,
            places => Some(places),
        }
    }
}

pub trait Dataset {
    type Value: Value;
    const STRATEGY: &'static str;
    /// Name shown in reports; differs from `STRATEGY` when two datasets share a strategy.
    const LABEL: &'static str = Self::STRATEGY;
    /// Bytes each element takes once packed, used to size the equal-memory benchmarks.
    const PACKED_BYTES_PER_ELEMENT: usize;
    /// For `f64` datasets, the number of decimal places `pack` must choose (`None`: bit patterns).
    const DECIMAL_PLACES: Option<u8> = None;

    fn value(rng: &mut Rng) -> Self::Value;

    fn generate(len: usize) -> Vec<Self::Value> {
        let mut rng = Rng::new(0x5EED ^ len as u64);
        (0..len).map(|_| Self::value(&mut rng)).collect()
    }
}

/// Values spread across the whole i16 range: no narrower offset or small dictionary exists.
pub struct Size;

impl Dataset for Size {
    type Value = i64;
    const STRATEGY: &'static str = "Size";
    const PACKED_BYTES_PER_ELEMENT: usize = 2;

    fn value(rng: &mut Rng) -> i64 {
        rng.below(60_001) as i64 - 30_000
    }
}

/// A narrowband sitting far from zero: i64 values whose offsets fit in i8.
pub struct Offset;

impl Dataset for Offset {
    type Value = i64;
    const STRATEGY: &'static str = "Offset";
    const PACKED_BYTES_PER_ELEMENT: usize = 1;

    fn value(rng: &mut Rng) -> i64 {
        1_000_000_000_000 + rng.below(251) as i64
    }
}

/// 16 widely spread i64 values: wide range, very low cardinality.
pub struct Dictionary;

impl Dataset for Dictionary {
    type Value = i64;
    const STRATEGY: &'static str = "Dictionary";
    const PACKED_BYTES_PER_ELEMENT: usize = 1;

    fn value(rng: &mut Rng) -> i64 {
        (rng.below(16) as i64 - 8) * 1_000_000_000_000_000
    }
}

/// One i64 value, repeated. It sits far from zero, so if `pack` ever stopped choosing Constant
/// it would pick Offset, and the strategy check in `packed` would fail.
/// Packed, it takes no memory per element, so it is left out of the equal-memory comparisons:
/// no budget can be filled with it.
pub struct Constant;

impl Dataset for Constant {
    type Value = i64;
    const STRATEGY: &'static str = "Constant";
    const PACKED_BYTES_PER_ELEMENT: usize = 0;

    fn value(_rng: &mut Rng) -> i64 {
        1_000_000_000_000
    }
}

/// Widely spread i64 values drawn from `len / 8` choices, so nearly that many are distinct:
/// the dictionary table is large, which the 16-value `Dictionary` dataset never exercises.
/// Values come from `generate` only: `value` alone does not know the length.
pub struct ManyDistinct;

impl Dataset for ManyDistinct {
    type Value = i64;
    const STRATEGY: &'static str = "Dictionary";
    const LABEL: &'static str = "ManyDist";
    const PACKED_BYTES_PER_ELEMENT: usize = 3;

    fn value(_rng: &mut Rng) -> i64 {
        unreachable!("ManyDistinct values depend on the length; use generate")
    }

    fn generate(len: usize) -> Vec<i64> {
        let mut rng = Rng::new(0x5EED ^ len as u64);
        let choices = (len / 8).max(1) as u64;
        (0..len)
            .map(|_| (rng.below(choices) as i64) << 33)
            .collect()
    }
}

/// 16 `f64` rates from 0.0625 to 1.46875, in steps of 0.09375: few distinct values with 5
/// decimal places, spread too wide for a narrow band, so they are packed as a dictionary.
pub struct F64Dictionary;

impl Dataset for F64Dictionary {
    type Value = f64;
    const STRATEGY: &'static str = "Dictionary";
    const LABEL: &'static str = "F64Dict";
    const PACKED_BYTES_PER_ELEMENT: usize = 1;
    const DECIMAL_PLACES: Option<u8> = Some(5);

    fn value(rng: &mut Rng) -> f64 {
        0.0625 + rng.below(16) as f64 * 0.09375
    }
}

/// One `f64` value, repeated.
pub struct F64Constant;

impl Dataset for F64Constant {
    type Value = f64;
    const STRATEGY: &'static str = "Constant";
    const LABEL: &'static str = "F64Const";
    const PACKED_BYTES_PER_ELEMENT: usize = 0;
    const DECIMAL_PLACES: Option<u8> = Some(1);

    fn value(_rng: &mut Rng) -> f64 {
        1234.5
    }
}

/// Uniform `f64` values in -1e6..1e6 with every mantissa bit used: no decimal form and nothing
/// to compress, so their bit patterns are stored at 8 bytes each. The worst case, and the
/// overhead of `Shrewd<f64>` over `Vec<f64>`.
pub struct F64Random;

impl Dataset for F64Random {
    type Value = f64;
    const STRATEGY: &'static str = "Size";
    const LABEL: &'static str = "F64Random";
    const PACKED_BYTES_PER_ELEMENT: usize = 8;

    fn value(rng: &mut Rng) -> f64 {
        (rng.next_u64() >> 11) as f64 / (1u64 << 53) as f64 * 2e6 - 1e6
    }
}

/// Prices from 0.01 to 299.99: 2 decimal places, 1 to 29,999 hundredths, so 2 bytes each.
pub struct F64Price;

impl Dataset for F64Price {
    type Value = f64;
    const STRATEGY: &'static str = "Size";
    const LABEL: &'static str = "F64Price";
    const PACKED_BYTES_PER_ELEMENT: usize = 2;
    const DECIMAL_PLACES: Option<u8> = Some(2);

    fn value(rng: &mut Rng) -> f64 {
        (rng.below(29_999) + 1) as f64 / 100.0
    }
}

/// Temperatures from 15.0 to 40.4 in tenths: 150 to 404, a narrow band, so 1 byte each.
pub struct F64Temperature;

impl Dataset for F64Temperature {
    type Value = f64;
    const STRATEGY: &'static str = "Offset";
    const LABEL: &'static str = "F64Temp";
    const PACKED_BYTES_PER_ELEMENT: usize = 1;
    const DECIMAL_PLACES: Option<u8> = Some(1);

    fn value(rng: &mut Rng) -> f64 {
        (150 + rng.below(255)) as f64 / 10.0
    }
}

/// Prices from 0.01 to 99,999.99 with about one value in 1,000 missing, marked by NaN. Without
/// the NaNs they would be stored as hundredths in 4 bytes each; NaN has no decimal form, so every
/// value is stored as its bit pattern, at 8 bytes: what a few missing values cost. (The price
/// range is wide so that the bit patterns are too varied for a dictionary at any length.)
pub struct F64PriceWithNan;

impl Dataset for F64PriceWithNan {
    type Value = f64;
    const STRATEGY: &'static str = "Size";
    const LABEL: &'static str = "F64PrNaN";
    const PACKED_BYTES_PER_ELEMENT: usize = 8;

    fn value(rng: &mut Rng) -> f64 {
        match rng.below(1_000) {
            0 => f64::NAN,
            _ => wide_price(rng),
        }
    }
}

/// A price from 0.01 to 99,999.99.
fn wide_price(rng: &mut Rng) -> f64 {
    (rng.below(9_999_999) + 1) as f64 / 100.0
}

/// Prices from 0.01 to 99,999.99 with a single NaN, as the last value: `pack` checks every value
/// as a decimal before falling back to bit patterns, its slowest path.
pub struct F64LateNan;

impl Dataset for F64LateNan {
    type Value = f64;
    const STRATEGY: &'static str = "Size";
    const LABEL: &'static str = "F64LateNaN";
    const PACKED_BYTES_PER_ELEMENT: usize = 8;

    fn value(rng: &mut Rng) -> f64 {
        wide_price(rng)
    }

    fn generate(len: usize) -> Vec<f64> {
        let mut rng = Rng::new(0x5EED ^ len as u64);
        let mut values: Vec<f64> = (0..len).map(|_| Self::value(&mut rng)).collect();
        if let Some(last) = values.last_mut() {
            *last = f64::NAN;
        }
        values
    }
}

/// `pack`'s worst case for restarts: zeros, then 16 values at the very end that each need one
/// more decimal place than the one before (0.001, 0.0001, ..., 10^-18). Each of them raises the
/// number of places, and the check starts over from the first value, so `pack` checks every
/// value 17 times before choosing 18 places. Stored as 17 distinct integers, in a dictionary
/// with 1-byte indices.
///
/// 16 raises is the most data can force. A decimal's integer must stay below 2^51, about
/// 2.25 × 10^15, so with 18 places every value must be below 0.00225: no value can need only
/// 1 or 2 places, and the raises go 0 → 3, 4, ..., 18. The other values must be 0 for the same
/// reason, unless they need 3 or more places themselves, which would raise the places early.
pub struct F64LateRaises;

impl Dataset for F64LateRaises {
    type Value = f64;
    const STRATEGY: &'static str = "Dictionary";
    const LABEL: &'static str = "F64Raises";
    const PACKED_BYTES_PER_ELEMENT: usize = 1;
    const DECIMAL_PLACES: Option<u8> = Some(18);

    fn value(_rng: &mut Rng) -> f64 {
        0.0
    }

    fn generate(len: usize) -> Vec<f64> {
        let mut values = vec![0.0; len];
        let tail = len.saturating_sub(16);
        for (places, value) in (3..).zip(&mut values[tail..]) {
            // 10^-places, parsed as text would be.
            *value = format!("1e-{places}").parse().unwrap();
        }
        values
    }
}

/// Readings with 17 significant digits in a narrow range, 1234.5678901234000 to
/// 1234.5678901234999, parsed as text would be: many digits, but few steps between the
/// smallest and the largest. As decimals their integers would need 14 places and pass 2^51, so
/// they are stored as bit patterns, which span only 439 steps: 2 bytes each with Offset. Random
/// digits over a wide range, which no encoding can shrink, are `F64Random`.
pub struct F64ManyDigits;

impl Dataset for F64ManyDigits {
    type Value = f64;
    const STRATEGY: &'static str = "Offset";
    const LABEL: &'static str = "F64Digits";
    const PACKED_BYTES_PER_ELEMENT: usize = 2;

    fn value(rng: &mut Rng) -> f64 {
        format!("1234.5678901234{:03}", rng.below(1_000))
            .parse()
            .unwrap()
    }
}

pub fn packed<D: Dataset>(len: usize) -> Shrewd<D::Value> {
    let packed = Shrewd::pack(D::generate(len));
    assert_eq!(
        packed.encoding().as_str(),
        D::STRATEGY,
        "dataset routed to the wrong strategy (len {len})"
    );
    assert_eq!(
        D::Value::decimal_places(&packed),
        D::DECIMAL_PLACES,
        "dataset stored with the wrong number of decimal places (len {len})"
    );
    packed
}

/// Maps a well-mixed 64-bit value onto `0..len` with a multiply instead of a division
/// (Lemire's range reduction), so index generation stays cheap next to a cache-hit read.
#[inline(always)]
pub fn reduce(hash: u64, len: usize) -> usize {
    ((hash as u128 * len as u128) >> 64) as usize
}

/// Next index of a dependent read chain: it cannot be computed before `value`, the result of
/// the previous read, has arrived, so reads cannot overlap. One multiply of extra latency.
#[inline(always)]
pub fn chase(state: &mut u64, value: u64, len: usize) -> usize {
    *state = (*state ^ value).wrapping_mul(0x9E3779B97F4A7C15) | 1;
    reduce(*state, len)
}

/// A container under comparison: a plain `Vec`, or a `Shrewd` packed from one dataset.
/// Each method is the container's natural way of doing the same job, so results compare directly.
pub trait Subject: Sync {
    type Value: Value;
    const BYTES_PER_ELEMENT: usize;

    fn build(len: usize) -> Self;
    fn len(&self) -> usize;
    /// Heap plus the value itself.
    fn footprint(&self) -> usize;
    fn get(&self, index: usize) -> Option<Self::Value>;
    fn sum_for_loop(&self) -> Self::Value;
    fn sum_fold(&self) -> Self::Value;
    /// `Shrewd`: `iter_buffered::<1024>().fold`. `Vec`: the same as `sum_fold`.
    fn sum_fold_buffered(&self) -> Self::Value;
    /// Copies up to `out.len()` values starting at `start`; returns how many.
    fn copy_into(&self, start: usize, out: &mut [Self::Value]) -> usize;
    fn collect(&self) -> Vec<Self::Value>;
}

impl<V: Value> Subject for Vec<V> {
    type Value = V;
    const BYTES_PER_ELEMENT: usize = size_of::<V>();

    fn build(len: usize) -> Self {
        V::vec_data(len)
    }

    fn len(&self) -> usize {
        self.as_slice().len()
    }

    fn footprint(&self) -> usize {
        self.capacity() * size_of::<V>() + size_of::<Vec<V>>()
    }

    #[inline]
    fn get(&self, index: usize) -> Option<V> {
        self.as_slice().get(index).copied()
    }

    fn sum_for_loop(&self) -> V {
        let mut sum = V::default();
        for &value in self {
            sum = sum.add(value);
        }
        sum
    }

    fn sum_fold(&self) -> V {
        self.iter().fold(V::default(), |sum, &value| sum.add(value))
    }

    fn sum_fold_buffered(&self) -> V {
        self.sum_fold()
    }

    fn copy_into(&self, start: usize, out: &mut [V]) -> usize {
        let n = out.len().min(self.as_slice().len().saturating_sub(start));
        out[..n].copy_from_slice(&self[start..start + n]);
        n
    }

    // The benchmark measures `collect` itself, so `to_vec` would measure something else.
    #[allow(clippy::iter_cloned_collect)]
    fn collect(&self) -> Vec<V> {
        self.iter().copied().collect()
    }
}

/// A `Shrewd` packed from dataset `D` (the router's choice is asserted when it is built).
pub struct Packed<D: Dataset>(Shrewd<D::Value>, std::marker::PhantomData<fn() -> D>);

impl<D: Dataset> Subject for Packed<D> {
    type Value = D::Value;
    const BYTES_PER_ELEMENT: usize = D::PACKED_BYTES_PER_ELEMENT;

    fn build(len: usize) -> Self {
        Packed(packed::<D>(len), std::marker::PhantomData)
    }

    fn len(&self) -> usize {
        self.0.len()
    }

    fn footprint(&self) -> usize {
        self.0.memory_size()
    }

    #[inline]
    fn get(&self, index: usize) -> Option<D::Value> {
        self.0.get(index)
    }

    fn sum_for_loop(&self) -> D::Value {
        let mut sum = D::Value::default();
        for value in &self.0 {
            sum = sum.add(value);
        }
        sum
    }

    fn sum_fold(&self) -> D::Value {
        self.0
            .iter()
            .fold(D::Value::default(), |sum, value| sum.add(value))
    }

    fn sum_fold_buffered(&self) -> D::Value {
        self.0
            .iter_buffered::<1024>()
            .fold(D::Value::default(), |sum, value| sum.add(value))
    }

    fn copy_into(&self, start: usize, out: &mut [D::Value]) -> usize {
        self.0.decode_into(start, out)
    }

    fn collect(&self) -> Vec<D::Value> {
        self.0.iter().collect()
    }
}

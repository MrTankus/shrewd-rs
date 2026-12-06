//! How a `Shrewd<f64>` stores its values: each value is turned into an `i64`, and the integers
//! are packed by the same encodings as `i64` values.
//!
//! When every value is a decimal with at most 18 places, such as a price, it is stored as that
//! decimal's digits: 19.99 becomes 1999 with 2 places, which the integer encodings can store
//! in 2 bytes. Otherwise each value is stored as its bit pattern.
//!
//! A decimal's integer must stay below 2^51 (about 2.25 × 10^15), so decimals have at most
//! 15 or 16 significant digits. Values with more, such as 1/3 or computed results, are stored
//! as bit patterns.

use std::mem::size_of;

use super::codec::Reader;
use super::encodings::{F64_TAG, FORMAT_VERSION, SCALE_BITS};
use super::errors::DecodeError;
use super::{Container, Encoding, IntContainer};

/// The most decimal places tried. 10^18 is exact as an `f64`, and an `i64` holds every 18-digit
/// number.
pub(crate) const MAX_DECIMAL_PLACES: u8 = 18;

/// 10^0 to 10^18, all exact as `f64`.
const POWERS_OF_TEN: [f64; MAX_DECIMAL_PLACES as usize + 1] = [
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16,
    1e17, 1e18,
];

/// How the `f64` values were turned into integers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scale {
    /// Each value is stored as its bit pattern, so every value, including `-0.0`, infinities
    /// and NaNs with any payload, comes back exactly.
    Bits,
    /// Each value `x` is stored as `round(x * 10^places)`, and read back as that integer
    /// divided by `10^places`. Only used when every value comes back with exactly its bits.
    Decimal(u8),
}

impl Scale {
    fn to_byte(self) -> u8 {
        match self {
            Scale::Bits => SCALE_BITS,
            Scale::Decimal(places) => places,
        }
    }

    fn from_byte(byte: u8) -> Result<Self, DecodeError> {
        match byte {
            SCALE_BITS => Ok(Scale::Bits),
            places @ 0..=MAX_DECIMAL_PLACES => Ok(Scale::Decimal(places)),
            other => Err(DecodeError::InvalidFloatScale(other)),
        }
    }
}

#[inline(always)]
fn from_bits(n: i64) -> f64 {
    f64::from_bits(n as u64)
}

/// The integer that stands for `x` with the power of ten `power`: `x * power`, rounded to the
/// nearest integer.
///
/// Adding and then subtracting 1.5 × 2^52 rounds to the nearest integer (ties to even) using
/// only IEEE additions, so it gives the same result on every platform and vectorizes without
/// SSE4.1. It is exact while `|x * power| < 2^51`, the only range `fits` accepts.
#[inline(always)]
fn to_decimal(x: f64, power: f64) -> i64 {
    ((x * power + ROUNDER) - ROUNDER) as i64
}

/// 1.5 × 2^52: adding and then subtracting it rounds a value below 2^51 to a whole number.
const ROUNDER: f64 = 6_755_399_441_055_744.0;

/// Reads back a value stored with the power of ten `power`. Division is correctly rounded, so
/// a decimal with at most `places` places comes back as exactly the `f64` it was parsed as.
/// (Multiplying by `10^-places` instead is faster, but `10^-places` is not exact, and it gets
/// 13–52% of 1- to 6-place decimals wrong, depending on the places and the data.)
#[inline(always)]
fn from_decimal(n: i64, power: f64) -> f64 {
    n as f64 / power
}

/// The largest integer a decimal is stored as, exclusive: 2^51, about 2.25 × 10^15. Below it,
/// the rounding in `to_decimal` is exact, and every integer converts to `f64` exactly.
const DECIMAL_LIMIT: f64 = 2_251_799_813_685_248.0;

/// `true` if `x` stored with `places` decimal places reads back with exactly its bits, and its
/// integer is below 2^51.
///
/// The limit keeps decimals to what they are for: values with up to about 15 significant
/// digits. Past it, a value such as 1/3 or `0.1 + 0.2` can still read back exactly with 16 to
/// 18 places, but its integer is as large as its bit pattern and often spread wider, so it
/// would take as much space or more, and cost a division on every read. Bit patterns are
/// then stored instead. NaN and infinities fail the comparison, so they never fit.
#[inline(always)]
fn fits(x: f64, places: u8) -> bool {
    let power = POWERS_OF_TEN[places as usize];
    let scaled = x * power;
    // The same rounding as `to_decimal`, without converting to `i64` and back: below the limit
    // the rounded value is a whole number, which converts to `i64` and back unchanged, so
    // `rounded / power` is exactly what `from_decimal(to_decimal(x, power), power)` reads back.
    // Skipping the conversions keeps the check vectorized on CPUs without packed `f64` to `i64`
    // conversion, such as x86 with AVX2.
    let rounded = (scaled + ROUNDER) - ROUNDER;
    // `&`, not `&&`: both sides are always computed, so a chunk of checks has no branches.
    (scaled.abs() < DECIMAL_LIMIT) & ((rounded / power).to_bits() == x.to_bits())
}

/// The fewest decimal places with which `x` reads back exactly, if any.
fn places_needed(x: f64) -> Option<u8> {
    (0..=MAX_DECIMAL_PLACES).find(|&places| fits(x, places))
}

/// The number of decimal places with which every value reads back exactly, or `None` if there
/// is none: a value is NaN, infinite or `-0.0`, has more than 18 places, or needs an integer
/// of 2^51 or more (too large, or too many significant digits).
///
/// Every value is checked in order, starting with 0 places. A value that needs more places
/// raises the number and the check starts over, because a value that fits with fewer places is
/// not guaranteed to fit with more: its integer grows tenfold per place and can pass 2^51, or
/// round differently. This happens at most 18 times. Data that cannot be stored as
/// decimals, such as computed values, usually fails in its first chunk of values.
///
/// An earlier version first sampled 1,024 values to choose the number of places. Benchmarks
/// showed no gain at any length, and 10-31% slower packing of 4,096 values, so it was removed.
fn decimal_places(values: &[f64]) -> Option<u8> {
    let mut places = 0;
    loop {
        let Some(misfit) = first_misfit(values, places) else {
            return Some(places);
        };
        match places_needed(misfit) {
            Some(needed) if needed > places => places = needed,
            // No number of places fits this value, or it needs fewer places but the others
            // make its integer too large to be exact.
            _ => return None,
        }
    }
}

/// How many values `first_misfit` checks at a time.
const CHUNK: usize = 16;

/// The first value that does not fit with `places`, if any.
///
/// Each chunk of 16 values is checked without stopping at a failure (`ok &= ...`), so the
/// check has no branch per value and vectorizes. Only a chunk with a failure is searched
/// value by value. On an Apple M-series CPU, this made detection about 40% faster than stopping
/// at the first failure, and `pack` of decimal data 6–24% faster.
fn first_misfit(values: &[f64], places: u8) -> Option<f64> {
    let misfit_in = |chunk: &[f64]| chunk.iter().copied().find(|&x| !fits(x, places));
    let (chunks, rest) = values.as_chunks::<CHUNK>();
    for chunk in chunks {
        let mut ok = true;
        for &x in chunk {
            ok &= fits(x, places);
        }
        if !ok {
            return misfit_in(chunk);
        }
    }
    misfit_in(rest)
}

/// What a `Shrewd<f64>` holds: the integers the values were turned into, and how.
#[derive(Debug)]
pub struct FloatContainer {
    ints: IntContainer,
    scale: Scale,
}

// Only tests need to know the scale chosen; users see its effect in `memory_size`.
#[cfg(test)]
impl FloatContainer {
    /// The number of decimal places the values are stored with, or `None` if they are stored
    /// as bit patterns.
    pub(crate) fn decimal_places(&self) -> Option<u8> {
        match self.scale {
            Scale::Bits => None,
            Scale::Decimal(places) => Some(places),
        }
    }
}

impl Container for FloatContainer {
    type Value = f64;

    fn pack(v: Vec<f64>) -> Self {
        // `f64` and `i64` have the same size and alignment, so `collect` reuses the input's
        // buffer: nothing is allocated, and peak memory is the same as for `i64` values.
        let (ints, scale): (Vec<i64>, Scale) = match decimal_places(&v) {
            Some(places) if !v.is_empty() => {
                let power = POWERS_OF_TEN[places as usize];
                let ints = v.into_iter().map(|x| to_decimal(x, power)).collect();
                (ints, Scale::Decimal(places))
            }
            _ => {
                let ints = v.into_iter().map(|x| x.to_bits() as i64).collect();
                (ints, Scale::Bits)
            }
        };
        FloatContainer {
            ints: IntContainer::pack(ints),
            scale,
        }
    }

    #[inline(always)]
    fn get(&self, index: usize) -> Option<f64> {
        let n = self.ints.get(index)?;
        Some(match self.scale {
            Scale::Bits => from_bits(n),
            Scale::Decimal(places) => from_decimal(n, POWERS_OF_TEN[places as usize]),
        })
    }

    fn memory_size(&self) -> usize {
        // `IntContainer` counts its own size; replace it with the size of this whole struct.
        self.ints.memory_size() - size_of::<IntContainer>() + size_of::<Self>()
    }

    #[inline]
    fn len(&self) -> usize {
        self.ints.len()
    }

    #[inline(always)]
    fn encoding(&self) -> Encoding {
        self.ints.encoding()
    }

    fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(3 * size_of::<u8>() + self.ints.tagged_len());
        out.push(FORMAT_VERSION);
        out.push(F64_TAG);
        out.push(self.scale.to_byte());
        self.ints.write_tagged(&mut out);
        out
    }

    fn from_bytes(data: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(data);
        match reader.read_u8()? {
            FORMAT_VERSION => {}
            other => return Err(DecodeError::UnsupportedVersion(other)),
        }
        match reader.read_u8()? {
            F64_TAG => {}
            // A known encoding without the `f64` marker: the bytes hold `i64` values.
            tag if Encoding::from_tag(tag).is_ok() => {
                return Err(DecodeError::WrongValueType {
                    expected: "f64",
                    found: "i64",
                });
            }
            other => return Err(DecodeError::InvalidEncoding(other)),
        }
        let scale = Scale::from_byte(reader.read_u8()?)?;
        let encoding = Encoding::from_tag(reader.read_u8()?)?;
        let ints = IntContainer::read_contents(encoding, &mut reader)?;
        Ok(FloatContainer { ints, scale })
    }

    #[inline]
    fn decode_into(&self, start: usize, out: &mut [f64]) -> usize {
        match self.scale {
            Scale::Bits => self.ints.decode_map_into(start, out, from_bits),
            Scale::Decimal(places) => {
                let power = POWERS_OF_TEN[places as usize];
                self.ints
                    .decode_map_into(start, out, move |n| from_decimal(n, power))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Shrewd;

    /// Values whose bits must survive exactly: signed zeros, infinities, subnormals, the
    /// extremes, and NaNs with different signs and payloads.
    fn edge_values() -> Vec<f64> {
        vec![
            0.0,
            -0.0,
            1.0,
            -1.0,
            0.1 + 0.2,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::MIN,
            f64::MAX,
            f64::MIN_POSITIVE,
            f64::from_bits(1),                     // the smallest subnormal
            -f64::from_bits(1),                    // and its negative
            f64::from_bits(0x000F_FFFF_FFFF_FFFF), // the largest subnormal
            f64::NAN,
            -f64::NAN,
            f64::from_bits(0x7FF0_0000_0000_0001), // a signalling NaN
            f64::from_bits(0xFFF8_DEAD_BEEF_0001), // a negative NaN with a payload
            f64::EPSILON,
            std::f64::consts::PI,
        ]
    }

    fn bits(values: &[f64]) -> Vec<u64> {
        values.iter().map(|x| x.to_bits()).collect()
    }

    /// Deterministic values: `len` prices from 0.01 to 299.99, 2 decimal places.
    fn prices(len: usize) -> Vec<f64> {
        (0..len)
            .map(|i| ((i * 7919 + 13) % 29_999 + 1) as f64 / 100.0)
            .collect()
    }

    /// A small deterministic generator (xorshift64*), so randomized tests repeat exactly.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        /// Uniform in `0..bound`.
        fn below(&mut self, bound: u64) -> u64 {
            self.next() % bound
        }
    }

    /// Packs `values` and checks that every read, and a trip through bytes, gives back exactly
    /// `values`, whatever encoding and scale were chosen.
    fn assert_exact_whatever_chosen(values: &[f64], label: &str) {
        let packed = Shrewd::pack(values.to_vec());
        assert_reads_exactly(&packed, values, label);
        let restored = Shrewd::<f64>::from_bytes(&packed.to_bytes()).unwrap();
        assert_reads_exactly(&restored, values, &format!("{label} (from bytes)"));
    }

    /// Checks every way of reading `packed` against `expected`, bit for bit.
    fn assert_reads_exactly(packed: &Shrewd<f64>, expected: &[f64], label: &str) {
        let expected = bits(expected);
        assert_eq!(packed.len(), expected.len(), "{label}: len");
        let by_get: Vec<u64> = (0..packed.len())
            .map(|i| packed.get(i).unwrap().to_bits())
            .collect();
        assert_eq!(by_get, expected, "{label}: get");
        assert_eq!(packed.get(packed.len()), None, "{label}: get past the end");
        assert_eq!(
            bits(&packed.iter().collect::<Vec<_>>()),
            expected,
            "{label}: iter"
        );
        assert_eq!(
            bits(&packed.iter_buffered::<7>().collect::<Vec<_>>()),
            expected,
            "{label}: iter_buffered"
        );
        let folded = packed.iter().fold(Vec::new(), |mut acc, x| {
            acc.push(x.to_bits());
            acc
        });
        assert_eq!(folded, expected, "{label}: fold");
        for start in [0, 1, expected.len() / 2, expected.len()] {
            let mut out = vec![0.5f64; 5];
            let n = packed.decode_into(start, &mut out);
            let want = expected.len().saturating_sub(start).min(5);
            assert_eq!(n, want, "{label}: decode_into({start}) count");
            assert_eq!(
                bits(&out[..n]),
                expected[start..start + n],
                "{label}: decode_into({start})"
            );
            assert!(
                out[n..].iter().all(|&x| x == 0.5),
                "{label}: decode_into({start}) tail"
            );
        }
    }

    /// Packs `values`, checks the encoding and the decimal places chosen (`None`: bit
    /// patterns), and that every read and a trip through bytes gives back exactly `values`.
    fn assert_round_trip(
        values: Vec<f64>,
        expected_type: Encoding,
        expected_places: Option<u8>,
        label: &str,
    ) -> Shrewd<f64> {
        let packed = Shrewd::pack(values.clone());
        assert_eq!(packed.encoding(), expected_type, "{label}: encoding");
        assert_eq!(
            packed.0.decimal_places(),
            expected_places,
            "{label}: places"
        );
        assert_reads_exactly(&packed, &values, label);
        let bytes = packed.to_bytes();
        let scale = expected_places.unwrap_or(SCALE_BITS);
        assert_eq!(
            &bytes[..3],
            &[FORMAT_VERSION, F64_TAG, scale],
            "{label}: header"
        );
        let restored = Shrewd::<f64>::from_bytes(&bytes).unwrap();
        assert_eq!(
            restored.encoding(),
            expected_type,
            "{label}: restored encoding"
        );
        assert_eq!(
            restored.0.decimal_places(),
            expected_places,
            "{label}: restored places"
        );
        assert_reads_exactly(&restored, &values, &format!("{label} (from bytes)"));
        assert_eq!(restored.to_bytes(), bytes, "{label}: re-encoded bytes");
        packed
    }

    // ---- Bit patterns ----------------------------------------------------------------------

    #[test]
    fn test_edge_values_round_trip_exactly() {
        // NaN, infinities and -0.0 have no decimal form; 19 distinct values in 19 are stored at
        // full width.
        assert_round_trip(edge_values(), Encoding::Size, None, "edge values");
    }

    #[test]
    fn test_repeated_edge_values_use_a_dictionary() {
        let values = edge_values().repeat(50);
        assert_round_trip(values, Encoding::Dictionary, None, "repeated edge values");
    }

    #[test]
    fn test_one_value_everywhere_is_constant() {
        let cases = [
            (0.0, Some(0)),
            (2.5, Some(1)),
            (-0.0, None),
            (f64::NAN, None),
            (f64::from_bits(0xFFF8_DEAD_BEEF_0001), None),
        ];
        for (value, places) in cases {
            let label = format!("constant {:#x}", value.to_bits());
            let packed = assert_round_trip(vec![value; 1000], Encoding::Constant, places, &label);
            assert_eq!(
                packed.memory_size(),
                size_of::<Shrewd<f64>>(),
                "{label}: no heap"
            );
        }
    }

    #[test]
    fn test_signed_zeros_are_different_values() {
        // `0.0 == -0.0`, but their bits differ, so they are not one constant, and -0.0 has no
        // decimal form: it would come back as 0.0.
        let values: Vec<f64> = [0.0, -0.0].repeat(500);
        assert_round_trip(values, Encoding::Dictionary, None, "signed zeros");
    }

    #[test]
    fn test_random_values_are_stored_at_full_width() {
        use rand::RngExt;
        let mut rng = rand::rng();
        let values: Vec<f64> = (0..5_000)
            .map(|_| rng.random::<f64>() * 1e6 - 5e5)
            .collect();
        let packed = assert_round_trip(values.clone(), Encoding::Size, None, "random");
        assert_eq!(
            packed.memory_size(),
            values.len() * 8 + size_of::<Shrewd<f64>>()
        );
    }

    #[test]
    fn test_close_bit_patterns_use_an_offset() {
        // Values a few ulps apart around 1/3 have no decimal form, but their bit patterns span
        // only 7,000: 2 bytes each around the center, instead of 8.
        let third = (1.0f64 / 3.0).to_bits();
        let values: Vec<f64> = (0..1000).map(|i| f64::from_bits(third + i * 7)).collect();
        let packed = assert_round_trip(values, Encoding::Offset, None, "close bits");
        assert!(packed.memory_size() < 2 * 1000 + size_of::<Shrewd<f64>>() + 64);
    }

    // ---- Decimals ----------------------------------------------------------------------------

    #[test]
    fn test_prices_take_two_bytes() {
        let values = prices(10_000);
        // 1 to 29,999 hundredths fit in an i16.
        let packed = assert_round_trip(values.clone(), Encoding::Size, Some(2), "prices");
        assert_eq!(
            packed.memory_size(),
            values.len() * 2 + size_of::<Shrewd<f64>>()
        );
    }

    #[test]
    fn test_temperatures_in_a_narrow_band_take_one_byte() {
        // 15.0 to 40.4 °C in tenths: 150 to 404, a range that fits in one byte.
        let values: Vec<f64> = (0..10_000)
            .map(|i| (150 + i * 37 % 255) as f64 / 10.0)
            .collect();
        let packed = assert_round_trip(values.clone(), Encoding::Offset, Some(1), "temperatures");
        assert_eq!(
            packed.memory_size(),
            values.len() + size_of::<Shrewd<f64>>()
        );
    }

    #[test]
    fn test_few_distinct_decimals_take_one_byte() {
        let rates = [0.05, 0.075, 0.1, 0.125, 0.2];
        let values: Vec<f64> = (0..10_000).map(|i| rates[i * 7 % rates.len()]).collect();
        // Thousandths 50 to 200: a narrow band, so no table is needed.
        let packed = assert_round_trip(values.clone(), Encoding::Offset, Some(3), "rates");
        assert_eq!(
            packed.memory_size(),
            values.len() + size_of::<Shrewd<f64>>()
        );
    }

    #[test]
    fn test_whole_numbers_use_no_decimal_places() {
        let values: Vec<f64> = (0..1_000).map(|i| (i * 3 - 1_500) as f64).collect();
        assert_round_trip(values, Encoding::Size, Some(0), "whole numbers");
    }

    #[test]
    fn test_places_are_the_most_any_value_needs() {
        // 0.375 needs 3 places, so 0.5 and 2.0 are stored with 3 too: 500, 375 and 2000.
        let values = vec![0.5, 0.375, 2.0];
        assert_round_trip(values, Encoding::Size, Some(3), "most places");
    }

    #[test]
    fn test_many_significant_digits_still_read_back_exactly() {
        // 0.1 + 0.2 is 0.30000000000000004: 17 significant digits. It reads back exactly with 18
        // places, but its integer would be past 2^51, so the values are stored as bit patterns.
        let values = vec![0.5, 0.1 + 0.2, 0.25];
        let packed = Shrewd::pack(values.clone());
        assert_eq!(packed.0.decimal_places(), None);
        assert_reads_exactly(&packed, &values, "0.1 + 0.2");
        assert_eq!(packed.memory_size(), 3 * 8 + size_of::<Shrewd<f64>>());
        let restored = Shrewd::<f64>::from_bytes(&packed.to_bytes()).unwrap();
        assert_reads_exactly(&restored, &values, "0.1 + 0.2 (from bytes)");
    }

    #[test]
    fn test_a_late_value_raises_the_places() {
        // Tenths until the very last value, which needs 3 places: the check starts over with 3,
        // and every earlier value must fit with 3 too.
        let mut values: Vec<f64> = (0..100_000).map(|i| (i % 1000) as f64 / 10.0).collect();
        values[99_999] = 12.345;
        // 1,001 distinct values from 0 to 99,900 thousandths: a 2-byte dictionary beats 4-byte
        // integers.
        assert_round_trip(values, Encoding::Dictionary, Some(3), "late value");
    }

    #[test]
    fn test_fits_matches_storing_and_reading_back() {
        // `fits` skips the conversion to `i64` and back. It must accept exactly the values that
        // `to_decimal` and `from_decimal` store and read back with their bits, below the limit.
        let reference = |x: f64, places: u8| {
            let power = POWERS_OF_TEN[places as usize];
            (x * power).abs() < DECIMAL_LIMIT
                && from_decimal(to_decimal(x, power), power).to_bits() == x.to_bits()
        };
        let mut rng = Rng(0x2545_F491_4F6C_DD1D);
        let mut values = edge_values();
        for exp in [-20, -3, 0, 3, 15, 16, 50, 51, 52, 53, 63] {
            let x = 2f64.powi(exp);
            values.extend([
                x,
                -x,
                f64::from_bits(x.to_bits() - 1),
                f64::from_bits(x.to_bits() + 1),
            ]);
        }
        for _ in 0..200_000 {
            values.push(match rng.below(3) {
                // Any bit pattern.
                0 => f64::from_bits(rng.next()),
                // Decimals with 0 to 18 places.
                1 => {
                    let places = rng.below(19) as i32;
                    (rng.next() >> rng.below(64)) as i64 as f64 / 10f64.powi(places)
                }
                // Values near the limit for some number of places.
                _ => {
                    let places = rng.below(19) as i32;
                    (DECIMAL_LIMIT + rng.below(2_000) as f64 - 1_000.0) / 10f64.powi(places)
                }
            });
        }
        for &x in &values {
            for places in 0..=MAX_DECIMAL_PLACES {
                assert_eq!(
                    fits(x, places),
                    reference(x, places),
                    "{x:e} with {places} places"
                );
            }
        }
    }

    #[test]
    fn test_close_full_precision_values_use_bit_patterns() {
        // Values within 50,000 steps of 1.0 read back exactly with 16 places, but their
        // integers would be past 2^51, and span about 110,000: 4 bytes each with Offset. As bit
        // patterns they span 50,000: 2 bytes each.
        let one = 1.0f64.to_bits();
        let mut rng = Rng(0xA076_1D64_78BD_642F);
        let values: Vec<f64> = (0..10_000)
            .map(|_| f64::from_bits(one + rng.below(50_000)))
            .collect();
        let packed = assert_round_trip(values, Encoding::Offset, None, "close to 1.0");
        assert!(packed.memory_size() < 2 * 10_000 + size_of::<Shrewd<f64>>() + 64);
    }

    #[test]
    fn test_a_raise_rechecks_the_earlier_values() {
        // 1234567890123457 fits with 0 places, so the check passes it, then 0.5 raises the
        // places to 1. With 1 place its integer is past 2^51, and the rounding would also make
        // it read back wrong, so the check must start over, find that it no longer fits, and
        // store bit patterns. Continuing from 0.5 instead would choose 1 place, and the first
        // value would read back wrong.
        let big = 1_234_567_890_123_457.0;
        let power = POWERS_OF_TEN[1];
        assert!(fits(big, 0) && !fits(big, 1));
        assert_ne!(from_decimal(to_decimal(big, power), power), big);
        let values = vec![big, 0.5];
        assert_eq!(decimal_places(&values), None);
        assert_round_trip(values, Encoding::Size, None, "big whole number then 0.5");
    }

    #[test]
    fn test_one_value_without_a_decimal_form_stores_all_as_bits() {
        for (bad, label) in [
            (f64::NAN, "NaN"),
            (f64::INFINITY, "infinity"),
            (-0.0, "-0.0"),
            (1.0 / 3.0, "a third"),
            (1e300, "too large"),
            (f64::from_bits(1), "subnormal"),
        ] {
            let mut values = prices(4096);
            values[4000] = bad;
            let packed = Shrewd::pack(values.clone());
            assert_eq!(packed.0.decimal_places(), None, "{label}");
            assert_reads_exactly(&packed, &values, label);
        }
    }

    #[test]
    fn test_decimal_detection_edges() {
        assert_eq!(decimal_places(&[]), Some(0));
        assert_eq!(decimal_places(&[0.0]), Some(0));
        assert_eq!(decimal_places(&[-0.0]), None);
        assert_eq!(decimal_places(&[1e-18]), Some(18));
        assert_eq!(decimal_places(&[1e-19]), None);
        // The largest whole number below the limit, and the limit itself.
        assert_eq!(decimal_places(&[2f64.powi(51) - 1.0]), Some(0));
        assert_eq!(decimal_places(&[-(2f64.powi(51) - 1.0)]), Some(0));
        assert_eq!(decimal_places(&[2f64.powi(51)]), None);
        assert_eq!(decimal_places(&[-(2f64.powi(51))]), None);
        // The limit applies to the integer, so it depends on the places: 0.2251799813685247 is
        // just below it with 16 places.
        assert_eq!(decimal_places(&[0.225_179_981_368_524_7]), Some(16));
        for x in [2f64.powi(52), 2f64.powi(60), 9.2e18, -9.2e18, 1e19] {
            assert_eq!(decimal_places(&[x]), None, "{x}");
        }
        // Values that read back exactly with 16-18 places, but whose integers would pass the
        // limit.
        for x in [
            1.0 / 3.0,
            0.1 + 0.2,
            std::f64::consts::PI,
            std::f64::consts::E,
        ] {
            assert_eq!(decimal_places(&[x]), None, "{x}");
        }
    }

    #[test]
    fn test_random_decimals_are_found() {
        // Random decimals with up to 15 significant digits: up to 9 digits before the point
        // and 0 to 6 after it. `n / 10^p` is exactly how such a decimal is parsed.
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        for round in 0..300 {
            let places = (round % 7) as u8;
            let power = POWERS_OF_TEN[places as usize];
            let len = 1 + rng.below(300) as usize;
            let values: Vec<f64> = (0..len)
                .map(|_| (rng.below(2_000_000_000) as i64 - 1_000_000_000) as f64 / power)
                .collect();
            let label = format!("round {round}, {places} places");
            let packed = Shrewd::pack(values.clone());
            let found = packed.0.decimal_places();
            assert!(
                found.is_some_and(|found| found <= places),
                "{label}: found {found:?}"
            );
            assert_reads_exactly(&packed, &values, &label);
        }
    }

    #[test]
    fn test_large_whole_numbers_read_back_exactly() {
        // Around 2^51-2^53 the rounding in `to_decimal` stops being exact, and at 2^63 the
        // integer saturates. Whatever is chosen, every value must come back exactly, alone and
        // mixed with decimals.
        let mut edges = Vec::new();
        for exp in [51, 52, 53, 62, 63] {
            let x = 2f64.powi(exp);
            for k in [-3.0, -1.0, 0.0, 1.0, 3.0] {
                edges.push(x + k * 2f64.powi(exp - 52).max(1.0));
            }
            edges.push(-x);
        }
        edges.extend([9.2e18, -9.2e18, 1e19, f64::MAX, f64::MIN_POSITIVE]);
        for &x in &edges {
            assert_exact_whatever_chosen(&[x; 3], &format!("{x:e} alone"));
            let mut values = prices(100);
            values[50] = x;
            assert_exact_whatever_chosen(&values, &format!("{x:e} among prices"));
        }
        assert_exact_whatever_chosen(&edges, "all large values");
    }

    #[test]
    fn test_a_nan_as_the_last_value_stores_all_as_bits() {
        let mut values = prices(100_000);
        values[99_999] = f64::NAN;
        // 29,999 distinct prices and one NaN: a 2-byte dictionary of the bit patterns.
        assert_round_trip(values.clone(), Encoding::Dictionary, None, "late NaN");

        // The same after the places were raised by an earlier value.
        values[10] = 0.125;
        assert_eq!(Shrewd::pack(values).0.decimal_places(), None);
    }

    #[test]
    fn test_a_misfit_is_found_in_every_position_of_a_chunk() {
        // Detection checks 16 values at a time: a value that does not fit must be found in any
        // position of a chunk, and in the values after the last whole chunk.
        for len in [1, 15, 16, 17, 47, 48, 50] {
            for at in 0..len {
                let mut values = prices(len);
                values[at] = f64::NAN;
                assert_eq!(decimal_places(&values), None, "NaN at {at} of {len}");
                values[at] = 0.125;
                assert_eq!(decimal_places(&values), Some(3), "0.125 at {at} of {len}");
                assert_eq!(first_misfit(&values, 2), Some(0.125), "at {at} of {len}");
                assert_eq!(first_misfit(&values, 3), None, "at {at} of {len}");
            }
        }
    }

    // ---- Shared ------------------------------------------------------------------------------

    #[test]
    fn test_f64_size() {
        // `Scale` (2 bytes: its tag and the places) rounds `IntContainer` (56 bytes, 8-byte
        // aligned) up to 64.
        assert_eq!(size_of::<Shrewd<f64>>(), size_of::<Shrewd<i64>>() + 8);
    }

    #[test]
    fn test_shrewd_is_send_and_sync_in_generic_code() {
        fn assert_send_sync<T: Send + Sync>() {}
        fn generic<T: crate::Element + 'static>() {
            assert_send_sync::<Shrewd<T>>();
            assert_send_sync::<crate::Iter<'static, 64, T>>();
        }
        generic::<i64>();
        generic::<f64>();
    }

    #[test]
    fn test_empty() {
        let packed = Shrewd::<f64>::pack(Vec::new());
        assert!(packed.is_empty());
        assert_eq!(packed.iter().count(), 0);
        let restored = Shrewd::<f64>::from_bytes(&packed.to_bytes()).unwrap();
        assert!(restored.is_empty());
    }

    #[test]
    fn test_byte_format() {
        // Three times 1.5: version 1, the f64 marker, 1 decimal place, then a Constant encoding
        // (4) of the integer 15: the count and the value.
        let mut expected = vec![1, 5, 1, 4];
        expected.extend_from_slice(&3u64.to_le_bytes());
        expected.extend_from_slice(&15i64.to_le_bytes());
        assert_eq!(Shrewd::pack(vec![1.5f64; 3]).to_bytes(), expected);
        let restored = Shrewd::<f64>::from_bytes(&expected).unwrap();
        assert_eq!(restored.iter().collect::<Vec<_>>(), [1.5; 3]);

        // Three NaNs: the bit-pattern scale (255), then the bits.
        let mut expected = vec![1, 5, 0xFF, 4];
        expected.extend_from_slice(&3u64.to_le_bytes());
        expected.extend_from_slice(&f64::NAN.to_bits().to_le_bytes());
        assert_eq!(Shrewd::pack(vec![f64::NAN; 3]).to_bytes(), expected);
    }

    #[test]
    fn test_bytes_of_the_other_type_are_rejected() {
        let i64_bytes = Shrewd::pack(vec![1i64, 2, 3]).to_bytes();
        assert_eq!(
            Shrewd::<f64>::from_bytes(&i64_bytes).err(),
            Some(DecodeError::WrongValueType {
                expected: "f64",
                found: "i64"
            })
        );
        let f64_bytes = Shrewd::pack(vec![1.0f64, 2.0, 3.0]).to_bytes();
        assert_eq!(
            Shrewd::<i64>::from_bytes(&f64_bytes).err(),
            Some(DecodeError::WrongValueType {
                expected: "i64",
                found: "f64"
            })
        );
    }

    #[test]
    fn test_invalid_header_bytes_are_rejected() {
        let bytes = Shrewd::pack(vec![1.5f64; 3]).to_bytes();

        let mut wrong_version = bytes.clone();
        wrong_version[0] = FORMAT_VERSION + 1;
        assert_eq!(
            Shrewd::<f64>::from_bytes(&wrong_version).err(),
            Some(DecodeError::UnsupportedVersion(FORMAT_VERSION + 1))
        );

        let mut unknown_tag = bytes.clone();
        unknown_tag[1] = 9;
        assert_eq!(
            Shrewd::<f64>::from_bytes(&unknown_tag).err(),
            Some(DecodeError::InvalidEncoding(9))
        );

        for scale in [MAX_DECIMAL_PLACES + 1, 100, SCALE_BITS - 1] {
            let mut unknown_scale = bytes.clone();
            unknown_scale[2] = scale;
            assert_eq!(
                Shrewd::<f64>::from_bytes(&unknown_scale).err(),
                Some(DecodeError::InvalidFloatScale(scale))
            );
        }
        // Any number of places up to 18 is valid, and only changes how the integers are read.
        let mut more_places = bytes.clone();
        more_places[2] = MAX_DECIMAL_PLACES;
        let restored = Shrewd::<f64>::from_bytes(&more_places).unwrap();
        assert_eq!(restored.get(0), Some(15.0 / 1e18));

        let mut unknown_encoding = bytes;
        unknown_encoding[3] = 9;
        assert_eq!(
            Shrewd::<f64>::from_bytes(&unknown_encoding).err(),
            Some(DecodeError::InvalidEncoding(9))
        );
    }

    #[test]
    fn test_truncated_bytes_are_eof() {
        for values in [
            vec![1.5f64; 3],
            edge_values(),
            edge_values().repeat(20),
            prices(100),
            vec![],
        ] {
            let bytes = Shrewd::pack(values).to_bytes();
            for len in 0..bytes.len() {
                assert_eq!(
                    Shrewd::<f64>::from_bytes(&bytes[..len]).err(),
                    Some(DecodeError::UnexpectedEOF),
                    "{len} of {} bytes",
                    bytes.len()
                );
            }
        }
    }

    #[test]
    fn test_to_bytes_allocates_exactly() {
        for values in [
            vec![1.5f64; 3],
            edge_values(),
            edge_values().repeat(20),
            prices(100),
        ] {
            let bytes = Shrewd::pack(values).to_bytes();
            assert_eq!(bytes.len(), bytes.capacity());
        }
    }

    #[test]
    fn test_iterator_skips_without_decoding() {
        let values: Vec<f64> = (0..1000).map(|i| i as f64 * 0.5).collect();
        let packed = Shrewd::pack(values.clone());
        assert_eq!(packed.0.decimal_places(), Some(1));
        assert_eq!(packed.iter().nth(777), Some(values[777]));
        assert_eq!(packed.iter().last(), Some(values[999]));
        assert_eq!(packed.iter().skip(10).len(), 990);
        assert_eq!(packed.iter().sum::<f64>(), values.iter().sum::<f64>());
    }

    #[test]
    fn test_from_and_collect_match_pack() {
        let values = prices(1000);
        let packed = Shrewd::pack(values.clone());
        let from: Shrewd<f64> = values.clone().into();
        let collected: Shrewd<f64> = values.iter().copied().collect();
        for (other, label) in [(from, "from"), (collected, "collect")] {
            assert_eq!(other.to_bytes(), packed.to_bytes(), "{label}");
            assert_reads_exactly(&other, &values, label);
        }
    }

    /// Corrupts and truncates valid bytes of type `T` at random. `from_bytes` must never panic,
    /// and what it accepts must read without panicking and re-encode to the same bytes. Bytes
    /// after the encoded data are ignored, so the re-encoded bytes may be a prefix.
    fn fuzz_from_bytes<T: crate::Element>(valid: Vec<Vec<u8>>, rng: &mut Rng) {
        for bytes in valid {
            for _ in 0..2_000 {
                let mut corrupt = bytes.clone();
                for _ in 0..1 + rng.below(4) {
                    let at = rng.below(corrupt.len() as u64) as usize;
                    corrupt[at] = rng.next() as u8;
                }
                if rng.below(4) == 0 {
                    corrupt.truncate(rng.below(corrupt.len() as u64 + 1) as usize);
                }
                if let Ok(restored) = Shrewd::<T>::from_bytes(&corrupt) {
                    let _ = restored.iter().count();
                    let _ = restored.get(restored.len().saturating_sub(1));
                    assert!(corrupt.starts_with(&restored.to_bytes()), "{corrupt:?}");
                }
            }
        }
    }

    #[test]
    fn test_corrupt_bytes_never_panic() {
        let mut rng = Rng(0xD1B5_4A32_D192_ED03);
        let floats = [
            vec![1.5f64; 3],
            prices(40),
            edge_values(),
            edge_values().repeat(20),
            (0..40).map(|i| 1000.0 + i as f64 / 10.0).collect(),
        ];
        fuzz_from_bytes::<f64>(
            floats
                .into_iter()
                .map(|v| Shrewd::pack(v).to_bytes())
                .collect(),
            &mut rng,
        );
        let ints = [
            vec![7i64; 3],
            (0..40).collect(),
            (0..40).map(|i| 1_000_000 + i).collect(),
            (0..200).map(|i| (i % 5) * 1_000_000_000).collect(),
            vec![i64::MIN, 0, i64::MAX],
        ];
        fuzz_from_bytes::<i64>(
            ints.into_iter()
                .map(|v| Shrewd::pack(v).to_bytes())
                .collect(),
            &mut rng,
        );
    }
}

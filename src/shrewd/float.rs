//! How a `Shrewd<f64>` stores its values: each value is turned into an `i64`, and the integers
//! are packed by the same encodings as `i64` values.

use std::mem::size_of;

use super::codec::Reader;
use super::compressors::{F64_TAG, FORMAT_VERSION, SCALE_BITS};
use super::errors::DecodeError;
use super::{Compressor, CompressorType, Inner};

/// How the `f64` values were turned into integers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scale {
    /// Each value is stored as its bit pattern, so every value, including `-0.0`, infinities
    /// and NaNs with any payload, comes back exactly.
    Bits,
}

impl Scale {
    fn to_byte(self) -> u8 {
        match self {
            Scale::Bits => SCALE_BITS,
        }
    }

    fn from_byte(byte: u8) -> Result<Self, DecodeError> {
        match byte {
            SCALE_BITS => Ok(Scale::Bits),
            other => Err(DecodeError::InvalidFloatScale(other)),
        }
    }
}

#[inline(always)]
fn from_bits(n: i64) -> f64 {
    f64::from_bits(n as u64)
}

/// What a `Shrewd<f64>` holds: the integers the values were turned into, and how.
#[derive(Debug)]
pub struct FloatRepr {
    ints: Inner,
    scale: Scale,
}

impl Compressor for FloatRepr {
    type Value = f64;

    fn pack(v: Vec<f64>) -> Self {
        // `f64` and `i64` have the same size and alignment, so `collect` reuses the input's
        // buffer: nothing is allocated, and peak memory is the same as for `i64` values.
        let ints: Vec<i64> = v.into_iter().map(|x| x.to_bits() as i64).collect();
        FloatRepr {
            ints: Inner::pack(ints),
            scale: Scale::Bits,
        }
    }

    #[inline(always)]
    fn get(&self, index: usize) -> Option<f64> {
        self.ints.get(index).map(from_bits)
    }

    fn memory_size(&self) -> usize {
        // `Inner` counts its own size; replace it with the size of the whole representation.
        self.ints.memory_size() - size_of::<Inner>() + size_of::<Self>()
    }

    #[inline]
    fn len(&self) -> usize {
        self.ints.len()
    }

    #[inline(always)]
    fn compressor_type(&self) -> CompressorType {
        self.ints.compressor_type()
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
            tag if CompressorType::from_tag(tag).is_ok() => {
                return Err(DecodeError::WrongValueType {
                    expected: "f64",
                    found: "i64",
                });
            }
            other => return Err(DecodeError::InvalidCompressorType(other)),
        }
        let scale = Scale::from_byte(reader.read_u8()?)?;
        let compressor_type = CompressorType::from_tag(reader.read_u8()?)?;
        let ints = Inner::read_contents(compressor_type, &mut reader)?;
        Ok(FloatRepr { ints, scale })
    }

    #[inline]
    fn decode_into(&self, start: usize, out: &mut [f64]) -> usize {
        match self.scale {
            Scale::Bits => self.ints.decode_map_into(start, out, from_bits),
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

    fn assert_round_trip(values: Vec<f64>, expected_type: CompressorType, label: &str) {
        let packed = Shrewd::pack(values.clone());
        assert_eq!(packed.compressor_type(), expected_type, "{label}: encoding");
        assert_reads_exactly(&packed, &values, label);
        let bytes = packed.to_bytes();
        assert_eq!(
            &bytes[..3],
            &[FORMAT_VERSION, F64_TAG, SCALE_BITS],
            "{label}: header"
        );
        let restored = Shrewd::<f64>::from_bytes(&bytes).unwrap();
        assert_eq!(
            restored.compressor_type(),
            expected_type,
            "{label}: restored encoding"
        );
        assert_reads_exactly(&restored, &values, &format!("{label} (from bytes)"));
        assert_eq!(restored.to_bytes(), bytes, "{label}: re-encoded bytes");
    }

    #[test]
    fn test_edge_values_round_trip_exactly() {
        // 19 distinct values in 19: no dictionary pays off, so they are stored at full width.
        assert_round_trip(edge_values(), CompressorType::Size, "edge values");
    }

    #[test]
    fn test_repeated_edge_values_use_a_dictionary() {
        let values = edge_values().repeat(50);
        assert_round_trip(values, CompressorType::Dictionary, "repeated edge values");
    }

    #[test]
    fn test_one_value_everywhere_is_constant() {
        for value in [
            0.0,
            -0.0,
            2.5,
            f64::NAN,
            f64::from_bits(0xFFF8_DEAD_BEEF_0001),
        ] {
            let label = format!("constant {:#x}", value.to_bits());
            assert_round_trip(vec![value; 1000], CompressorType::Constant, &label);
            let packed = Shrewd::pack(vec![value; 1000]);
            assert_eq!(
                packed.memory_size(),
                size_of::<Shrewd<f64>>(),
                "{label}: no heap"
            );
        }
    }

    #[test]
    fn test_signed_zeros_are_different_values() {
        // `0.0 == -0.0`, but their bits differ, so they are not one constant.
        let values: Vec<f64> = [0.0, -0.0].repeat(500);
        assert_round_trip(values, CompressorType::Dictionary, "signed zeros");
    }

    #[test]
    fn test_few_distinct_values_use_a_dictionary() {
        let rates = [0.05, 0.075, 0.1, 0.125, 0.2];
        let values: Vec<f64> = (0..10_000).map(|i| rates[i * 7 % rates.len()]).collect();
        let packed = Shrewd::pack(values.clone());
        assert_eq!(packed.compressor_type(), CompressorType::Dictionary);
        // 1 byte per value, plus the table: an eighth of a Vec<f64>.
        assert!(packed.memory_size() < values.len() + 200);
        assert_round_trip(values, CompressorType::Dictionary, "rates");
    }

    #[test]
    fn test_random_values_are_stored_at_full_width() {
        use rand::RngExt;
        let mut rng = rand::rng();
        let values: Vec<f64> = (0..5_000)
            .map(|_| rng.random::<f64>() * 1e6 - 5e5)
            .collect();
        let packed = Shrewd::pack(values.clone());
        assert_eq!(
            packed.memory_size(),
            values.len() * 8 + size_of::<Shrewd<f64>>()
        );
        assert_round_trip(values, CompressorType::Size, "random");
    }

    #[test]
    fn test_f64_takes_no_more_memory_than_i64() {
        // The scale fits in spare bits of the encoding enum, so it costs nothing.
        assert_eq!(size_of::<Shrewd<f64>>(), size_of::<Shrewd<i64>>());
    }

    #[test]
    fn test_shrewd_is_send_and_sync_in_generic_code() {
        fn assert_send_sync<T: Send + Sync>() {}
        fn generic<T: crate::Element>() {
            assert_send_sync::<Shrewd<T>>();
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
        // Three times 1.5: version 1, the f64 marker, the bit-pattern scale, then a Constant
        // encoding (4) of the bits: the count and the value.
        let mut expected = vec![1, 5, 0xFF, 4];
        expected.extend_from_slice(&3u64.to_le_bytes());
        expected.extend_from_slice(&1.5f64.to_bits().to_le_bytes());
        assert_eq!(Shrewd::pack(vec![1.5f64; 3]).to_bytes(), expected);
        let restored = Shrewd::<f64>::from_bytes(&expected).unwrap();
        assert_eq!(restored.iter().collect::<Vec<_>>(), [1.5; 3]);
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
            Some(DecodeError::InvalidCompressorType(9))
        );

        let mut unknown_scale = bytes.clone();
        unknown_scale[2] = 7;
        assert_eq!(
            Shrewd::<f64>::from_bytes(&unknown_scale).err(),
            Some(DecodeError::InvalidFloatScale(7))
        );

        let mut unknown_encoding = bytes;
        unknown_encoding[3] = 9;
        assert_eq!(
            Shrewd::<f64>::from_bytes(&unknown_encoding).err(),
            Some(DecodeError::InvalidCompressorType(9))
        );
    }

    #[test]
    fn test_truncated_bytes_are_eof() {
        for values in [
            vec![1.5f64; 3],
            edge_values(),
            edge_values().repeat(20),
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
        for values in [vec![1.5f64; 3], edge_values(), edge_values().repeat(20)] {
            let bytes = Shrewd::pack(values).to_bytes();
            assert_eq!(bytes.len(), bytes.capacity());
        }
    }

    #[test]
    fn test_iterator_skips_without_decoding() {
        let values: Vec<f64> = (0..1000).map(|i| i as f64 * 0.5).collect();
        let packed = Shrewd::pack(values.clone());
        assert_eq!(packed.iter().nth(777), Some(values[777]));
        assert_eq!(packed.iter().last(), Some(values[999]));
        assert_eq!(packed.iter().skip(10).len(), 990);
        assert_eq!(packed.iter().sum::<f64>(), values.iter().sum::<f64>());
    }
}

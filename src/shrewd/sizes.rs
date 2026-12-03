use std::mem::size_of;

use super::errors::DecodeError;

pub(crate) const SIZE_I8: u8 = size_of::<i8>() as u8;
pub(crate) const SIZE_I16: u8 = size_of::<i16>() as u8;
pub(crate) const SIZE_I32: u8 = size_of::<i32>() as u8;
pub(crate) const SIZE_I64: u8 = size_of::<i64>() as u8;

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Copy, Clone)]
#[repr(u8)]
pub(crate) enum DataSize {
    I8 = SIZE_I8,
    I16 = SIZE_I16,
    I32 = SIZE_I32,
    I64 = SIZE_I64,
}

impl DataSize {
    pub(crate) fn calculate(value: i64) -> DataSize {
        if value >= i8::MIN as i64 && value <= i8::MAX as i64 {
            DataSize::I8
        } else if value >= i16::MIN as i64 && value <= i16::MAX as i64 {
            DataSize::I16
        } else if value >= i32::MIN as i64 && value <= i32::MAX as i64 {
            DataSize::I32
        } else {
            DataSize::I64
        }
    }

    #[inline(always)]
    pub(crate) fn shift_factor(self) -> usize {
        match self {
            DataSize::I8 => 0,
            DataSize::I16 => 1,
            DataSize::I32 => 2,
            DataSize::I64 => 3,
        }
    }
}

impl TryFrom<u8> for DataSize {
    type Error = DecodeError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            SIZE_I8 => Ok(DataSize::I8),
            SIZE_I16 => Ok(DataSize::I16),
            SIZE_I32 => Ok(DataSize::I32),
            SIZE_I64 => Ok(DataSize::I64),
            other => Err(DecodeError::InvalidDataSize(other)),
        }
    }
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Copy, Clone)]
#[repr(u8)]
pub(crate) enum IndexSize {
    U8 = SIZE_I8,
    U16 = SIZE_I16,
    U32 = SIZE_I32,
    U64 = SIZE_I64,
}

impl IndexSize {
    pub(crate) fn calculate(value: usize) -> IndexSize {
        if value <= u8::MAX as usize {
            IndexSize::U8
        } else if value <= u16::MAX as usize {
            IndexSize::U16
        } else if value <= u32::MAX as usize {
            IndexSize::U32
        } else {
            IndexSize::U64
        }
    }

    #[inline(always)]
    pub(crate) fn shift_factor(self) -> usize {
        match self {
            IndexSize::U8 => 0,
            IndexSize::U16 => 1,
            IndexSize::U32 => 2,
            IndexSize::U64 => 3,
        }
    }
}

impl TryFrom<u8> for IndexSize {
    type Error = DecodeError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            SIZE_I8 => Ok(IndexSize::U8),
            SIZE_I16 => Ok(IndexSize::U16),
            SIZE_I32 => Ok(IndexSize::U32),
            SIZE_I64 => Ok(IndexSize::U64),
            other => Err(DecodeError::InvalidDataSize(other)),
        }
    }
}

pub(crate) struct HyperLogLog {
    registers: Vec<u8>,
    precision: u32, // bits used to select register; m = 2^precision registers
}

impl HyperLogLog {
    pub(crate) fn new(precision: u32) -> Self {
        HyperLogLog {
            registers: vec![0u8; 1 << precision],
            precision,
        }
    }

    #[inline]
    pub(crate) fn insert(&mut self, value: i64) {
        let hash = splitmix64(value as u64);
        let idx = (hash & ((1 << self.precision) - 1)) as usize;
        let rest = hash >> self.precision;
        let rank = (rest.trailing_zeros() + 1) as u8;
        if rank > self.registers[idx] {
            self.registers[idx] = rank;
        }
    }

    pub(crate) fn estimate(&self) -> usize {
        let m = self.registers.len() as f64;
        let alpha = 0.7213 / (1.0 + 1.079 / m);
        // One pass for both sums. 2^-r is built from its exponent bits instead of with `powi`;
        // r is at most 65, so the exponent never leaves the normal range.
        let (sum, zeros) = self
            .registers
            .iter()
            .fold((0f64, 0usize), |(sum, zeros), &r| {
                (
                    sum + f64::from_bits((1023 - u64::from(r)) << 52),
                    zeros + usize::from(r == 0),
                )
            });
        let raw = alpha * m * m / sum;

        // Small-range correction (linear counting) — matters when cardinality << m
        let final_est = if raw <= 2.5 * m {
            if zeros != 0 {
                m * (m / zeros as f64).ln()
            } else {
                raw
            }
        } else {
            raw
        };
        (final_est.round() as usize).max(1)
    }
}

// splitmix64 finalizer — cheap, well-distributed, no external dependency
#[inline]
pub(crate) fn splitmix64(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E3779B97F4A7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
    z ^ (z >> 31)
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn test_calculate_data_size() {
        assert_eq!(DataSize::calculate(0), DataSize::I8);
        assert_eq!(DataSize::calculate(-100), DataSize::I8);
        assert_eq!(DataSize::calculate(100), DataSize::I8);
        assert_eq!(DataSize::calculate(i8::MIN as i64), DataSize::I8);
        assert_eq!(DataSize::calculate(i8::MAX as i64), DataSize::I8);

        assert_eq!(DataSize::calculate(-500), DataSize::I16);
        assert_eq!(DataSize::calculate(500), DataSize::I16);
        assert_eq!(DataSize::calculate(i16::MIN as i64), DataSize::I16);
        assert_eq!(DataSize::calculate(i16::MAX as i64), DataSize::I16);

        assert_eq!(DataSize::calculate(5000000), DataSize::I32);
        assert_eq!(DataSize::calculate(-5000000), DataSize::I32);
        assert_eq!(DataSize::calculate(i32::MIN as i64), DataSize::I32);
        assert_eq!(DataSize::calculate(i32::MAX as i64), DataSize::I32);

        assert_eq!(DataSize::calculate(5000000000), DataSize::I64);
        assert_eq!(DataSize::calculate(-5000000000), DataSize::I64);
        assert_eq!(DataSize::calculate(i64::MIN), DataSize::I64);
        assert_eq!(DataSize::calculate(i64::MAX), DataSize::I64);
    }

    #[test]
    fn test_hyperloglog_estimate() {
        // Exact while the counts are small (linear counting), within a few percent after that.
        for (distinct, tolerance) in [
            (1, 0),
            (10, 0),
            (1_000, 20),
            (100_000, 4_000),
            (1_000_000, 40_000),
        ] {
            let mut hll = HyperLogLog::new(12);
            for value in 0..distinct {
                hll.insert(value as i64 * 7_919);
                hll.insert(value as i64 * 7_919); // repeats must not count
            }
            let estimate = hll.estimate();
            assert!(
                estimate.abs_diff(distinct) <= tolerance,
                "{distinct} distinct, estimated {estimate}"
            );
        }
        assert_eq!(
            HyperLogLog::new(12).estimate(),
            1,
            "an empty sketch reports at least 1"
        );
    }
}

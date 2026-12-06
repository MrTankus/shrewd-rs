use super::codec::Reader;
use super::errors::DecodeError;
use super::lookup::{MAX_VALUES, ValueIndex};
use super::sizes::{DataSize, HyperLogLog, IndexSize};
use super::{
    Compressor, CompressorType, ConstantCompressor, DictionaryCompressor, IntCompressor,
    OffsetCompressor, SizeCompressor,
};
use std::cmp::max;
use std::mem::{size_of, size_of_val};

/// Written as the first byte of every encoding. Change it whenever the byte layout changes, so
/// that bytes in an older or newer layout are rejected instead of misread.
pub(crate) const FORMAT_VERSION: u8 = 1;

const HEADER_SIZE: usize = 2;
const LEN_SIZE: usize = size_of::<u64>();

fn write_header(out: &mut Vec<u8>, compressor_type: CompressorType) {
    out.push(FORMAT_VERSION);
    out.push(compressor_type as u8);
}

/// Lengths are always written as 8 bytes, so the layout is the same on 32-bit and 64-bit systems.
fn write_len(out: &mut Vec<u8>, len: usize) {
    out.extend_from_slice(&(len as u64).to_le_bytes());
}

/// The encoding byte that marks `f64` values. It is followed by the scale byte, then the
/// encoding byte and contents of the integers the values were turned into. It is not a
/// [`CompressorType`], so readers older than `f64` support reject it as an unknown encoding.
pub(crate) const F64_TAG: u8 = 5;

/// Scale byte for `f64` values stored as their bit patterns.
pub(crate) const SCALE_BITS: u8 = 0xFF;

fn read_version(reader: &mut Reader) -> Result<(), DecodeError> {
    match reader.read_u8()? {
        FORMAT_VERSION => Ok(()),
        other => Err(DecodeError::UnsupportedVersion(other)),
    }
}

fn read_header(reader: &mut Reader) -> Result<CompressorType, DecodeError> {
    read_version(reader)?;
    match reader.read_u8()? {
        F64_TAG => Err(DecodeError::WrongValueType {
            expected: "i64",
            found: "f64",
        }),
        tag => CompressorType::from_tag(tag),
    }
}

fn expect_header(reader: &mut Reader, expected: CompressorType) -> Result<(), DecodeError> {
    match read_header(reader)? as u8 {
        tag if tag == expected as u8 => Ok(()),
        other => Err(DecodeError::InvalidCompressorType(other)),
    }
}

/// What each of the four encodings provides besides [`Compressor`]: its contents in the byte
/// format without the header, so the header is written in one place, and a decode loop that
/// turns each value into the caller's type as it writes it.
pub(crate) trait Encoding: Sized {
    const TYPE: CompressorType;

    /// The number of bytes `write_contents` writes.
    fn contents_len(&self) -> usize;
    fn write_contents(&self, out: &mut Vec<u8>);
    fn read_contents(reader: &mut Reader<'_>) -> Result<Self, DecodeError>;

    /// Decodes like [`Compressor::decode_into`], passing every value through `f`. For `i64`,
    /// `f` is the identity and compiles to the plain loop.
    fn decode_map_into<T: Copy>(&self, start: usize, out: &mut [T], f: impl Fn(i64) -> T) -> usize;
}

/// The bytes of one encoding on its own: the header, then its contents.
fn encode_alone<E: Encoding>(encoding: &E) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_SIZE + encoding.contents_len());
    write_header(&mut out, E::TYPE);
    encoding.write_contents(&mut out);
    out
}

fn decode_alone<E: Encoding>(data: &[u8]) -> Result<E, DecodeError> {
    let mut reader = Reader::new(data);
    expect_header(&mut reader, E::TYPE)?;
    E::read_contents(&mut reader)
}

impl IntCompressor {
    /// The number of bytes `write_tagged` writes.
    pub(crate) fn tagged_len(&self) -> usize {
        size_of::<u8>()
            + match self {
                IntCompressor::Size(c) => c.contents_len(),
                IntCompressor::Offset(c) => c.contents_len(),
                IntCompressor::Dictionary(c) => c.contents_len(),
                IntCompressor::Constant(c) => c.contents_len(),
            }
    }

    /// Writes the encoding byte, then the encoding's contents.
    pub(crate) fn write_tagged(&self, out: &mut Vec<u8>) {
        out.push(self.compressor_type() as u8);
        match self {
            IntCompressor::Size(c) => c.write_contents(out),
            IntCompressor::Offset(c) => c.write_contents(out),
            IntCompressor::Dictionary(c) => c.write_contents(out),
            IntCompressor::Constant(c) => c.write_contents(out),
        }
    }

    /// Reads the contents of an encoding of type `compressor_type`.
    pub(crate) fn read_contents(
        compressor_type: CompressorType,
        reader: &mut Reader<'_>,
    ) -> Result<Self, DecodeError> {
        match compressor_type {
            CompressorType::Size => SizeCompressor::read_contents(reader).map(IntCompressor::Size),
            CompressorType::Offset => {
                OffsetCompressor::read_contents(reader).map(IntCompressor::Offset)
            }
            CompressorType::Dictionary => {
                DictionaryCompressor::read_contents(reader).map(IntCompressor::Dictionary)
            }
            CompressorType::Constant => {
                ConstantCompressor::read_contents(reader).map(IntCompressor::Constant)
            }
        }
    }

    /// Decodes like `decode_into`, passing every value through `f`.
    #[inline]
    pub(crate) fn decode_map_into<T: Copy>(
        &self,
        start: usize,
        out: &mut [T],
        f: impl Fn(i64) -> T,
    ) -> usize {
        match self {
            IntCompressor::Size(c) => c.decode_map_into(start, out, f),
            IntCompressor::Offset(c) => c.decode_map_into(start, out, f),
            IntCompressor::Dictionary(c) => c.decode_map_into(start, out, f),
            IntCompressor::Constant(c) => c.decode_map_into(start, out, f),
        }
    }
}

// Chooses the encoding for `i64` values, and forwards every operation to the one it holds.
impl Compressor for IntCompressor {
    type Value = i64;

    fn pack(mut v: Vec<i64>) -> Self {
        if v.is_empty() {
            return IntCompressor::Size(SizeCompressor::pack(v));
        }

        // Pass 1: the minimum and maximum. Written without branches so that it vectorizes.
        let (min_val, max_val) = v
            .iter()
            .fold((i64::MAX, i64::MIN), |(lo, hi), &x| (lo.min(x), hi.max(x)));

        if min_val == max_val {
            return IntCompressor::Constant(ConstantCompressor::_compress(min_val, v.len()));
        }

        let size_width = max(DataSize::calculate(min_val), DataSize::calculate(max_val));
        let (center, offset_width) = OffsetCompressor::midpoint_and_width(min_val, max_val);
        // An Offset value is never wider than a Size value, so this is the smaller of the two.
        let plain_bytes = v.len() * offset_width as usize;

        // Only when a dictionary could be smaller: estimate the distinct count (for values wider
        // than 2 bytes), then give every value its index, stopping once there are too many.
        if let Some(max_distinct) = DictionaryCompressor::max_useful_distinct(v.len(), offset_width)
            && let Some(expected) =
                DictionaryCompressor::expected_distinct(&v, offset_width, max_distinct)
            && let Some(lookup) =
                DictionaryCompressor::replace_with_indices(&mut v, max_distinct, expected)
        {
            let index_size = IndexSize::calculate(lookup.len() - 1);
            let dictionary_bytes = v.len() * index_size as usize + lookup.len() * size_of::<i64>();
            if dictionary_bytes < plain_bytes {
                return IntCompressor::Dictionary(DictionaryCompressor::from_indices(
                    v, lookup, index_size,
                ));
            }
            DictionaryCompressor::restore_values(&mut v, &lookup);
        }

        if offset_width < size_width {
            IntCompressor::Offset(OffsetCompressor::_compress(v, center, offset_width))
        } else {
            IntCompressor::Size(SizeCompressor::_compress(v, size_width))
        }
    }

    #[inline(always)]
    fn get(&self, index: usize) -> Option<i64> {
        match self {
            IntCompressor::Size(c) => c.get(index),
            IntCompressor::Offset(c) => c.get(index),
            IntCompressor::Dictionary(c) => c.get(index),
            IntCompressor::Constant(c) => c.get(index),
        }
    }

    #[inline]
    fn memory_size(&self) -> usize {
        // Includes the small stack-overhead variant size of the tracking enum container itself
        match self {
            IntCompressor::Size(c) => c.memory_size() - size_of_val(c) + size_of_val(self),
            IntCompressor::Offset(c) => c.memory_size() - size_of_val(c) + size_of_val(self),
            IntCompressor::Dictionary(c) => c.memory_size() - size_of_val(c) + size_of_val(self),
            IntCompressor::Constant(c) => c.memory_size() - size_of_val(c) + size_of_val(self),
        }
    }

    #[inline]
    fn len(&self) -> usize {
        match self {
            IntCompressor::Size(c) => c.len(),
            IntCompressor::Offset(c) => c.len(),
            IntCompressor::Dictionary(c) => c.len(),
            IntCompressor::Constant(c) => c.len(),
        }
    }

    #[inline(always)]
    fn compressor_type(&self) -> CompressorType {
        match self {
            IntCompressor::Size(c) => c.compressor_type(),
            IntCompressor::Offset(c) => c.compressor_type(),
            IntCompressor::Dictionary(c) => c.compressor_type(),
            IntCompressor::Constant(c) => c.compressor_type(),
        }
    }

    fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(size_of::<u8>() + self.tagged_len());
        out.push(FORMAT_VERSION);
        self.write_tagged(&mut out);
        out
    }

    fn from_bytes(data: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(data);
        let compressor_type = read_header(&mut reader)?;
        Self::read_contents(compressor_type, &mut reader)
    }

    fn decode_into(&self, start: usize, out: &mut [i64]) -> usize {
        self.decode_map_into(start, out, |n| n)
    }
}

impl SizeCompressor {
    pub(crate) fn _compress(v: Vec<i64>, data_size: DataSize) -> Self {
        SizeCompressor {
            data: narrow(&v, data_size, 0),
            data_size,
        }
    }
}

/// Stores `value - center` for every value, `width` bytes each, little-endian.
///
/// The buffer is allocated at its final size and filled through `zip`, so the loop has no
/// capacity or bounds checks and vectorizes.
fn narrow(v: &[i64], width: DataSize, center: i64) -> Vec<u8> {
    // Truncating to the width keeps the same low bits whether the subtraction wraps at 64 bits
    // or at the original width, so plain i64 arithmetic is enough.
    let mut data = vec![0u8; v.len() * width as usize];
    match width {
        DataSize::I8 => {
            for (out, &value) in data.iter_mut().zip(v) {
                *out = value.wrapping_sub(center) as u8;
            }
        }
        DataSize::I16 => {
            for (out, &value) in data.as_chunks_mut::<2>().0.iter_mut().zip(v) {
                *out = (value.wrapping_sub(center) as i16).to_le_bytes();
            }
        }
        DataSize::I32 => {
            for (out, &value) in data.as_chunks_mut::<4>().0.iter_mut().zip(v) {
                *out = (value.wrapping_sub(center) as i32).to_le_bytes();
            }
        }
        DataSize::I64 => {
            for (out, &value) in data.as_chunks_mut::<8>().0.iter_mut().zip(v) {
                *out = value.wrapping_sub(center).to_le_bytes();
            }
        }
    }
    data
}

/// Reads the signed value at `index` from values stored `width` bytes each, or `None` if
/// `index` is past the end.
///
/// Indexing the fixed-size chunks makes one bounds check, which also serves as the length check.
#[inline(always)]
fn read_value(data: &[u8], width: DataSize, index: usize) -> Option<i64> {
    Some(match width {
        DataSize::I8 => i64::from(*data.get(index)? as i8),
        DataSize::I16 => i64::from(i16::from_le_bytes(*data.as_chunks::<2>().0.get(index)?)),
        DataSize::I32 => i64::from(i32::from_le_bytes(*data.as_chunks::<4>().0.get(index)?)),
        DataSize::I64 => i64::from_le_bytes(*data.as_chunks::<8>().0.get(index)?),
    })
}

impl Compressor for SizeCompressor {
    type Value = i64;

    fn pack(v: Vec<i64>) -> Self {
        let mut size = DataSize::I8;
        for &value in v.iter() {
            let value_data_size = DataSize::calculate(value);
            if value_data_size > size {
                size = value_data_size;
                if size == DataSize::I64 {
                    break; // No need to check the rest; it's already forced to max size
                }
            }
        }

        Self::_compress(v, size)
    }

    fn get(&self, index: usize) -> Option<i64> {
        read_value(&self.data, self.data_size, index)
    }

    fn memory_size(&self) -> usize {
        self.data.len() + size_of_val(self)
    }

    #[inline]
    fn len(&self) -> usize {
        self.data.len() >> self.data_size.shift_factor()
    }

    #[inline(always)]
    fn compressor_type(&self) -> CompressorType {
        CompressorType::Size
    }

    fn to_bytes(&self) -> Vec<u8> {
        encode_alone(self)
    }

    fn from_bytes(data: &[u8]) -> Result<Self, DecodeError> {
        decode_alone(data)
    }

    fn decode_into(&self, start: usize, out: &mut [i64]) -> usize {
        self.decode_map_into(start, out, |n| n)
    }
}

impl Encoding for SizeCompressor {
    const TYPE: CompressorType = CompressorType::Size;

    fn contents_len(&self) -> usize {
        size_of::<u8>() + LEN_SIZE + self.data.len()
    }

    fn write_contents(&self, out: &mut Vec<u8>) {
        out.push(self.data_size as u8);
        write_len(out, self.len());
        out.extend_from_slice(&self.data);
    }

    fn read_contents(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let data_size: DataSize = reader.read_u8()?.try_into()?;
        let length = reader.read_len()?;
        let data = reader.read_packed(length, data_size as usize)?.to_vec();
        Ok(Self { data_size, data })
    }

    #[inline]
    fn decode_map_into<T: Copy>(&self, start: usize, out: &mut [T], f: impl Fn(i64) -> T) -> usize {
        let n = out.len().min(self.len().saturating_sub(start));
        if n == 0 {
            return 0;
        }
        let w = self.data_size as usize;
        let bytes = &self.data[start * w..(start + n) * w];
        match self.data_size {
            DataSize::I8 => {
                for (o, val) in out[..n].iter_mut().zip(bytes) {
                    *o = f(*val as i8 as i64);
                }
                bytes.len()
            }
            DataSize::I16 => {
                let (src, _) = bytes.as_chunks::<2>();
                for (o, val) in out[..n].iter_mut().zip(src) {
                    *o = f(i16::from_le_bytes(*val) as i64);
                }
                src.len()
            }
            DataSize::I32 => {
                let (src, _) = bytes.as_chunks::<4>();
                for (o, val) in out[..n].iter_mut().zip(src) {
                    *o = f(i32::from_le_bytes(*val) as i64);
                }
                src.len()
            }
            DataSize::I64 => {
                let (src, _) = bytes.as_chunks::<8>();
                for (o, val) in out[..n].iter_mut().zip(src) {
                    *o = f(i64::from_le_bytes(*val));
                }
                src.len()
            }
        }
    }
}

impl OffsetCompressor {
    pub(crate) fn midpoint_and_width(min_val: i64, max_val: i64) -> (i64, DataSize) {
        let mid = ((min_val as i128 + max_val as i128 + 1) >> 1) as i64;
        let range = (max_val as i128 - min_val as i128) as u64;
        let width = if range <= u8::MAX as u64 {
            DataSize::I8
        } else if range <= u16::MAX as u64 {
            DataSize::I16
        } else if range <= u32::MAX as u64 {
            DataSize::I32
        } else {
            DataSize::I64
        };
        (mid, width)
    }

    pub(crate) fn _compress(v: Vec<i64>, center: i64, max_delta_from_center: DataSize) -> Self {
        OffsetCompressor {
            data: narrow(&v, max_delta_from_center, center),
            data_size: max_delta_from_center,
            center,
        }
    }
}

impl Compressor for OffsetCompressor {
    type Value = i64;

    fn pack(v: Vec<i64>) -> Self {
        if v.is_empty() {
            return OffsetCompressor {
                data: vec![],
                data_size: DataSize::I8,
                center: 0,
            };
        }
        let mut min_val = i64::MAX;
        let mut max_val = i64::MIN;
        for &value in v.iter() {
            min_val = min_val.min(value);
            max_val = max_val.max(value);
        }
        let (center, size) = Self::midpoint_and_width(min_val, max_val);
        Self::_compress(v, center, size)
    }

    fn get(&self, index: usize) -> Option<i64> {
        // The center is the midpoint of min and max, so delta + center is exactly the original
        // value; no wrapping at the original width is needed.
        read_value(&self.data, self.data_size, index).map(|delta| delta.wrapping_add(self.center))
    }

    fn memory_size(&self) -> usize {
        // size of vec data + vec pointer + size enum + center
        self.data.len() + size_of_val(self)
    }

    #[inline]
    fn len(&self) -> usize {
        self.data.len() >> self.data_size.shift_factor()
    }

    #[inline(always)]
    fn compressor_type(&self) -> CompressorType {
        CompressorType::Offset
    }

    fn to_bytes(&self) -> Vec<u8> {
        encode_alone(self)
    }

    fn from_bytes(data: &[u8]) -> Result<Self, DecodeError> {
        decode_alone(data)
    }

    fn decode_into(&self, start: usize, out: &mut [i64]) -> usize {
        self.decode_map_into(start, out, |n| n)
    }
}

impl Encoding for OffsetCompressor {
    const TYPE: CompressorType = CompressorType::Offset;

    fn contents_len(&self) -> usize {
        size_of::<u8>() + LEN_SIZE + DataSize::I64 as usize + self.data.len()
    }

    fn write_contents(&self, out: &mut Vec<u8>) {
        out.push(self.data_size as u8);
        write_len(out, self.len());
        out.extend_from_slice(&self.center.to_le_bytes());
        out.extend_from_slice(&self.data);
    }

    fn read_contents(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let data_size: DataSize = reader.read_u8()?.try_into()?;
        let length = reader.read_len()?;
        let center = reader.read_i64()?;
        let data = reader.read_packed(length, data_size as usize)?.to_vec();
        Ok(Self {
            data_size,
            center,
            data,
        })
    }

    #[inline]
    fn decode_map_into<T: Copy>(&self, start: usize, out: &mut [T], f: impl Fn(i64) -> T) -> usize {
        let n = out.len().min(self.len().saturating_sub(start));
        if n == 0 {
            return 0;
        }
        let w = self.data_size as usize;
        let bytes = &self.data[start * w..(start + n) * w];
        match self.data_size {
            DataSize::I8 => {
                for (o, val) in out[..n].iter_mut().zip(bytes) {
                    *o = f((*val as i8 as i64).wrapping_add(self.center));
                }
            }
            DataSize::I16 => {
                let (src, _) = bytes.as_chunks::<2>();
                for (o, val) in out[..n].iter_mut().zip(src) {
                    *o = f((i16::from_le_bytes(*val) as i64).wrapping_add(self.center));
                }
            }
            DataSize::I32 => {
                let (src, _) = bytes.as_chunks::<4>();
                for (o, val) in out[..n].iter_mut().zip(src) {
                    *o = f((i32::from_le_bytes(*val) as i64).wrapping_add(self.center));
                }
            }
            DataSize::I64 => {
                let (src, _) = bytes.as_chunks::<8>();
                for (o, val) in out[..n].iter_mut().zip(src) {
                    *o = f(i64::from_le_bytes(*val).wrapping_add(self.center));
                }
            }
        }
        n
    }
}

impl DictionaryCompressor {
    /// The most distinct values with which a dictionary could still be smaller than storing
    /// `len` values at `offset_width` bytes each, or `None` if no dictionary can be.
    ///
    /// A dictionary is only used when fewer than half of the values are distinct, because
    /// reading through the table is slower than reading a value directly.
    fn max_useful_distinct(len: usize, offset_width: DataSize) -> Option<usize> {
        // The index must be narrower than the offset width: with an equal width, the table alone
        // makes the dictionary larger. An index is at least 1 byte, so 1-byte values never qualify.
        let by_index_width = match offset_width {
            DataSize::I8 => return None,
            DataSize::I16 => 1 << 8,
            DataSize::I32 => 1 << 16,
            // A `ValueIndex` numbers at most `MAX_VALUES` values.
            DataSize::I64 => MAX_VALUES,
        };
        // The table costs 8 bytes per value and must fit in the bytes that the 1-byte-or-wider
        // indices save: distinct * 8 < len * (offset_width - 1).
        let by_table_size =
            (len * (offset_width as usize - 1)).saturating_sub(1) / size_of::<i64>();
        let by_uniqueness = (len / 2).saturating_sub(1);
        Some(by_index_width.min(by_table_size).min(by_uniqueness)).filter(|&n| n > 0)
    }

    /// About how many distinct values `v` has, or `None` if it clearly has more than
    /// `max_distinct`. The result sizes the hash table that `replace_with_indices` starts with.
    ///
    /// With narrow values, the limit is at most 256 and `replace_with_indices` reaches it
    /// quickly, so no estimate is made. With wider values, an estimate avoids building a large
    /// hash table for data that cannot use a dictionary.
    fn expected_distinct(v: &[i64], offset_width: DataSize, max_distinct: usize) -> Option<usize> {
        if offset_width <= DataSize::I16 {
            return Some(max_distinct);
        }
        let mut hll = HyperLogLog::new(12);
        for &value in v {
            hll.insert(value);
        }
        let estimate = hll.estimate();
        // With 4,096 registers the estimate is usually within 2%. Leave room so that data just
        // under the limit is still counted exactly, and so the table rarely has to grow.
        (estimate <= max_distinct + max_distinct / 8)
            .then(|| (estimate + estimate / 16).min(max_distinct))
    }

    /// Replaces every value in `v` with its index in the returned table, in order of first
    /// appearance. If `v` has more than `max_distinct` distinct values, puts the values back and
    /// returns `None`. `max_distinct` is capped at `MAX_VALUES`.
    /// The table starts with room for `expected` values and grows if there are more, but never
    /// for the value that goes over `max_distinct`: that value is rejected before any growth.
    // Kept out of `pack`: inlined there, the hot loop is compiled with more registers spilled
    // and a worse layout, and `pack` was 2-12% slower on the Dictionary and ManyDistinct
    // benchmarks than with this function called once on its own (measured on arm64).
    #[inline(never)]
    fn replace_with_indices(
        v: &mut [i64],
        max_distinct: usize,
        expected: usize,
    ) -> Option<ValueIndex> {
        let mut lookup = ValueIndex::with_capacity(expected, max_distinct);
        for i in 0..v.len() {
            match lookup.insert(v[i]) {
                Some(index) => v[i] = i64::from(index),
                None => {
                    Self::restore_values(&mut v[..i], &lookup);
                    return None;
                }
            }
        }
        Some(lookup)
    }

    /// Undoes `replace_with_indices`: replaces each index in `indices` with its value.
    fn restore_values(indices: &mut [i64], lookup: &ValueIndex) {
        let values = lookup.values();
        for slot in indices {
            *slot = values[*slot as usize];
        }
    }

    /// Builds the encoding from the output of `replace_with_indices`.
    fn from_indices(indices: Vec<i64>, lookup: ValueIndex, index_size: IndexSize) -> Self {
        let mut data = vec![0u8; indices.len() * index_size as usize];
        match index_size {
            IndexSize::U8 => {
                for (out, &index) in data.iter_mut().zip(&indices) {
                    *out = index as u8;
                }
            }
            IndexSize::U16 => {
                for (out, &index) in data.as_chunks_mut::<2>().0.iter_mut().zip(&indices) {
                    *out = (index as u16).to_le_bytes();
                }
            }
            IndexSize::U32 => {
                for (out, &index) in data.as_chunks_mut::<4>().0.iter_mut().zip(&indices) {
                    *out = (index as u32).to_le_bytes();
                }
            }
            // Indices are below `MAX_VALUES`, so a 4-byte index always fits.
            IndexSize::U64 => unreachable!("a ValueIndex never holds more than MAX_VALUES values"),
        }
        // Free the input before `into_values` may reallocate the table.
        drop(indices);
        DictionaryCompressor {
            data,
            unique_values: lookup.into_values(),
            index_size,
        }
    }

    /// The largest index in `indices`, or `None` if there are no indices.
    fn largest_index(indices: &[u8], index_size: IndexSize) -> Option<u64> {
        match index_size {
            IndexSize::U8 => indices.iter().copied().max().map(u64::from),
            IndexSize::U16 => indices
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&c| u16::from_le_bytes(c))
                .max()
                .map(u64::from),
            IndexSize::U32 => indices
                .as_chunks::<4>()
                .0
                .iter()
                .map(|&c| u32::from_le_bytes(c))
                .max()
                .map(u64::from),
            IndexSize::U64 => indices
                .as_chunks::<8>()
                .0
                .iter()
                .map(|&c| u64::from_le_bytes(c))
                .max(),
        }
    }

    /// Builds a dictionary whatever its size. Returns `v` unchanged if it has more than
    /// `MAX_VALUES` distinct values.
    pub(crate) fn _compress(mut v: Vec<i64>) -> Result<Self, Vec<i64>> {
        match Self::replace_with_indices(&mut v, MAX_VALUES, 0) {
            Some(lookup) => {
                let index_size = IndexSize::calculate(lookup.len().saturating_sub(1));
                Ok(Self::from_indices(v, lookup, index_size))
            }
            None => Err(v),
        }
    }
}

impl Compressor for DictionaryCompressor {
    type Value = i64;

    fn pack(v: Vec<i64>) -> Self {
        match Self::_compress(v) {
            Ok(dictionary) => dictionary,
            Err(_) => panic!("a Dictionary encoding holds at most {MAX_VALUES} distinct values"),
        }
    }

    fn get(&self, index: usize) -> Option<i64> {
        let dict_index = match self.index_size {
            IndexSize::U8 => u64::from(*self.data.get(index)?),
            IndexSize::U16 => u64::from(u16::from_le_bytes(
                *self.data.as_chunks::<2>().0.get(index)?,
            )),
            IndexSize::U32 => u64::from(u32::from_le_bytes(
                *self.data.as_chunks::<4>().0.get(index)?,
            )),
            IndexSize::U64 => u64::from_le_bytes(*self.data.as_chunks::<8>().0.get(index)?),
        };
        Some(self.unique_values[dict_index as usize])
    }

    fn memory_size(&self) -> usize {
        self.data.len() + (self.unique_values.len() * DataSize::I64 as usize) + size_of_val(self)
    }

    #[inline]
    fn len(&self) -> usize {
        self.data.len() >> self.index_size.shift_factor()
    }

    #[inline(always)]
    fn compressor_type(&self) -> CompressorType {
        CompressorType::Dictionary
    }

    fn to_bytes(&self) -> Vec<u8> {
        encode_alone(self)
    }

    fn from_bytes(data: &[u8]) -> Result<Self, DecodeError> {
        decode_alone(data)
    }

    fn decode_into(&self, start: usize, out: &mut [i64]) -> usize {
        self.decode_map_into(start, out, |n| n)
    }
}

impl Encoding for DictionaryCompressor {
    const TYPE: CompressorType = CompressorType::Dictionary;

    fn contents_len(&self) -> usize {
        size_of::<u8>()
            + LEN_SIZE
            + (self.unique_values.len() * DataSize::I64 as usize)
            + LEN_SIZE
            + self.data.len()
    }

    fn write_contents(&self, out: &mut Vec<u8>) {
        out.push(self.index_size as u8);
        write_len(out, self.unique_values.len());
        for &unique_value in &self.unique_values {
            out.extend_from_slice(&unique_value.to_le_bytes());
        }
        write_len(out, self.len());
        out.extend_from_slice(&self.data);
    }

    fn read_contents(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let index_size: IndexSize = reader.read_u8()?.try_into()?;
        let unique_values_length = reader.read_len()?;
        let unique_values: Vec<i64> = reader
            .read_packed(unique_values_length, DataSize::I64 as usize)?
            .as_chunks::<{ DataSize::I64 as usize }>()
            .0
            .iter()
            .map(|&chunk| i64::from_le_bytes(chunk))
            .collect();
        let element_count = reader.read_len()?;
        let indices = reader.read_packed(element_count, index_size as usize)?;
        // `get` and `decode_into` look indices up without checking them, so every index must
        // point into the table. Checking the largest one is enough.
        if let Some(largest) = Self::largest_index(indices, index_size)
            && largest >= unique_values.len() as u64
        {
            return Err(DecodeError::InvalidDictionaryIndex(largest));
        }
        let data = indices.to_vec();
        Ok(Self {
            index_size,
            unique_values,
            data,
        })
    }

    #[inline]
    fn decode_map_into<T: Copy>(&self, start: usize, out: &mut [T], f: impl Fn(i64) -> T) -> usize {
        let n = out.len().min(self.len().saturating_sub(start));
        if n == 0 {
            return 0;
        }
        let w = self.index_size as usize;
        let bytes = &self.data[start * w..(start + n) * w];
        let unique_values = &self.unique_values;
        match self.index_size {
            IndexSize::U8 => {
                for (o, val) in out[..n].iter_mut().zip(bytes) {
                    *o = f(unique_values[*val as usize]);
                }
            }
            IndexSize::U16 => {
                let (src, _) = bytes.as_chunks::<2>();
                for (o, val) in out[..n].iter_mut().zip(src) {
                    *o = f(unique_values[u16::from_le_bytes(*val) as usize]);
                }
            }
            IndexSize::U32 => {
                let (src, _) = bytes.as_chunks::<4>();
                for (o, val) in out[..n].iter_mut().zip(src) {
                    *o = f(unique_values[u32::from_le_bytes(*val) as usize]);
                }
            }
            IndexSize::U64 => {
                let (src, _) = bytes.as_chunks::<8>();
                for (o, val) in out[..n].iter_mut().zip(src) {
                    *o = f(unique_values[u64::from_le_bytes(*val) as usize]);
                }
            }
        }
        n
    }
}

impl ConstantCompressor {
    fn _compress(value: i64, length: usize) -> Self {
        Self {
            data: value,
            length,
        }
    }
}
impl Compressor for ConstantCompressor {
    type Value = i64;

    fn pack(v: Vec<i64>) -> Self {
        match v.len() {
            0 => panic!("empty vector"),
            length => Self::_compress(v[0], length),
        }
    }

    fn get(&self, index: usize) -> Option<i64> {
        (index < self.length).then_some(self.data)
    }

    fn memory_size(&self) -> usize {
        size_of::<i64>() + size_of::<usize>()
    }

    fn len(&self) -> usize {
        self.length
    }

    fn compressor_type(&self) -> CompressorType {
        CompressorType::Constant
    }

    fn to_bytes(&self) -> Vec<u8> {
        encode_alone(self)
    }

    fn from_bytes(data: &[u8]) -> Result<Self, DecodeError> {
        decode_alone(data)
    }

    fn decode_into(&self, start: usize, out: &mut [i64]) -> usize {
        self.decode_map_into(start, out, |n| n)
    }
}

impl Encoding for ConstantCompressor {
    const TYPE: CompressorType = CompressorType::Constant;

    fn contents_len(&self) -> usize {
        LEN_SIZE + size_of::<i64>()
    }

    fn write_contents(&self, out: &mut Vec<u8>) {
        write_len(out, self.length);
        out.extend_from_slice(&self.data.to_le_bytes());
    }

    fn read_contents(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let length = reader.read_len()?;
        let data = reader.read_i64()?;
        Ok(Self { data, length })
    }

    #[inline]
    fn decode_map_into<T: Copy>(&self, start: usize, out: &mut [T], f: impl Fn(i64) -> T) -> usize {
        let n = out.len().min(self.length.saturating_sub(start));
        out[..n].fill(f(self.data));
        n
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::shrewd::Shrewd;
    use crate::shrewd::iter::DEFAULT_BLOCK_SIZE as BLOCK_SIZE;
    use rand::distr::{Distribution, StandardUniform};

    fn generate_random_vecs(size: usize) -> (Vec<i64>, Vec<i64>, Vec<i64>, Vec<i64>) {
        let mut rng = rand::rng();
        let random_i8s: Vec<i8> = StandardUniform.sample_iter(&mut rng).take(size).collect();
        let random_i8s: Vec<i64> = random_i8s.into_iter().map(i64::from).collect();

        let random_i16s: Vec<i16> = StandardUniform.sample_iter(&mut rng).take(size).collect();
        let random_i16s: Vec<i64> = random_i16s.into_iter().map(i64::from).collect();

        let random_i32s: Vec<i32> = StandardUniform.sample_iter(&mut rng).take(size).collect();
        let random_i32s: Vec<i64> = random_i32s.into_iter().map(i64::from).collect();

        let random_i64s: Vec<i64> = StandardUniform.sample_iter(&mut rng).take(size).collect();

        (random_i8s, random_i16s, random_i32s, random_i64s)
    }

    #[test]
    fn test_size_compressor_basic_fields() {
        let (random_i8s, random_i16s, random_i32s, random_i64s) = generate_random_vecs(1000);

        let compressor = SizeCompressor::pack(random_i8s.clone());
        assert_eq!(compressor.data_size, DataSize::I8);
        assert_eq!(compressor.len(), random_i8s.len());
        assert_eq!(
            compressor.memory_size(),
            size_of_val(&compressor) + (random_i8s.len() * DataSize::I8 as usize)
        );

        let compressor = SizeCompressor::pack(random_i16s.clone());
        assert_eq!(compressor.data_size, DataSize::I16);
        assert_eq!(compressor.len(), random_i16s.len());
        assert_eq!(
            compressor.memory_size(),
            size_of_val(&compressor) + (random_i16s.len() * DataSize::I16 as usize)
        );

        let compressor = SizeCompressor::pack(random_i32s.clone());
        assert_eq!(compressor.data_size, DataSize::I32);
        assert_eq!(compressor.len(), random_i32s.len());
        assert_eq!(
            compressor.memory_size(),
            size_of_val(&compressor) + (random_i32s.len() * DataSize::I32 as usize)
        );

        let compressor = SizeCompressor::pack(random_i64s.clone());
        assert_eq!(compressor.data_size, DataSize::I64);
        assert_eq!(compressor.len(), random_i64s.len());
        assert_eq!(
            compressor.memory_size(),
            size_of_val(&compressor) + (random_i64s.len() * DataSize::I64 as usize)
        );
    }

    #[test]
    fn test_offset_compressor_basic_fields() {
        let (random_i8s, random_i16s, random_i32s, random_i64s) = generate_random_vecs(10);

        let compressor = OffsetCompressor::pack(random_i8s.clone());
        println!("i8 vec: {:?}", random_i8s);
        assert_eq!(compressor.data_size, DataSize::I8);
        assert_eq!(compressor.len(), random_i8s.len());

        let compressor = OffsetCompressor::pack(random_i16s.clone());
        println!("i16 vec: {:?}", random_i16s);
        assert_eq!(compressor.data_size, DataSize::I16);
        assert_eq!(compressor.len(), random_i16s.len());

        let compressor = OffsetCompressor::pack(random_i32s.clone());
        println!("i32 vec: {:?}", random_i32s);
        assert_eq!(compressor.data_size, DataSize::I32);
        assert_eq!(compressor.len(), random_i32s.len());

        let compressor = OffsetCompressor::pack(random_i64s.clone());
        println!("i64 vec: {:?}", random_i64s);
        assert_eq!(compressor.data_size, DataSize::I64);
        assert_eq!(compressor.len(), random_i64s.len());
    }

    #[test]
    fn test_dictionary_compressr_basic_fields() {
        let data = vec![
            i64::MIN,
            i64::MAX,
            i64::MIN,
            i64::MAX,
            i64::MIN,
            i64::MAX,
            i64::MIN,
            i64::MAX,
            i64::MIN,
            i64::MIN,
            i64::MAX,
            i64::MAX,
        ];
        let compressor = DictionaryCompressor::pack(data.clone());
        assert_eq!(compressor.index_size, IndexSize::U8); // the number of unique values is of size i8 (specifically - 2 in this case)
        assert_eq!(compressor.unique_values.len(), 2);
        assert_eq!(
            IndexSize::calculate(compressor.unique_values.len() - 1),
            compressor.index_size
        ); // validating the above statement
        assert_eq!(compressor.len(), data.len())
    }

    #[test]
    fn test_size_compressor_memory_footprint() {
        let data = vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        let uncompressed_data_memory_footprint =
            size_of_val(&data) + (data.len() * DataSize::I64 as usize);
        let compressor = SizeCompressor::pack(data.clone());
        let compressed_data_memory_footprint = compressor.memory_size();
        println!("data size (stack + heap): {compressed_data_memory_footprint}");
        assert_eq!(
            compressed_data_memory_footprint,
            size_of::<SizeCompressor>() + data.len() * (DataSize::I8 as usize)
        );
        assert!(compressed_data_memory_footprint < uncompressed_data_memory_footprint);
    }

    #[test]
    fn test_offset_compressor_memory_footprint() {
        let data = vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        let uncompressed_data_memory_footprint =
            size_of_val(&data) + (data.len() * DataSize::I64 as usize);
        let compressor = OffsetCompressor::pack(data.clone());
        let compressed_data_memory_footprint = compressor.memory_size();
        assert_eq!(
            compressed_data_memory_footprint,
            size_of::<OffsetCompressor>() + 10
        );
        assert!(compressed_data_memory_footprint < uncompressed_data_memory_footprint);
    }

    #[test]
    fn test_dictionary_compressor_memory_footprint() {
        let data = vec![
            i64::MIN,
            i64::MAX,
            i64::MIN,
            i64::MAX,
            i64::MIN,
            i64::MAX,
            i64::MIN,
            i64::MAX,
            i64::MIN,
            i64::MIN,
            i64::MAX,
            i64::MAX,
        ];
        let compressor = DictionaryCompressor::pack(data.clone());
        let compressed_data_memory_footprint = compressor.memory_size();
        assert_eq!(
            compressed_data_memory_footprint,
            size_of::<DictionaryCompressor>() + 12 + 2 * DataSize::I64 as usize
        );
        let uncompressed_data_memory_footprint = data.len() * DataSize::I64 as usize;
        assert!(compressed_data_memory_footprint < uncompressed_data_memory_footprint);
    }

    #[test]
    fn test_compressor_get() {
        let (random_i8s, random_i16s, random_i32s, random_i64s) = generate_random_vecs(2000);

        let i8s_size_compressor = SizeCompressor::pack(random_i8s.clone());
        let i8s_offset_compressor = OffsetCompressor::pack(random_i8s.clone());
        let i8s_dictionary_compressor = DictionaryCompressor::pack(random_i8s.clone());
        for (index, value) in random_i8s.into_iter().enumerate() {
            assert_eq!(i8s_size_compressor.get(index), Some(value));
            assert_eq!(i8s_offset_compressor.get(index), Some(value));
            assert_eq!(i8s_dictionary_compressor.get(index), Some(value));
        }

        let i16s_size_compressor = SizeCompressor::pack(random_i16s.clone());
        let i16s_offset_compressor = OffsetCompressor::pack(random_i16s.clone());
        let i16s_dictionary_compressor = DictionaryCompressor::pack(random_i16s.clone());
        for (index, value) in random_i16s.into_iter().enumerate() {
            assert_eq!(i16s_size_compressor.get(index), Some(value));
            assert_eq!(i16s_offset_compressor.get(index), Some(value));
            assert_eq!(i16s_dictionary_compressor.get(index), Some(value));
        }

        let i32s_size_compressor = SizeCompressor::pack(random_i32s.clone());
        let i32s_offset_compressor = OffsetCompressor::pack(random_i32s.clone());
        let i32s_dictionary_compressor = DictionaryCompressor::pack(random_i32s.clone());
        for (index, value) in random_i32s.into_iter().enumerate() {
            assert_eq!(i32s_size_compressor.get(index), Some(value));
            assert_eq!(i32s_offset_compressor.get(index), Some(value));
            assert_eq!(i32s_dictionary_compressor.get(index), Some(value));
        }

        let i64s_size_compressor = SizeCompressor::pack(random_i64s.clone());
        let i64s_offset_compressor = OffsetCompressor::pack(random_i64s.clone());
        let i64s_dictionary_compressor = DictionaryCompressor::pack(random_i64s.clone());
        for (index, value) in random_i64s.into_iter().enumerate() {
            assert_eq!(i64s_size_compressor.get(index), Some(value));
            assert_eq!(i64s_offset_compressor.get(index), Some(value));
            assert_eq!(i64s_dictionary_compressor.get(index), Some(value));
        }
    }

    #[test]
    fn test_compressed_vector_with_data_for_dictionary_compression() {
        let data_for_dictionary_compressor: Vec<i64> = vec![
            i32::MIN as i64,
            i32::MIN as i64,
            i32::MIN as i64,
            i32::MIN as i64,
            i32::MAX as i64,
            i32::MAX as i64,
            i32::MAX as i64,
            i32::MAX as i64,
        ];
        let compressed_vec = Shrewd::pack(data_for_dictionary_compressor.clone());

        assert!(
            matches!(compressed_vec.0, IntCompressor::Dictionary(_)),
            "Expected Dictionary compressor, but a different strategy was chosen!"
        );

        for (index, &value) in data_for_dictionary_compressor.iter().enumerate() {
            assert_eq!(compressed_vec.get(index), Some(value));
        }
    }

    #[test]
    fn test_compressed_vector_with_data_for_offset_compression() {
        let data_for_offset_compressor: Vec<i64> = vec![
            i64::MAX - 1,
            i64::MAX - 2,
            i64::MAX - 3,
            i64::MAX - 4,
            i64::MAX - 5,
            i64::MAX - 6,
            i64::MAX - 7,
            i64::MAX - 8,
            i64::MAX - 9,
        ];
        let compressed_vec = Shrewd::pack(data_for_offset_compressor.clone());

        assert!(
            matches!(compressed_vec.0, IntCompressor::Offset(_)),
            "Expected Offset compressor, but a different strategy was chosen!"
        );

        for (index, &value) in data_for_offset_compressor.iter().enumerate() {
            assert_eq!(compressed_vec.get(index), Some(value));
        }
    }

    #[test]
    fn test_compressed_vector_with_data_for_size_compression() {
        let data_for_size_compression: Vec<i64> = vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10];

        let compressed_vec = Shrewd::pack(data_for_size_compression.clone());

        assert!(
            matches!(compressed_vec.0, IntCompressor::Size(_)),
            "Expected Size compressor, but a different strategy was chosen!"
        );

        for (index, &value) in data_for_size_compression.iter().enumerate() {
            assert_eq!(compressed_vec.get(index), Some(value));
        }
    }

    #[test]
    fn test_midpoint_and_width() {
        let cases: [(i64, i64, i64, DataSize); 11] = [
            (5, 5, 5, DataSize::I8),
            (-128, 127, 0, DataSize::I8),
            (0, 255, 128, DataSize::I8), // rounding down to 127 would need I16
            (0, 256, 128, DataSize::I16),
            (0, u16::MAX as i64, 32768, DataSize::I16),
            (0, u16::MAX as i64 + 1, 32768, DataSize::I32),
            (0, u32::MAX as i64, 2147483648, DataSize::I32),
            (0, u32::MAX as i64 + 1, 2147483648, DataSize::I64),
            (i64::MIN, i64::MAX, 0, DataSize::I64),
            (i64::MAX - 255, i64::MAX, i64::MAX - 127, DataSize::I8),
            (i64::MIN, i64::MIN + 255, i64::MIN + 128, DataSize::I8),
        ];
        for (min_val, max_val, mid, width) in cases {
            assert_eq!(
                OffsetCompressor::midpoint_and_width(min_val, max_val),
                (mid, width),
                "min={min_val} max={max_val}"
            );
        }
    }

    #[test]
    fn test_offset_compressor_round_trip_at_width_boundaries() {
        let bases = [i64::MIN, -1_000_000_007, -1, 0, 1, 1_000_000_007, i64::MAX];
        let cases = [
            (u8::MAX as u64, DataSize::I8),
            (u8::MAX as u64 + 1, DataSize::I16),
            (u16::MAX as u64, DataSize::I16),
            (u16::MAX as u64 + 1, DataSize::I32),
            (u32::MAX as u64, DataSize::I32),
            (u32::MAX as u64 + 1, DataSize::I64),
        ];
        for base in bases {
            for (range, width) in cases {
                // Keep min..=max inside i64 whichever end the base sits at.
                let min_val = if base > 0 {
                    base.wrapping_sub(range as i64)
                } else {
                    base
                };
                let max_val = min_val.wrapping_add(range as i64);
                let data = vec![
                    max_val,
                    min_val,
                    min_val.wrapping_add((range / 2) as i64),
                    max_val,
                ];
                let compressor = OffsetCompressor::pack(data.clone());
                assert_eq!(compressor.data_size, width, "min={min_val} max={max_val}");
                for (index, &value) in data.iter().enumerate() {
                    assert_eq!(
                        compressor.get(index),
                        Some(value),
                        "min={min_val} max={max_val}"
                    );
                }
            }
        }

        let data = vec![i64::MIN, i64::MAX, 0, -1, 1];
        let compressor = OffsetCompressor::pack(data.clone());
        assert_eq!(compressor.data_size, DataSize::I64);
        for (index, &value) in data.iter().enumerate() {
            assert_eq!(compressor.get(index), Some(value));
        }

        let data = vec![-42; 100];
        let compressor = OffsetCompressor::pack(data.clone());
        assert_eq!(compressor.data_size, DataSize::I8);
        assert_eq!(compressor.len(), data.len());
        for (index, &value) in data.iter().enumerate() {
            assert_eq!(compressor.get(index), Some(value));
        }
    }

    #[test]
    fn test_skewed_data_routes_to_offset() {
        // Size needs 2 bytes because 250 > i8::MAX, but the range is only 250, so Offset (centered
        // on the midpoint, 125) keeps every delta within 1 byte.
        let mut data: Vec<i64> = (0..10_000i64).map(|i| (i * 37) % 100).collect();
        data.push(250);
        let compressed_vec = Shrewd::pack(data.clone());
        assert!(
            matches!(compressed_vec.0, IntCompressor::Offset(_)),
            "Expected Offset compressor, but got {}",
            compressed_vec.compressor_type().as_str()
        );
        assert_eq!(
            compressed_vec.memory_size(),
            size_of::<Shrewd>() + data.len()
        );
        for (index, &value) in data.iter().enumerate() {
            assert_eq!(compressed_vec.get(index), Some(value));
        }
    }

    /// Wraps an encoding in a `Shrewd`, so the iterator (which only exists on `Shrewd`) can be
    /// tested on every encoding.
    trait IntoShrewd {
        fn into_shrewd(self) -> Shrewd;
    }

    impl IntoShrewd for Shrewd {
        fn into_shrewd(self) -> Shrewd {
            self
        }
    }

    impl IntoShrewd for SizeCompressor {
        fn into_shrewd(self) -> Shrewd {
            Shrewd(IntCompressor::Size(self))
        }
    }

    impl IntoShrewd for OffsetCompressor {
        fn into_shrewd(self) -> Shrewd {
            Shrewd(IntCompressor::Offset(self))
        }
    }

    impl IntoShrewd for DictionaryCompressor {
        fn into_shrewd(self) -> Shrewd {
            Shrewd(IntCompressor::Dictionary(self))
        }
    }

    impl IntoShrewd for ConstantCompressor {
        fn into_shrewd(self) -> Shrewd {
            Shrewd(IntCompressor::Constant(self))
        }
    }

    /// Encodes `compressor`, decodes the bytes, and checks the copy holds exactly `data`
    /// and re-encodes to the same bytes.
    fn assert_round_trip<C: Compressor<Value = i64> + IntoShrewd>(
        compressor: C,
        data: &[i64],
        label: &str,
    ) {
        let bytes = compressor.to_bytes();
        let decoded = C::from_bytes(&bytes).unwrap();
        assert_eq!(decoded.len(), data.len(), "{label}: length");
        for (index, &value) in data.iter().enumerate() {
            assert_eq!(decoded.get(index), Some(value), "{label}: index {index}");
        }
        assert_eq!(decoded.get(data.len()), None, "{label}: past the end");
        assert_eq!(decoded.to_bytes(), bytes, "{label}: re-encoded bytes");
        assert_decode_into_matches_get(&decoded, label);
        assert_iter_matches_get(&decoded.into_shrewd(), label);
    }

    #[test]
    fn test_size_compressor_round_trip() {
        let cases: [(Vec<i64>, DataSize); 5] = [
            (vec![], DataSize::I8),
            (vec![i8::MIN as i64, -1, 0, 1, i8::MAX as i64], DataSize::I8),
            (
                vec![i16::MIN as i64, -300, 0, 1000, i16::MAX as i64],
                DataSize::I16,
            ),
            (
                vec![i32::MIN as i64, -5_000_000, 0, 5_000_000, i32::MAX as i64],
                DataSize::I32,
            ),
            (
                vec![i64::MIN, -5_000_000_000, 0, 5_000_000_000, i64::MAX],
                DataSize::I64,
            ),
        ];
        for (data, width) in cases {
            let compressor = SizeCompressor::pack(data.clone());
            assert_eq!(compressor.data_size, width, "{data:?}");
            assert_round_trip(compressor, &data, &format!("Size {width:?}"));
        }
    }

    #[test]
    fn test_offset_compressor_round_trip() {
        let cases: [(Vec<i64>, DataSize); 5] = [
            (vec![], DataSize::I8),
            (vec![1000, 1001, 1100, 1255], DataSize::I8),
            (
                (0..100).map(|x| 5_000_000 + x * 300).collect(),
                DataSize::I16,
            ),
            (
                (0..100).map(|x| 10_000_000_000 + x * 10_000_000).collect(),
                DataSize::I32,
            ),
            (vec![i64::MIN, 0, i64::MAX, -1], DataSize::I64),
        ];
        for (data, width) in cases {
            let compressor = OffsetCompressor::pack(data.clone());
            assert_eq!(compressor.data_size, width, "{data:?}");
            assert_round_trip(compressor, &data, &format!("Offset {width:?}"));
        }
    }

    #[test]
    fn test_dictionary_compressor_round_trip() {
        let cases: [(Vec<i64>, IndexSize); 4] = [
            (vec![], IndexSize::U8),
            (vec![7, 7, -7, i64::MAX, i64::MIN, 7], IndexSize::U8),
            ((0..1000).map(|x| (x % 300) << 40).collect(), IndexSize::U16),
            ((0..70_000).map(|x| x * 3).collect(), IndexSize::U32),
        ];
        for (data, width) in cases {
            let compressor = DictionaryCompressor::pack(data.clone());
            assert_eq!(compressor.index_size, width, "{data:?}");
            assert_round_trip(compressor, &data, &format!("Dictionary {width:?}"));
        }
    }

    #[test]
    fn test_constant_compressor_round_trip() {
        // Lengths around the iterator's block size, so reads cross block boundaries.
        let lens = [
            1,
            2,
            BLOCK_SIZE - 1,
            BLOCK_SIZE,
            BLOCK_SIZE + 1,
            2 * BLOCK_SIZE + 1,
            1000,
        ];
        for value in [0, 7, -1, i64::MIN, i64::MAX] {
            for len in lens {
                let data = vec![value; len];
                let compressor = ConstantCompressor::pack(data.clone());
                assert_eq!(compressor.len(), len);
                assert_round_trip(compressor, &data, &format!("Constant {value} x {len}"));
            }
        }
    }

    #[test]
    fn test_constant_uses_no_heap_memory() {
        for len in [1, 1000, 1_000_000] {
            let packed = Shrewd::pack(vec![-42; len]);
            assert!(matches!(packed.0, IntCompressor::Constant(_)), "len {len}");
            assert_eq!(packed.memory_size(), size_of::<Shrewd>(), "len {len}");
            assert_eq!(
                packed.to_bytes().len(),
                HEADER_SIZE + LEN_SIZE + size_of::<i64>()
            );
        }
    }

    /// A Constant length is not backed by any data, so `from_bytes` accepts any length, and
    /// reading such a vector must still work without allocating or panicking.
    #[test]
    fn test_constant_accepts_any_length() {
        let mut bytes = ConstantCompressor::pack(vec![5; 3]).to_bytes();
        let huge = usize::MAX;
        bytes[HEADER_SIZE..HEADER_SIZE + LEN_SIZE].copy_from_slice(&(huge as u64).to_le_bytes());

        let packed = Shrewd::<i64>::from_bytes(&bytes).unwrap();
        assert_eq!(packed.compressor_type(), CompressorType::Constant);
        assert_eq!(packed.len(), huge);
        assert_eq!(packed.get(0), Some(5));
        assert_eq!(packed.get(huge - 1), Some(5));
        assert_eq!(packed.get(huge), None);

        let mut out = [0i64; 4];
        assert_eq!(packed.decode_into(huge - 2, &mut out), 2);
        assert_eq!(out, [5, 5, 0, 0]);
        assert_eq!(packed.iter().nth(huge - 1), Some(5));
        assert_eq!(packed.iter().skip(huge - 1).count(), 1);

        // A length of 0 is valid too: an empty vector.
        bytes[HEADER_SIZE..HEADER_SIZE + LEN_SIZE].copy_from_slice(&0u64.to_le_bytes());
        let empty = Shrewd::<i64>::from_bytes(&bytes).unwrap();
        assert!(empty.is_empty());
        assert_eq!(empty.get(0), None);
        assert_eq!(empty.iter().next(), None);
    }

    /// `decode_into` must return exactly what `get` returns, for starts inside, at and past the
    /// end, and for buffers shorter and longer than what remains, without writing past `n`.
    fn assert_decode_into_matches_get<C: Compressor<Value = i64>>(compressor: &C, label: &str) {
        // Pre-fills the buffer; any value that never appears in the test data works.
        const UNTOUCHED: i64 = 7_777_777;
        let len = compressor.len();
        let expected: Vec<i64> = (0..len)
            .map(|index| compressor.get(index).unwrap())
            .collect();
        for start in [0, 1, len / 2, len.saturating_sub(1), len, len + 1] {
            for buffer_len in [0, 1, 7, 64, len + 1] {
                let mut out = vec![UNTOUCHED; buffer_len];
                let n = compressor.decode_into(start, &mut out);
                assert_eq!(
                    n,
                    buffer_len.min(len.saturating_sub(start)),
                    "{label}: count, start {start}, buffer {buffer_len}"
                );
                if n > 0 {
                    assert_eq!(
                        out[..n],
                        expected[start..start + n],
                        "{label}: values, start {start}, buffer {buffer_len}"
                    );
                }
                assert!(
                    out[n..].iter().all(|&v| v == UNTOUCHED),
                    "{label}: wrote past n, start {start}, buffer {buffer_len}"
                );
            }
        }
    }

    fn push(mut values: Vec<i64>, value: i64) -> Vec<i64> {
        values.push(value);
        values
    }

    /// `iter` (through `next` and through `fold`) must yield exactly what `get`
    /// returns, report an exact length while being consumed, and stay exhausted at the end.
    fn assert_iter_matches_get(compressor: &Shrewd, label: &str) {
        let expected: Vec<i64> = (0..compressor.len())
            .map(|index| compressor.get(index).unwrap())
            .collect();
        assert_eq!(
            compressor.iter().collect::<Vec<_>>(),
            expected,
            "{label}: next"
        );
        assert_eq!(
            compressor.iter().fold(Vec::new(), push),
            expected,
            "{label}: fold"
        );
        assert_eq!(compressor.iter().count(), expected.len(), "{label}: count");
        assert_eq!(
            compressor.iter_buffered::<1>().collect::<Vec<_>>(),
            expected,
            "{label}: next, block 1"
        );
        assert_eq!(
            compressor.iter_buffered::<1>().fold(Vec::new(), push),
            expected,
            "{label}: fold, block 1"
        );
        assert_eq!(
            compressor.iter_buffered::<1024>().collect::<Vec<_>>(),
            expected,
            "{label}: next, block 1024"
        );
        assert_eq!(
            compressor.iter_buffered::<1024>().fold(Vec::new(), push),
            expected,
            "{label}: fold, block 1024"
        );
        assert_eq!(
            compressor.iter_buffered::<1024>().len(),
            expected.len(),
            "{label}: len, block 1024"
        );
        // `sum` would panic on overflow in debug builds, and the test data includes i64::MAX.
        let wrapping_sum = |sum: i64, value: i64| sum.wrapping_add(value);
        assert_eq!(
            compressor.iter().fold(0, wrapping_sum),
            expected.iter().copied().fold(0, wrapping_sum),
            "{label}: sum"
        );

        let mut iter = compressor.iter();
        for consumed in 0..expected.len() {
            assert_eq!(
                iter.len(),
                expected.len() - consumed,
                "{label}: len after {consumed}"
            );
            iter.next();
        }
        assert_eq!(iter.len(), 0, "{label}: len at the end");
        assert_eq!(iter.next(), None, "{label}: exhausted");
        assert_eq!(iter.next(), None, "{label}: stays exhausted");

        // `fold` after some `next` calls must first hand out what is left in the buffer.
        for taken in [1, 3, BLOCK_SIZE - 1, BLOCK_SIZE, BLOCK_SIZE + 1] {
            let mut iter = compressor.iter();
            let mut values: Vec<i64> = iter.by_ref().take(taken).collect();
            values = iter.fold(values, push);
            assert_eq!(values, expected, "{label}: fold after {taken} next calls");
        }
    }

    #[test]
    fn test_iter_block_boundaries() {
        for len in [
            0,
            1,
            BLOCK_SIZE - 1,
            BLOCK_SIZE,
            BLOCK_SIZE + 1,
            2 * BLOCK_SIZE + 1,
        ] {
            let data: Vec<i64> = (0..len as i64).map(|x| x * 7 - 100).collect();
            let compressor = SizeCompressor::pack(data.clone()).into_shrewd();
            assert_eq!(
                compressor.iter().collect::<Vec<_>>(),
                data,
                "Size len {len}"
            );
            assert_iter_matches_get(&compressor, &format!("Size len {len}"));
            assert_iter_matches_get(&Shrewd::pack(data), &format!("Shrewd len {len}"));
        }
    }

    /// Every strict prefix of a valid encoding must fail to decode instead of panicking.
    fn assert_truncation_is_eof<C: Compressor<Value = i64>>(compressor: C, label: &str) {
        let bytes = compressor.to_bytes();
        for len in 0..bytes.len() {
            assert_eq!(
                C::from_bytes(&bytes[..len]).err(),
                Some(DecodeError::UnexpectedEOF),
                "{label}: truncated to {len}"
            );
        }
    }

    #[test]
    fn test_truncated_bytes_are_eof() {
        let data: Vec<i64> = vec![7, 7, -7, 300, 7];
        assert_truncation_is_eof(SizeCompressor::pack(data.clone()), "Size");
        assert_truncation_is_eof(OffsetCompressor::pack(data.clone()), "Offset");
        assert_truncation_is_eof(DictionaryCompressor::pack(data.clone()), "Dictionary");
        assert_truncation_is_eof(ConstantCompressor::pack(vec![7; 5]), "Constant");
        assert_truncation_is_eof(Shrewd::pack(data), "Shrewd");
        assert_truncation_is_eof(Shrewd::pack(vec![7; 5]), "Shrewd Constant");
    }

    #[test]
    fn test_wrong_header_is_rejected() {
        let bytes = SizeCompressor::pack(vec![1, 2, 3]).to_bytes();
        assert_eq!(
            OffsetCompressor::from_bytes(&bytes).err(),
            Some(DecodeError::InvalidCompressorType(
                CompressorType::Size as u8
            ))
        );
        assert_eq!(
            Shrewd::<i64>::from_bytes(&[FORMAT_VERSION, 9]).err(),
            Some(DecodeError::InvalidCompressorType(9))
        );

        // Constant bytes are 18 long, enough to be misread as another encoding if the header
        // were not checked.
        let constant = ConstantCompressor::pack(vec![1; 3]).to_bytes();
        assert_eq!(
            SizeCompressor::from_bytes(&constant).err(),
            Some(DecodeError::InvalidCompressorType(
                CompressorType::Constant as u8
            ))
        );
        assert_eq!(
            ConstantCompressor::from_bytes(&bytes).err(),
            Some(DecodeError::InvalidCompressorType(
                CompressorType::Size as u8
            ))
        );
    }

    #[test]
    fn test_unknown_version_is_rejected() {
        let mut bytes = Shrewd::pack(vec![1, 2, 3]).to_bytes();
        bytes[0] = FORMAT_VERSION + 1;
        assert_eq!(
            Shrewd::<i64>::from_bytes(&bytes).err(),
            Some(DecodeError::UnsupportedVersion(FORMAT_VERSION + 1))
        );
        assert_eq!(
            SizeCompressor::from_bytes(&bytes).err(),
            Some(DecodeError::UnsupportedVersion(FORMAT_VERSION + 1))
        );
    }

    /// The byte layout is a public format: these exact bytes must not change without changing
    /// FORMAT_VERSION. Every value is spelled out by hand rather than produced by the encoder.
    #[test]
    fn test_byte_format_is_fixed() {
        let size = [
            1, 1, // version, Size
            1, // width: 1 byte
            3, 0, 0, 0, 0, 0, 0, 0, // length: 3 (u64)
            1, 0xFE, 3, // 1, -2, 3
        ];
        assert_eq!(SizeCompressor::pack(vec![1, -2, 3]).to_bytes(), size);

        let offset = [
            1, 2, // version, Offset
            1, // width: 1 byte
            3, 0, 0, 0, 0, 0, 0, 0, // length: 3 (u64)
            0xE9, 0x03, 0, 0, 0, 0, 0, 0, // center: 1001 (i64)
            0xFF, 0, 1, // deltas: -1, 0, 1
        ];
        assert_eq!(
            OffsetCompressor::pack(vec![1000, 1001, 1002]).to_bytes(),
            offset
        );

        let dictionary = [
            1, 3, // version, Dictionary
            1, // index width: 1 byte
            2, 0, 0, 0, 0, 0, 0, 0, // table length: 2 (u64)
            7, 0, 0, 0, 0, 0, 0, 0, // table[0]: 7 (i64)
            0xF9, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, // table[1]: -7 (i64)
            3, 0, 0, 0, 0, 0, 0, 0, // length: 3 (u64)
            0, 1, 0, // indices
        ];
        assert_eq!(
            DictionaryCompressor::pack(vec![7, -7, 7]).to_bytes(),
            dictionary
        );

        let constant = [
            1, 4, // version, Constant
            3, 0, 0, 0, 0, 0, 0, 0, // length: 3 (u64)
            0xF9, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, // value: -7 (i64)
        ];
        assert_eq!(
            ConstantCompressor::pack(vec![-7, -7, -7]).to_bytes(),
            constant
        );
    }

    #[test]
    fn test_dictionary_index_out_of_range_is_rejected() {
        let mut bytes = DictionaryCompressor::pack(vec![7, -7, 7]).to_bytes();
        let last = bytes.len() - 1;
        bytes[last] = 5; // the table has 2 entries
        assert_eq!(
            DictionaryCompressor::from_bytes(&bytes).err(),
            Some(DecodeError::InvalidDictionaryIndex(5))
        );
        assert_eq!(
            Shrewd::<i64>::from_bytes(&bytes).err(),
            Some(DecodeError::InvalidDictionaryIndex(5))
        );

        // Indices wider than one byte are checked too.
        let wide = DictionaryCompressor::pack((0..300).collect());
        assert_eq!(wide.index_size, IndexSize::U16);
        let mut bytes = wide.to_bytes();
        let last = bytes.len() - 2;
        bytes[last..].copy_from_slice(&300u16.to_le_bytes());
        assert_eq!(
            DictionaryCompressor::from_bytes(&bytes).err(),
            Some(DecodeError::InvalidDictionaryIndex(300))
        );
    }

    #[test]
    fn test_shrewd_round_trip() {
        let size_data: Vec<i64> = vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        let offset_data: Vec<i64> = (0..100).map(|x| 5_000_000 + x * 300).collect();
        let dictionary_data: Vec<i64> = (0..1000).map(|x| (x % 300) << 40).collect();

        let compressor = Shrewd::pack(size_data.clone());
        assert!(matches!(compressor.0, IntCompressor::Size(_)));
        assert_round_trip(compressor, &size_data, "Shrewd Size");

        let compressor = Shrewd::pack(offset_data.clone());
        assert!(matches!(compressor.0, IntCompressor::Offset(_)));
        assert_round_trip(compressor, &offset_data, "Shrewd Offset");

        let compressor = Shrewd::pack(dictionary_data.clone());
        assert!(matches!(compressor.0, IntCompressor::Dictionary(_)));
        assert_round_trip(compressor, &dictionary_data, "Shrewd Dictionary");

        let constant_data: Vec<i64> = vec![-5_000_000_000; 1000];
        let compressor = Shrewd::pack(constant_data.clone());
        assert!(matches!(compressor.0, IntCompressor::Constant(_)));
        assert_round_trip(compressor, &constant_data, "Shrewd Constant");

        assert_round_trip(Shrewd::pack(vec![]), &[], "Shrewd empty");
    }

    /// The encoding `pack` should choose, found by building every encoding that applies and
    /// comparing their exact sizes: the smallest, with Constant only when every value is the
    /// same, a dictionary only when fewer than half of the values are distinct, and Size over
    /// Offset when they are the same size.
    fn smallest_encoding(data: &[i64]) -> CompressorType {
        let heap = |bytes: usize, value_size: usize| bytes - value_size;
        let size = SizeCompressor::pack(data.to_vec());
        let size_bytes = heap(size.memory_size(), size_of_val(&size));
        let offset = OffsetCompressor::pack(data.to_vec());
        let offset_bytes = heap(offset.memory_size(), size_of_val(&offset));
        let dictionary = DictionaryCompressor::pack(data.to_vec());
        let dictionary_bytes = heap(dictionary.memory_size(), size_of_val(&dictionary));
        let plain_bytes = size_bytes.min(offset_bytes);
        // Checked differently from `pack` (which compares the minimum and maximum), so that a
        // mistake in either one shows up as a disagreement.
        let constant_bytes = (!data.is_empty() && data.iter().all(|&x| x == data[0]))
            .then(|| ConstantCompressor::pack(data.to_vec()))
            .map(|c| heap(c.memory_size(), size_of_val(&c)));
        if constant_bytes.is_some_and(|b| b <= plain_bytes.min(dictionary_bytes)) {
            CompressorType::Constant
        } else if dictionary.unique_values.len() < data.len() / 2 && dictionary_bytes < plain_bytes
        {
            CompressorType::Dictionary
        } else if offset_bytes < size_bytes {
            CompressorType::Offset
        } else {
            CompressorType::Size
        }
    }

    #[test]
    fn test_replace_with_indices_aborts_at_growth_boundary() {
        // With room for 512 values the table has 1,024 slots, so the 513th distinct value is
        // both the first over the limit and the one that would have grown the table.
        let distinct: Vec<i64> = (0..513).map(|x: i64| x * 1_000_003 - 7).collect();
        // Every value appears twice before the next one is new.
        let original: Vec<i64> = distinct.iter().flat_map(|&x| [x, x, -7]).collect();
        let mut v = original.clone();
        assert!(DictionaryCompressor::replace_with_indices(&mut v, 512, 512).is_none());
        assert_eq!(v, original, "values not restored");

        // The over-limit value comes after a run of duplicates of earlier values.
        let mut original: Vec<i64> = distinct[..512].to_vec();
        original.extend(distinct[..512].iter().rev());
        original.push(distinct[512]);
        original.extend(&distinct[..10]);
        let mut v = original.clone();
        assert!(DictionaryCompressor::replace_with_indices(&mut v, 512, 512).is_none());
        assert_eq!(v, original, "values not restored after duplicates");

        // Exactly at the limit, indexing succeeds.
        let mut v = original[..1024].to_vec();
        let lookup = DictionaryCompressor::replace_with_indices(&mut v, 512, 512).unwrap();
        assert_eq!(lookup.len(), 512);
        assert_eq!(lookup.values(), &distinct[..512]);
        assert!(
            v.iter()
                .enumerate()
                .all(|(i, &x)| x == (i.min(1023 - i)) as i64)
        );
    }

    #[test]
    fn test_pack_chooses_the_smallest_encoding() {
        let far = 1i64 << 40;
        let cases: Vec<(&str, Vec<i64>)> = vec![
            ("1-byte values", (0..1000).map(|x| x % 100).collect()),
            (
                "1-byte offsets, few distinct",
                (0..1000).map(|x| far + x % 3).collect(),
            ),
            (
                "2-byte offsets, 256 distinct",
                (0..4096).map(|x| far + (x % 256) * 200).collect(),
            ),
            (
                "2-byte offsets, 257 distinct",
                (0..4096).map(|x| far + (x % 257) * 200).collect(),
            ),
            (
                "2-byte offsets, all distinct",
                (0..4096).map(|x| far + x * 13).collect(),
            ),
            (
                "2-byte offsets, table too large",
                (0..600).map(|x| far + (x % 200) * 300).collect(),
            ),
            (
                "4-byte offsets, 300 distinct",
                (0..10_000).map(|x| far + (x % 300) * 1_000_000).collect(),
            ),
            (
                "4-byte offsets, 70,000 distinct",
                (0..200_000).map(|x| far + (x % 70_000) * 50_000).collect(),
            ),
            (
                "8-byte values, 16 distinct",
                (0..10_000)
                    .map(|x| (x % 16 - 8) * 1_000_000_000_000_000)
                    .collect(),
            ),
            (
                "8-byte values, many distinct",
                (0..100_000).map(|x| (x % 12_500) << 33).collect(),
            ),
            (
                "8-byte values, all distinct",
                (0..10_000)
                    .map(|x: i64| x.wrapping_mul(0x9E3779B97F4A7C15u64 as i64))
                    .collect(),
            ),
            (
                "half distinct",
                (0..1000).map(|x| (x % 500) << 40).collect(),
            ),
            (
                "just under half distinct",
                (0..1000).map(|x| (x % 499) << 40).collect(),
            ),
            ("one value", vec![i64::MIN]),
            ("two values", vec![i64::MIN, i64::MAX]),
            ("constant, many values", vec![42; 1000]),
            ("constant at i64::MIN", vec![i64::MIN; 1000]),
            ("constant at i64::MAX", vec![i64::MAX; 1000]),
        ];
        for (label, data) in cases {
            let packed = Shrewd::pack(data.clone());
            assert_eq!(
                packed.compressor_type(),
                smallest_encoding(&data),
                "{label}"
            );
            // A dictionary that was tried and turned down must leave the values intact.
            assert_eq!(packed.iter().collect::<Vec<_>>(), data, "{label}: values");
        }
    }

    #[test]
    fn test_iter_skips_without_decoding() {
        let data: Vec<i64> = (0..1000).map(|x| x * 3 - 700).collect();
        let packed = Shrewd::pack(data.clone());
        for n in [
            0,
            1,
            BLOCK_SIZE - 1,
            BLOCK_SIZE,
            BLOCK_SIZE + 1,
            999,
            1000,
            usize::MAX,
        ] {
            assert_eq!(packed.iter().nth(n), data.get(n).copied(), "nth({n})");
            assert_eq!(
                packed.iter().skip(n).collect::<Vec<_>>(),
                data.iter().copied().skip(n).collect::<Vec<_>>(),
                "skip({n})"
            );
        }
        // Skipping from inside a block that is already decoded.
        let mut iter = packed.iter();
        assert_eq!(iter.next(), Some(data[0]));
        assert_eq!(iter.nth(5), Some(data[6]));
        assert_eq!(iter.nth(BLOCK_SIZE * 3), Some(data[7 + BLOCK_SIZE * 3]));
        assert_eq!(iter.len(), data.len() - 8 - BLOCK_SIZE * 3);
        assert_eq!(iter.clone().count(), iter.len());
        assert_eq!(iter.clone().last(), data.last().copied());
        assert_eq!(iter.nth(usize::MAX), None);
        assert_eq!(iter.next(), None);

        assert_eq!(packed.iter().count(), 1000);
        assert_eq!(packed.iter().last(), Some(data[999]));
        let empty = Shrewd::<i64>::pack(vec![]);
        assert_eq!(empty.iter().last(), None);
        assert_eq!(empty.iter().count(), 0);
        #[allow(clippy::iter_nth_zero)] // `nth` is overridden, so it is tested directly
        let first = empty.iter().nth(0);
        assert_eq!(first, None);
    }
}

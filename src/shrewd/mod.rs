//! The [`Shrewd`] container, its encodings, and their byte format.

mod codec;
mod encodings;
pub(crate) mod errors;
mod float;
pub(crate) mod iter;
mod lookup;
mod sizes;

use std::fmt;

use errors::DecodeError;
use sizes::{DataSize, IndexSize};

/// The encoding that [`Shrewd::pack`] chose for the data.
///
/// For `f64` values, it is the encoding of the integers the values were turned into: their
/// decimal digits, or their bit patterns (see [`Shrewd`]). So the same encoding can take
/// different space: `Size` is 2 bytes per value for prices stored as cents, but 8 for bit
/// patterns. [`Shrewd::memory_size`] gives the actual size.
///
/// New encodings may be added in future releases, so a `match` on this type needs a `_` arm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Encoding {
    /// Each value is stored in the smallest whole-byte width that fits all values.
    Size = 1,
    /// Each value is stored as its distance from the middle of the range.
    Offset = 2,
    /// Each distinct value is stored once, with an index for every element.
    Dictionary = 3,
    /// Every element has the same value, so the value is stored once, with the number of
    /// elements. The memory used does not grow with the number of elements.
    ///
    /// ```
    /// use shrewd_rs::{Encoding, Shrewd};
    ///
    /// let packed = Shrewd::pack(vec![42; 1_000_000]);
    /// assert_eq!(packed.encoding(), Encoding::Constant);
    /// assert_eq!(packed.get(999_999), Some(42));
    /// assert_eq!(packed.get(1_000_000), None);
    ///
    /// // No heap memory: only the `Shrewd` value itself.
    /// assert_eq!(packed.memory_size(), size_of::<Shrewd>());
    /// ```
    Constant = 4,
}

impl Encoding {
    /// Converts the encoding byte of the byte format.
    ///
    /// 5 marks `f64` values in the same byte (`encodings::F64_TAG`), so a new encoding must
    /// never be given the number 5.
    pub(crate) fn from_tag(tag: u8) -> Result<Self, DecodeError> {
        match tag {
            1 => Ok(Encoding::Size),
            2 => Ok(Encoding::Offset),
            3 => Ok(Encoding::Dictionary),
            4 => Ok(Encoding::Constant),
            other => Err(DecodeError::InvalidEncoding(other)),
        }
    }

    /// Returns the name of the encoding: `"Size"`, `"Offset"`, `"Dictionary"` or `"Constant"`.
    ///
    /// ```
    /// use shrewd_rs::Encoding;
    ///
    /// assert_eq!(Encoding::Size.as_str(), "Size");
    /// assert_eq!(Encoding::Offset.as_str(), "Offset");
    /// assert_eq!(Encoding::Dictionary.as_str(), "Dictionary");
    /// assert_eq!(Encoding::Constant.as_str(), "Constant");
    /// ```
    pub fn as_str(&self) -> &'static str {
        match self {
            Encoding::Size => "Size",
            Encoding::Offset => "Offset",
            Encoding::Dictionary => "Dictionary",
            Encoding::Constant => "Constant",
        }
    }
}

impl fmt::Display for Encoding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A type of value that a [`Shrewd`] can hold.
///
/// It is implemented for `i64` and `f64`. It cannot be implemented outside this crate, because
/// each type needs its own encoders.
///
/// # Integer literals
///
/// `i64` is the only integer type that implements `Element`, so Rust infers `i64` for integer
/// literals: `Shrewd::pack(vec![10, 20, 30])` is a `Shrewd<i64>`. If a later release adds
/// another integer type, such as `i32`, the same code could infer that type or stop compiling.
/// Such an addition will therefore be a breaking release. Code that names the type, such as
/// `vec![10i64, 20, 30]` or `Shrewd::<i64>::pack`, is not affected.
pub trait Element: sealed::Sealed {}

impl Element for i64 {}
impl Element for f64 {}

mod sealed {
    use super::{Container, IntContainer};

    /// The part of [`Element`](super::Element) that users cannot name or implement: how each
    /// type of value is stored.
    // `Send + Sync` on the value type lets generic code rely on `Iter<'_, BLOCK, T>`, which
    // buffers values of type `T`, being shareable between threads, as each concrete `Iter` is.
    pub trait Sealed: Copy + Default + std::fmt::Debug + Send + Sync {
        /// What a `Shrewd` holding this type stores. `Send + Sync` here lets generic code rely
        /// on `Shrewd<T>` being shareable between threads, as each concrete `Shrewd` is.
        type Repr: Container<Value = Self> + std::fmt::Debug + Send + Sync;
    }

    impl Sealed for i64 {
        type Repr = IntContainer;
    }

    impl Sealed for f64 {
        type Repr = super::float::FloatContainer;
    }
}

// A compressed container of values: it holds the data and answers `get`, `len`, `to_bytes` and
// the rest. Implemented by the four encodings (`SizeEncoding` and the others), by
// `IntContainer`, which holds one of them, by `FloatContainer`, and by `Shrewd<T>`, which
// forwards to what it holds. It cannot be named outside
// the crate: users call the methods on `Shrewd`, which forward to the container it holds.
pub trait Container: Sized {
    /// The type of the values that are stored.
    type Value: Copy;

    fn pack(v: Vec<Self::Value>) -> Self;
    fn get(&self, index: usize) -> Option<Self::Value>;
    fn memory_size(&self) -> usize;
    fn len(&self) -> usize;
    fn encoding(&self) -> Encoding;
    fn to_bytes(&self) -> Vec<u8>;
    fn from_bytes(data: &[u8]) -> Result<Self, DecodeError>;
    fn decode_into(&self, start: usize, out: &mut [Self::Value]) -> usize;
}

/// A compressed, read-only vector of `i64` or `f64` values.
///
/// Build one with [`Shrewd::pack`], which picks the encoding that uses the least memory for
/// your data. Once built, it cannot be changed. To change the values, decode them, change them,
/// and pack them again. `Shrewd` on its own means `Shrewd<i64>`.
///
/// ```
/// use shrewd_rs::{Encoding, Shrewd};
///
/// // Two distinct values repeated many times, so each is stored once.
/// let values: Vec<i64> = [-5_000_000_000, 7_000_000_000].repeat(4);
/// let packed = Shrewd::pack(values);
/// assert_eq!(packed.encoding(), Encoding::Dictionary);
///
/// for value in &packed {
///     assert!(value == -5_000_000_000 || value == 7_000_000_000);
/// }
/// ```
///
/// `f64` values are turned into integers, which the same encodings store. When every value is
/// a decimal with at most 18 places, such as a price, the integers are its digits: 19.99 is
/// stored as 1999 with 2 places. A decimal's integer must be below 2^51 (about 2.25 × 10^15),
/// so decimals have up to 15 significant digits (16 when the digits, read as one number, are
/// below 2.25 × 10^15). Otherwise the integers are the values' bit patterns. Either way every value comes back with
/// exactly its bits, including `-0.0`, infinities, and NaNs with their payloads. Bit patterns
/// save memory when the data has one value everywhere, few distinct values, or values close
/// together: for positive values, each next larger `f64` has the next larger bit pattern, so
/// Offset can store them narrower.
///
/// One value without a decimal form, such as NaN, an infinity, `-0.0` or 1/3, stores all the
/// values as bit patterns. So if NaN marks missing values, the decimal saving is lost.
///
/// ```
/// use shrewd_rs::{Encoding, Shrewd};
///
/// // Prices from 0.01 to 299.99 are 1 to 29,999 hundredths: 2 bytes each instead of 8.
/// let prices: Vec<f64> = (1..=29_999).map(|cents| cents as f64 / 100.0).collect();
/// let packed = Shrewd::pack(prices);
/// assert_eq!(packed.encoding(), Encoding::Size);
/// assert_eq!(packed.get(1_998), Some(19.99));
/// assert!(packed.memory_size() < 2 * 29_999 + 100);
///
/// // One NaN, and every value is stored as its 64-bit pattern.
/// let mut with_gap: Vec<f64> = (1..=29_999).map(|cents| cents as f64 / 100.0).collect();
/// with_gap[100] = f64::NAN;
/// assert!(Shrewd::pack(with_gap).memory_size() > 8 * 29_999);
///
/// // Bit for bit: the sign of zero is kept.
/// let zeros = Shrewd::pack(vec![-0.0f64; 10]);
/// assert!(zeros.get(0).unwrap().is_sign_negative());
/// ```
///
/// How the data is stored is private: a `Shrewd` can only be made by [`pack`](Shrewd::pack),
/// [`from_bytes`](Shrewd::from_bytes), `From<Vec<T>>` or `collect`, and only read through its
/// methods.
///
/// ```compile_fail,E0616
/// use shrewd_rs::Shrewd;
///
/// let packed = Shrewd::pack(vec![1.5f64, 2.5]);
/// let stored = &packed.0; // error: the field is private
/// ```
///
/// ```compile_fail,E0423
/// use shrewd_rs::Shrewd;
///
/// // `unimplemented!()` fits any type, so the only error is the private constructor.
/// let made: Shrewd<i64> = Shrewd(unimplemented!()); // error: can't be built directly
/// ```
#[derive(Debug)]
pub struct Shrewd<T: Element = i64>(T::Repr);

impl<T: Element> Shrewd<T> {
    /// Compresses `v`, taking ownership of it.
    ///
    /// The input vector is freed once the result is built, so the input is never copied. An
    /// empty vector is valid and gives a result with a length of 0.
    ///
    /// ```
    /// use shrewd_rs::Shrewd;
    ///
    /// let packed = Shrewd::pack(vec![10, 20, 30]);
    /// assert_eq!(packed.len(), 3);
    /// ```
    pub fn pack(v: Vec<T>) -> Self {
        Container::pack(v)
    }

    /// Returns the value at `index`, or `None` if `index` is not less than [`len`](Self::len).
    ///
    /// ```
    /// use shrewd_rs::Shrewd;
    ///
    /// let packed = Shrewd::pack(vec![10, 20, 30]);
    /// assert_eq!(packed.get(2), Some(30));
    /// assert_eq!(packed.get(3), None);
    /// ```
    #[inline]
    pub fn get(&self, index: usize) -> Option<T> {
        Container::get(self, index)
    }

    /// Returns the memory used, in bytes: the heap memory that holds the data, plus the size of
    /// the value itself.
    ///
    /// ```
    /// use shrewd_rs::Shrewd;
    ///
    /// // 1,000 values that each fit in 1 byte, compared with 8,000 bytes in a Vec<i64>.
    /// let packed = Shrewd::pack((0..1_000).map(|x| x % 100).collect());
    /// assert!(packed.memory_size() < 1_100);
    /// ```
    pub fn memory_size(&self) -> usize {
        Container::memory_size(self)
    }

    /// Returns the number of values.
    ///
    /// ```
    /// use shrewd_rs::Shrewd;
    ///
    /// assert_eq!(Shrewd::pack(vec![4, 5, 6]).len(), 3);
    /// ```
    #[inline]
    pub fn len(&self) -> usize {
        Container::len(self)
    }

    /// Returns `true` if there are no values.
    ///
    /// ```
    /// use shrewd_rs::Shrewd;
    ///
    /// // An empty vector has no element type, so name it.
    /// assert!(Shrewd::<i64>::pack(Vec::new()).is_empty());
    /// assert!(!Shrewd::pack(vec![1]).is_empty());
    /// ```
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns the encoding that [`pack`](Self::pack) chose.
    ///
    /// The encoding cannot be set by the caller. This method is useful for logging and for
    /// understanding performance.
    ///
    /// ```
    /// use shrewd_rs::{Encoding, Shrewd};
    ///
    /// // Values that are small enough to store in fewer bytes.
    /// assert_eq!(Shrewd::pack(vec![-3, 120, 7, 64]).encoding(), Encoding::Size);
    ///
    /// // Values in a narrow band far from zero.
    /// let band: Vec<i64> = (0..100).map(|x| 9_000_000_000 + x).collect();
    /// assert_eq!(Shrewd::pack(band).encoding(), Encoding::Offset);
    ///
    /// // Few distinct values, however large.
    /// let codes: Vec<i64> = (0..100).map(|x| (x % 3) * 1_000_000_000_000).collect();
    /// assert_eq!(Shrewd::pack(codes).encoding(), Encoding::Dictionary);
    ///
    /// // The same value everywhere.
    /// assert_eq!(Shrewd::pack(vec![7; 100]).encoding(), Encoding::Constant);
    /// ```
    pub fn encoding(&self) -> Encoding {
        Container::encoding(self)
    }

    /// Encodes the values as bytes that [`from_bytes`](Self::from_bytes) can read back.
    ///
    /// The layout is the same on every platform. All numbers are little-endian, and all lengths
    /// are 8-byte `u64` values, so bytes written on a 64-bit system can be read on a 32-bit one.
    ///
    /// Every encoding starts with two bytes: the format version (currently 1) and the encoding
    /// (1 = Size, 2 = Offset, 3 = Dictionary, 4 = Constant). A release that changes the layout
    /// of existing data will also change the version, so older or newer bytes are rejected
    /// instead of being read wrongly. A new encoding or value type gets a new tag under the same
    /// version instead, as Constant (4) and `f64` (5) did in 0.2.0: older releases reject it as
    /// an unknown encoding. The rest depends on the encoding:
    ///
    /// | Encoding | After the two header bytes |
    /// | :--- | :--- |
    /// | Size | value width (1 byte), number of values (`u64`), the values |
    /// | Offset | value width (1 byte), number of values (`u64`), center (`i64`), each value minus the center |
    /// | Dictionary | index width (1 byte), table length (`u64`), the table (`i64` each), number of values (`u64`), one index per value |
    /// | Constant | number of values (`u64`), the value (`i64`) |
    ///
    /// Value and index widths are 1, 2, 4 or 8 bytes.
    ///
    /// `f64` values start with three bytes: the format version, 5 (which marks `f64` values),
    /// and the scale: the number of decimal places, 0 to 18, or 255 if the values are stored as
    /// their bit patterns. Then come the encoding byte and the layout above, applied to the
    /// integers the values were turned into. 5 is not an encoding, so a release without `f64`
    /// support rejects these bytes instead of reading them as `i64`.
    ///
    /// ```
    /// use shrewd_rs::Shrewd;
    ///
    /// let bytes = Shrewd::pack(vec![1, 2, 3]).to_bytes();
    ///
    /// // Format version 1, then encoding 1 (Size).
    /// assert_eq!(&bytes[..2], &[1, 1]);
    ///
    /// // A Constant encoding always takes 18 bytes, however many values it holds.
    /// let bytes = Shrewd::pack(vec![-1; 1_000_000]).to_bytes();
    /// assert_eq!(bytes.len(), 18);
    /// assert_eq!(&bytes[..2], &[1, 4]);
    /// assert_eq!(&bytes[2..10], &1_000_000u64.to_le_bytes());
    /// assert_eq!(&bytes[10..], &(-1i64).to_le_bytes());
    ///
    /// // f64 values: the version, the f64 marker, 1 decimal place, then Constant, storing
    /// // -1.5 as -15 tenths.
    /// let bytes = Shrewd::pack(vec![-1.5f64; 1_000_000]).to_bytes();
    /// assert_eq!(&bytes[..4], &[1, 5, 1, 4]);
    /// assert_eq!(&bytes[12..], &(-15i64).to_le_bytes());
    ///
    /// // NaN has no decimal form, so it is stored as its bit pattern: scale 255.
    /// let bytes = Shrewd::pack(vec![f64::NAN; 3]).to_bytes();
    /// assert_eq!(&bytes[..4], &[1, 5, 255, 4]);
    /// ```
    pub fn to_bytes(&self) -> Vec<u8> {
        Container::to_bytes(self)
    }

    /// Reads values from bytes written by [`to_bytes`](Self::to_bytes).
    ///
    /// Lengths in the input are checked against the real input size before any memory is
    /// allocated, so a damaged length cannot cause a huge allocation. The one length that is not
    /// checked is the number of values in a Constant encoding, because it stores the value only
    /// once: any number is valid there, and nothing is allocated for it.
    ///
    /// # Errors
    ///
    /// Returns a [`DecodeError`] if the input is too short, was written in a format version this
    /// release cannot read, names an unknown encoding or width, contains a dictionary index
    /// outside the dictionary, holds values of the other type (`f64` bytes read as
    /// `Shrewd<i64>`, or the reverse), or has an unknown `f64` scale byte. See [`DecodeError`]
    /// for the cases.
    ///
    /// Every value that this method accepts can be read with `get`, `iter` and `decode_into`
    /// without a panic. Bytes after the end of the encoded data are ignored.
    ///
    /// The element count of Constant data is not checked (see above), so damaged bytes can
    /// claim any length, up to `u64::MAX`. Code that allocates for every element, such as
    /// `iter().collect::<Vec<_>>()`, can then fail. When the bytes come from an untrusted
    /// source, check `len()` before collecting.
    ///
    /// The bytes are only read when the program runs, so they cannot tell the compiler which
    /// type of value to return. When nothing else in the code says it, name the type:
    /// `Shrewd::<i64>::from_bytes(...)`, or `let restored: Shrewd = ...`, where `Shrewd` on
    /// its own means `Shrewd<i64>`.
    ///
    /// ```
    /// use shrewd_rs::{DecodeError, Shrewd};
    ///
    /// let bytes = Shrewd::pack(vec![10, 20, 30]).to_bytes();
    ///
    /// let restored: Shrewd = Shrewd::from_bytes(&bytes)?;
    /// assert_eq!(restored.get(1), Some(20));
    ///
    /// // Input that ends too early is reported as an error.
    /// assert_eq!(
    ///     Shrewd::<i64>::from_bytes(&bytes[..4]).err(),
    ///     Some(DecodeError::UnexpectedEOF)
    /// );
    /// # Ok::<(), DecodeError>(())
    /// ```
    pub fn from_bytes(data: &[u8]) -> Result<Self, DecodeError> {
        Container::from_bytes(data)
    }

    /// Decodes values starting at `start` into `out`, and returns how many values were written.
    ///
    /// It writes `out.len()` values, or fewer if the data ends first. If `start` is not less than
    /// [`len`](Self::len), it writes nothing and returns 0. Values in `out` after the returned
    /// count are left unchanged. This method does not allocate.
    ///
    /// This is the fastest way to read many values in a row.
    ///
    /// ```
    /// use shrewd_rs::Shrewd;
    ///
    /// let packed = Shrewd::pack((0..100).collect());
    /// let mut buffer = [0i64; 16];
    ///
    /// assert_eq!(packed.decode_into(10, &mut buffer), 16);
    /// assert_eq!(buffer[0], 10);
    ///
    /// // Only 4 values are left after index 96.
    /// assert_eq!(packed.decode_into(96, &mut buffer), 4);
    /// ```
    #[inline]
    pub fn decode_into(&self, start: usize, out: &mut [T]) -> usize {
        Container::decode_into(self, start, out)
    }

    /// Returns an iterator over the values, in order.
    ///
    /// The iterator decodes [`DEFAULT_BLOCK_SIZE`](crate::DEFAULT_BLOCK_SIZE) values at a time
    /// into a small buffer. A plain `for` loop works, but methods such as `fold`, `sum` and
    /// `for_each` are faster, because they decode and process whole blocks at once.
    ///
    /// ```
    /// use shrewd_rs::Shrewd;
    ///
    /// let packed = Shrewd::pack(vec![1, 2, 3]);
    /// assert_eq!(packed.iter().sum::<i64>(), 6);
    /// ```
    pub fn iter(&self) -> iter::Iter<'_, { iter::DEFAULT_BLOCK_SIZE }, T> {
        iter::Iter::new(self)
    }

    /// Returns an iterator like [`iter`](Self::iter) that decodes `BLOCK` values at a time.
    ///
    /// A larger block, such as 1024, can make `fold`, `sum` and `for_each` much faster on
    /// desktop and server CPUs, especially when the program is built for the target CPU
    /// (`-C target-cpu=native`). It also makes starting an iterator slower, because the first
    /// block is decoded before the first value is returned. The iterator holds the block on the
    /// stack, so it takes `BLOCK * 8` bytes. A block size of 0 does not compile.
    ///
    /// ```
    /// use shrewd_rs::Shrewd;
    ///
    /// let packed = Shrewd::pack((0..10_000).collect());
    /// let total = packed.iter_buffered::<1024>().fold(0i64, |sum, value| sum + value);
    /// assert_eq!(total, 49_995_000);
    /// ```
    pub fn iter_buffered<const BLOCK: usize>(&self) -> iter::Iter<'_, BLOCK, T> {
        iter::Iter::new(self)
    }
}

// `Shrewd` is a thin wrapper: every operation goes to the representation of its value type.
impl<T: Element> Container for Shrewd<T> {
    type Value = T;

    #[inline(always)]
    fn pack(v: Vec<T>) -> Self {
        Shrewd(T::Repr::pack(v))
    }

    #[inline(always)]
    fn get(&self, index: usize) -> Option<T> {
        self.0.get(index)
    }

    #[inline(always)]
    fn memory_size(&self) -> usize {
        self.0.memory_size()
    }

    #[inline(always)]
    fn len(&self) -> usize {
        self.0.len()
    }

    #[inline(always)]
    fn encoding(&self) -> Encoding {
        self.0.encoding()
    }

    #[inline(always)]
    fn to_bytes(&self) -> Vec<u8> {
        self.0.to_bytes()
    }

    #[inline(always)]
    fn from_bytes(data: &[u8]) -> Result<Self, DecodeError> {
        T::Repr::from_bytes(data).map(Shrewd)
    }

    #[inline(always)]
    fn decode_into(&self, start: usize, out: &mut [T]) -> usize {
        self.0.decode_into(start, out)
    }
}

/// Compresses a vector, taking ownership of it. This is the same as [`Shrewd::pack`].
///
/// ```
/// use shrewd_rs::Shrewd;
///
/// let values: Vec<i64> = vec![10, 20, 30];
/// let packed: Shrewd = values.into();
/// assert_eq!(packed.get(1), Some(20));
///
/// // `values` has been moved into `packed` and can no longer be used.
/// // Clone it first if you still need it: `Shrewd::from(values.clone())`.
/// ```
impl<T: Element> From<Vec<T>> for Shrewd<T> {
    fn from(values: Vec<T>) -> Self {
        Shrewd::pack(values)
    }
}

/// Collects an iterator into a `Shrewd`.
///
/// `pack` needs all the values before it can choose an encoding, so the values are first
/// collected into a `Vec<T>` and then packed. This costs the same as building the vector
/// yourself and calling [`Shrewd::pack`].
///
/// Collecting from an iterator that borrows a vector, such as `values.iter().copied()`, keeps
/// the original vector alive, so memory peaks at two full copies plus the packed result. Use
/// `values.into_iter()` instead when you no longer need the vector: its buffer is reused, so no
/// extra copy is made.
///
/// ```
/// use shrewd_rs::Shrewd;
///
/// // From any iterator of i64 values.
/// let packed: Shrewd = (0..1_000).map(|x| x * 3).collect();
/// assert_eq!(packed.get(10), Some(30));
///
/// // From a vector you no longer need, without an extra copy.
/// let values: Vec<i64> = vec![5, 6, 7];
/// let packed: Shrewd = values.into_iter().filter(|&x| x != 6).collect();
/// assert_eq!(packed.len(), 2);
/// ```
impl<T: Element> FromIterator<T> for Shrewd<T> {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        Shrewd::pack(iter.into_iter().collect())
    }
}

/// What a `Shrewd<i64>` holds, and what a `FloatContainer` keeps its integers in: `i64` values in
/// one of the four encodings.
#[derive(Debug)]
pub enum IntContainer {
    Size(SizeEncoding),
    Offset(OffsetEncoding),
    Dictionary(DictionaryEncoding),
    Constant(ConstantEncoding),
}

#[derive(Debug)]
pub struct SizeEncoding {
    pub(crate) data: Vec<u8>,
    pub(crate) data_size: DataSize,
}

#[derive(Debug)]
pub struct OffsetEncoding {
    pub(crate) data: Vec<u8>,
    pub(crate) data_size: DataSize,
    pub(crate) center: i64,
}

#[derive(Debug)]
pub struct DictionaryEncoding {
    pub(crate) data: Vec<u8>,
    pub(crate) unique_values: Vec<i64>,
    pub(crate) index_size: IndexSize,
}

#[derive(Debug)]
pub struct ConstantEncoding {
    pub(crate) data: i64,
    pub(crate) length: usize,
}

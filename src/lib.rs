//! `shrewd-rs` stores a `Vec<i64>` or a `Vec<f64>` in a smaller form that you can still read
//! by index.
//!
//! Call [`Shrewd::pack`] with your values. It measures the data and picks the smallest of four
//! encodings:
//!
//! * **Size** stores every value in the smallest whole-byte width that fits all of them
//!   (1, 2, 4 or 8 bytes).
//! * **Offset** stores each value as its distance from the middle of the range, which works well
//!   when the values sit in a narrow band far from zero.
//! * **Dictionary** stores each distinct value once, plus a small index for every element. It is
//!   only used when fewer than half of the values are distinct, because reading through the
//!   table is slower than reading a value directly.
//! * **Constant** stores the value once, with the number of elements, when every element has the
//!   same value. Its memory use does not grow with the number of elements.
//!
//! Every element keeps a fixed position, so reading one element by index takes the same time
//! no matter where it is.
//!
//! `f64` values are turned into integers and packed by the same encodings: their decimal digits
//! when every value is a short decimal, such as a price (19.99 is stored as 1999 with 2 places),
//! and their bit patterns otherwise. Either way every value comes back with exactly its bits.
//!
//! ```
//! use shrewd_rs::Shrewd;
//!
//! let packed = Shrewd::pack(vec![1_000_000, 1_000_005, 1_000_010]);
//!
//! assert_eq!(packed.get(1), Some(1_000_005));
//! assert_eq!(packed.len(), 3);
//! assert_eq!(packed.iter().sum::<i64>(), 3_000_015);
//! ```
//!
//! The crate has no dependencies and contains no `unsafe` code.

#![forbid(unsafe_code)]

mod shrewd;

pub use shrewd::errors::DecodeError;
pub use shrewd::iter::{DEFAULT_BLOCK_SIZE, Iter};
pub use shrewd::{CompressorType, Element, Shrewd};

// Runs the README's code blocks as doc tests, so its examples can't fall out of date.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

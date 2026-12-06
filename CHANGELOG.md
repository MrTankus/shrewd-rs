# Changelog

All notable changes to this crate are listed here. Versions follow [Semantic Versioning](https://semver.org/); before 1.0, a breaking change raises the minor version (0.1 → 0.2).

## [0.2.0] - Unreleased

### Added

- **`f64` support.**
  - **What:** `Shrewd<f64>` has the same methods as `Shrewd<i64>`.
  - **Decimals:** when every value is a decimal with at most 18 places, such as a price, each value is stored as its digits: 19.99 becomes 1999 with 2 places. Prices from 0.01 to 299.99 take 2 bytes each instead of 8. A decimal's integer must be below 2^51 (about 2.25 × 10^15), so decimals have up to 15 significant digits, or 16 when the digits, read as one number, are below 2.25 × 10^15.
  - **Bit patterns** otherwise: they still compress when the values are close together or few.
  - **Exact:** every value comes back with exactly its bits, including `-0.0`, infinities and NaNs with their payloads.
- **The `Element` trait:** the value types a `Shrewd` can hold, `i64` and `f64`. It is sealed: it can be named in generic code, but not implemented outside this crate.
- **A Constant encoding** (`Encoding::Constant`) for vectors where every value is the same. It stores the value once with the count, so its memory use does not grow with the length.
- **Two `DecodeError` variants:**
  - `WrongValueType { expected, found }`: the bytes hold the other value type, such as `f64` bytes read as `Shrewd<i64>`. Match it with `..`, because fields may be added;
  - `InvalidFloatScale(u8)`: the byte that says how `f64` values were stored is not a known value.

  `DecodeError` is `#[non_exhaustive]`, so these additions are not breaking.

### Changed (breaking)

- **"Compressor" is renamed to "encoding"** ([#13](https://github.com/MrTankus/shrewd-rs/issues/13)), so the code uses the same word as the docs and the byte format. Old names were not kept as deprecated aliases. Search and replace:

  | 0.1.0 | 0.2.0 |
  | :--- | :--- |
  | `CompressorType` | `Encoding` |
  | `Shrewd::compressor_type()` | `Shrewd::encoding()` |
  | `DecodeError::InvalidCompressorType(u8)` | `DecodeError::InvalidEncoding(u8)` |

  The variants `Size`, `Offset` and `Dictionary` and their values (1–3) are unchanged; `Constant` (4) is new.
- **`Shrewd` is generic: `Shrewd<T: Element = i64>`.** A plain `Shrewd` still means `Shrewd<i64>`, so code that names the type is unaffected.
- **`Iter` has a value-type parameter: `Iter<'a, BLOCK, T = i64>`.** It comes after `BLOCK`, so `Iter<'_, 1024>` still compiles.
- **Some code needs a type annotation,** because Rust doesn't use a default type parameter to infer a type. Any call where `pack`, `from` or `from_bytes` was the only thing that fixed the value type now fails to compile with error E0283. For example:
  - `let packed = Shrewd::pack(Vec::new());`
  - `let packed = Shrewd::pack(Vec::with_capacity(n));`
  - `let packed = Shrewd::pack(line.split(',').map(|s| s.parse().unwrap()).collect());`
  - `let packed = Shrewd::from(vec![]);`
  - `let packed = Shrewd::from_bytes(&bytes)?;`, when nothing else fixes the type.

  Name the type instead: `Shrewd::<i64>::from_bytes(&bytes)?`, or `let packed: Shrewd = ...`. Code whose values fix the type, such as `Shrewd::pack(vec![1, 2, 3])`, compiles as before.
- **Vectors where every value is the same now report `Encoding::Constant`,** including 1-element vectors. Their `memory_size()` is now a small fixed size. Code that matched on the other three encodings needs to handle `Constant`. The enum was already `#[non_exhaustive]`, so a `_` arm already covers it.
- **`Debug` output** names the new internal types, such as `SizeEncoding` instead of `SizeCompressor`. Don't rely on its format.

### Byte Format

- **Still version 1.** Bytes written by 0.1.0 read correctly in 0.2.0.
- **0.1.0 can't read two kinds of bytes written by 0.2.0:**
  - Constant data: it reports `InvalidCompressorType(4)` (0.1.0's name for `InvalidEncoding`);
  - `f64` data: it reports `InvalidCompressorType(5)`.
- **The `f64` layout:**
  - one extra byte after the version and the `f64` marker, holding the number of decimal places (0–18), or 255 for bit patterns;
  - then the integers, in the same layout as `i64` data.
- **The element count of Constant data is not checked against the input,** because the value is stored only once, so any count is valid. Damaged bytes can claim billions of elements: check `len()` before collecting data from an untrusted source.

### Fixed

- **`pack` grows the dictionary's hash table less often.** It no longer grows the table to look up a value the table already holds, or to try a value that the limit on distinct values rejects. This saves memory and time when a dictionary turns out not to pay off.

### Other

- **MSRV:** still Rust 1.88.
- **Published files:** only the source, the README, `BENCHMARKS.md`, this changelog and the license files are published.

## [0.1.0]

Initial release: compressed `i64` vectors with Size, Offset and Dictionary encodings, random access, iteration, and `to_bytes`/`from_bytes`.

[0.2.0]: https://github.com/MrTankus/shrewd-rs/compare/83917e6...HEAD
[0.1.0]: https://github.com/MrTankus/shrewd-rs/tree/83917e6

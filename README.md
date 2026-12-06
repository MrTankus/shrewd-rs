# shrewd 🦊

`shrewd` stores a `Vec<i64>` in up to 8× less memory (in a fixed 56 bytes when every value is the same) and still lets you read any element by index. It looks at your data, picks the most compact of four encodings, and keeps every value at a fixed position, so a lookup reads one known place in memory (plus one table read for data with few distinct values).

It also stores a `Vec<f64>` as `Shrewd<f64>`, bit for bit. Decimal data such as prices or sensor readings takes 1–2 bytes per value instead of 8: see [Floating-Point Values](#-floating-point-values).

The trade-off: each read costs a little more CPU work than reading a `Vec<i64>`, in exchange for much less memory. When the memory saving changes where your data lives (in a faster cache level, or in RAM instead of on disk), `shrewd` is faster than a `Vec<i64>` as well as smaller. When it doesn't, a `Vec<i64>` is faster.

```rust
use shrewd_rs::Shrewd;

let packed = Shrewd::pack(vec![1_000_000, 1_000_005, 1_000_010]);

assert_eq!(packed.get(1), Some(1_000_005));
assert_eq!(packed.len(), 3);
println!("{} bytes, stored as {}", packed.memory_size(), packed.encoding());
```

No dependencies, no `unsafe` code.

---

## 🎯 Is shrewd Right for You?

**How much memory it saves.** The saving depends on the range of the values and on how many of them are distinct: data with a narrow range or few distinct values saves up to 8×, data where every value is the same takes a fixed 56 bytes however long it is, and data with a wide range and mostly distinct values, such as hashes, saves nothing. In that worst case a `Shrewd` takes 32 bytes more than a `Vec<i64>`, a fixed cost that does not grow with the number of values.

**A good fit:**

* **Large read-only lookup tables** read by index, such as ID mappings, per-entity attributes, or the integer columns of a data snapshot. Once a `Vec<i64>` outgrows a cache level that the smaller `shrewd` copy still fits in, lookups are about 2× faster.
* **Caches and datasets limited by RAM.** 1 GiB holds 537 million to 1.07 billion values instead of 134 million.
* **Chunks and partitions in columnar storage.** A column that needs 64 bits across a whole table is often narrow inside one partition: timestamps in milliseconds in a 1-minute partition take 2 bytes instead of 8, and a column with one value per partition, such as the partition key, takes a fixed 56 bytes.
* **Bulk reads of data that does not fit in the cache.** Reading 1–2 bytes per value instead of 8 makes copying values out 3.5–6× faster (when built for the target CPU).
* **Storing and sending data.** The serialized form is as small as the data in memory, and the same on every platform.

**Not a good fit:**

* **Data that fits in the cache and is mostly scanned.** A `Vec<i64>` loop uses SIMD and is 2.3–5× faster.
* **Data that changes.** `shrewd` is read-only once packed.
* **Ranges you know when writing the code.** If all values fit in an `i16`, a `Vec<i16>` gives the same saving with no decoding at all.

The ratios come from one machine; see Performance below for a summary and [BENCHMARKS.md](BENCHMARKS.md) for the full measurements.

---

## 🚀 Getting Started

Add `shrewd-rs` to your `Cargo.toml`:

```toml
[dependencies]
shrewd-rs = "0.2.0"
```

Everything is available from the crate root: `Shrewd`, `Element`, `Encoding`, `DecodeError`, `Iter` and `DEFAULT_BLOCK_SIZE`.

```rust
use shrewd_rs::{Encoding, Shrewd};

fn main() {
    // A small, highly repetitive dataset of large values.
    let data: Vec<i64> = vec![
        i32::MIN as i64, i32::MIN as i64, i32::MIN as i64, i32::MIN as i64,
        i32::MAX as i64, i32::MAX as i64, i32::MAX as i64, i32::MAX as i64,
    ];

    // `pack` consumes the vector and picks the best encoding.
    let packed = Shrewd::pack(data);
    assert_eq!(packed.encoding(), Encoding::Dictionary);

    // Random access. `get` returns None past the end instead of panicking.
    assert_eq!(packed.get(0), Some(i32::MIN as i64));
    assert_eq!(packed.get(4), Some(i32::MAX as i64));
    assert_eq!(packed.get(8), None);

    assert_eq!(packed.len(), 8);
    println!("Footprint: {} bytes", packed.memory_size()); // heap + the Shrewd value itself
}
```

---

## 🏗 Building a Shrewd

There are three ways to build one. All of them take ownership of the input, because the encoding needs every value before it can be chosen.

| You have… | Use | Notes |
| :--- | :--- | :--- |
| A `Vec<i64>` | `Shrewd::pack(values)` or `values.into()` | The vector is moved in and freed once the result is built, so you never hold two full copies of the input. |
| An iterator of `i64` | `iter.collect::<Shrewd>()` | The values are collected into a temporary `Vec<i64>` first, then packed. |
| A slice (`&[i64]`) | `Shrewd::pack(slice.to_vec())` | There is no direct conversion from a slice, so the copy is visible in your code. |

```rust
use shrewd_rs::Shrewd;

// From a vector: `pack` and `into` are the same.
let packed = Shrewd::pack(vec![10, 20, 30]);
let also_packed: Shrewd = vec![10, 20, 30].into();
assert_eq!(packed.get(2), also_packed.get(2));

// From an iterator.
let squares: Shrewd = (0..100).map(|x| x * x).collect();
assert_eq!(squares.get(9), Some(81));
```

* **Pack once, read many times.** `pack` does all the analysis up front, and the result cannot be changed. To change values, decode them, change them, and pack again.
* **Collecting from a borrowed vector costs a full extra copy.** `values.iter().copied().collect::<Shrewd>()` leaves `values` in place, so memory peaks at the original, a temporary copy, and the packed result. If you no longer need the vector, use `values.into_iter()`: its buffer is reused, so no extra copy is made.
* **Empty input is valid.** It gives a `Shrewd` where `is_empty()` is `true`.

---

## 📖 Reading Data

| You want to… | Use | Notes |
| :--- | :--- | :--- |
| Read one element | `get(i)` | `Some(value)` or `None` past the end. Never panics on any index. |
| Loop over everything | `for v in &packed` | Easiest. Decodes 64 values at a time behind the scenes. |
| Sum, fold or reduce over everything | `packed.iter().fold(...)`, `.sum()`, `.for_each(...)` | Faster than a `for` loop, because it decodes whole blocks without per-value overhead. |
| The same, as fast as possible on a desktop CPU | `packed.iter_buffered::<1024>().fold(...)` | Larger blocks. Only faster when built for the target CPU; see Performance Tips. |
| Skip ahead | `packed.iter().skip(n)`, `.nth(n)` | Skipped values are not decoded, so this takes the same time for any `n`. `count()` and `last()` don't decode the skipped values either. |
| Decode a range into your own buffer | `packed.decode_into(start, &mut buf)` | No allocation. Returns how many values were written. |
| Get a plain `Vec<i64>` back | `packed.iter().collect::<Vec<_>>()` | One exact-size allocation, but 8 bytes per value again. |

```rust
use shrewd_rs::Shrewd;

let packed = Shrewd::pack((0..1_000).map(|x| 5_000_000 + x).collect());

// Iteration: works with every iterator adapter; `len()` is exact.
let mut evens = 0;
for value in &packed {
    if value % 2 == 0 {
        evens += 1;
    }
}
assert_eq!(evens, 500);
let total: i64 = packed.iter().sum();
assert_eq!(packed.iter().len(), 1_000);

// Bulk decode of a range into a reusable buffer: elements 100..164.
let mut buf = [0i64; 64];
let n = packed.decode_into(100, &mut buf);
assert_eq!(n, 64);
assert_eq!(buf[0], 5_000_100);

// Decode near the end: the count tells you how much is valid.
let n = packed.decode_into(990, &mut buf);
assert_eq!(n, 10);

// Streaming over everything in fixed-size chunks, with no allocation:
let mut start = 0;
loop {
    let n = packed.decode_into(start, &mut buf);
    if n == 0 {
        break;
    }
    // process &buf[..n]
    start += n;
}
```

`decode_into` reads `out.len()` values starting at `start`, or fewer if the data ends first. A `start` at or past `len()` returns `0`.

---

## 💾 Saving and Loading

```rust
use shrewd_rs::{DecodeError, Shrewd};

fn round_trip() -> Result<(), DecodeError> {
    let packed = Shrewd::pack(vec![10, 20, 30]);
    let bytes: Vec<u8> = packed.to_bytes();

    // The bytes can't tell the compiler the value type, so name it (`Shrewd` means `Shrewd<i64>`).
    let restored: Shrewd = Shrewd::from_bytes(&bytes)?;
    assert_eq!(restored.iter().collect::<Vec<_>>(), vec![10, 20, 30]);

    // Truncated or malformed input is reported, not panicked on.
    assert_eq!(Shrewd::<i64>::from_bytes(&bytes[..3]).err(), Some(DecodeError::UnexpectedEOF));
    Ok(())
}
```

* **The format is portable and versioned.** All numbers are little-endian and all lengths are 8-byte `u64`s, so bytes move freely between platforms, including 32-bit and 64-bit ones. The first byte is a format version (currently 1). If a future release changes the layout of existing data, it will change the version, so bytes from a different release are rejected instead of misread. A new encoding or value type gets a new tag under the same version instead, as Constant and `f64` did in 0.2.0: older releases reject it as an unknown encoding. The full layout is in the `to_bytes` documentation.
* **Decoding never panics.** Anything `from_bytes` accepts can be read with `get`, `iter` and `decode_into` without a panic, and lengths are checked against the real input before anything is allocated, so a damaged length can't trigger a huge allocation. The one exception is the element count of Constant data, which stores its value only once, so any count is valid: damaged bytes can claim billions of elements. Check `len()` before collecting data from an untrusted source. `from_bytes` can't detect damage that still forms valid data, such as a changed value, so add a checksum if the bytes travel over an unreliable channel.
* **For the smallest files,** run a general-purpose compressor such as zstd or LZ4 over the bytes (see Design Choices).

`from_bytes` returns a `DecodeError`:

| Variant | Meaning |
| :--- | :--- |
| `UnexpectedEOF` | The input ended before the encoded data did. |
| `UnsupportedVersion(u8)` | The bytes were written in a format version this release can't read. |
| `InvalidEncoding(u8)` | The encoding byte is not a known encoding, or bytes from one encoding were read as another. |
| `InvalidDataSize(u8)` | A width byte is not 1, 2, 4 or 8. |
| `InvalidDictionaryIndex(u64)` | A dictionary index points outside the dictionary, so the input is damaged. |
| `WrongValueType { expected, found }` | The bytes hold the other value type, such as `f64` bytes read as `Shrewd<i64>`. Match it with `..`, because fields may be added. |
| `InvalidFloatScale(u8)` | The byte that says how `f64` values were stored is not a known value. |

`DecodeError` implements `std::error::Error`, so `?` works with `Box<dyn Error>` and similar error types. New variants may be added in later releases, so a `match` on it needs a `_` arm.

---

## 🔢 Floating-Point Values

`Shrewd<f64>` works like `Shrewd<i64>`, with the same methods. `pack` turns the values into integers and stores them with the same four encodings:

* **Decimals.** When every value is a decimal with at most 18 places, each one is stored as its digits: 19.99 becomes 1999 with 2 places, and is read back as 1999 / 100. The integer must be below 2^51 (about 2.25 × 10^15), so decimals have up to 15 significant digits, or 16 when the digits, read as one number, are below 2.25 × 10^15.
* **Bit patterns** otherwise: each value is stored as its 64 bits. They still compress when the values are close together or few. For positive floats, each next larger `f64` has the next larger bit pattern, so values in a narrow range have bit patterns in a narrow range.

```rust
use shrewd_rs::{Encoding, Shrewd};

// Prices from 0.01 to 299.99 are 1 to 29,999 hundredths: 2 bytes each instead of 8.
let prices: Vec<f64> = (1..=29_999).map(|cents| cents as f64 / 100.0).collect();
let packed = Shrewd::pack(prices);
assert_eq!(packed.encoding(), Encoding::Size);
assert_eq!(packed.get(1_998), Some(19.99));
assert!(packed.memory_size() < 2 * 29_999 + 100);
```

| Floating-point data | Stored as | Bytes per value (`Vec<f64>`: 8) |
| :--- | :--- | :--- |
| Prices from 0.01 to 299.99 | 2 decimal places, `Size` | 2 |
| Temperatures in a 25° band, in tenths | 1 decimal place, `Offset` | 1 |
| One value everywhere (a default, all `NaN`) | `Constant` | 0 (a fixed 64 bytes in all) |
| Few distinct values (rates, thresholds, categories) | decimals or bits, `Dictionary` (or `Offset` for decimals in a narrow band) | 1–4 |
| Full-precision values close together (a few `f64` steps apart) | bit patterns, `Offset` | 1–4 |
| Anything else (computed values, measurements with full precision) | bit patterns at full width | 8, the same as a `Vec<f64>` |

* **Every value comes back exactly,** bit for bit. A value is only stored as a decimal if reading it back gives exactly its bits; `pack` checks every value. `-0.0` stays `-0.0`, and NaNs keep their sign and payload.
* **One value without a decimal form stores the whole vector as bit patterns.** NaN, an infinity, `-0.0`, or a value such as 1/3 has no decimal form. If your data marks missing values with NaN, the decimal saving is lost: the values then take 8 bytes each, unless they have few enough distinct values for a dictionary.
* **Reading a decimal costs one division** per value, on top of the integer read.
* **No extra memory while packing.** The values are turned into integers inside the input's own buffer. A `Shrewd<f64>` itself takes 64 bytes, 8 more than a `Shrewd<i64>`.
* **Bytes know their type.** `to_bytes` marks `f64` data, and reading it as `Shrewd<i64>` (or `i64` bytes as `Shrewd<f64>`) returns `DecodeError::WrongValueType` instead of wrong values.

---

## 🛠 How It Works

`Shrewd::pack` makes one pass over the input to find the minimum and the maximum. If they are equal, every value is the same, and it picks `Constant` straight away. Otherwise the minimum and maximum alone decide between `Size` and `Offset`. Only when a dictionary could still be smaller does it go on to count the distinct values: exactly, stopping as soon as there are too many. When the range needs more than 2 bytes, it first estimates the count (using HyperLogLog), so data with many distinct values never builds a large table. It then picks the encoding that uses the least memory, with one exception: `Dictionary` is only used when fewer than half of the values are distinct, because reading through its table is slower.

The encodings:

| Encoding | How it works | Best for | Stored as |
| :--- | :--- | :--- | :--- |
| **`Size`** | Truncation | Numbers that are simply small (ages, months, small IDs). | The narrowest of `i8`, `i16`, `i32`, `i64` that fits every value. |
| **`Offset`** | Midpoint offset (frame of reference) | Values in a narrow band anywhere on the number line (sensor readings, timestamps, IDs near a large base). | Each value minus the midpoint of the minimum and maximum, in the narrowest signed width that fits the range. |
| **`Dictionary`** | Palette encoding | Few distinct values, however large (status codes, categories). | A table of the distinct values, plus a `u8`/`u16`/`u32` index per element. |
| **`Constant`** | One value, repeated | Every value the same (a partition key inside its partition, a column that was never set). | The value once, plus the number of elements: no heap memory, however many elements there are. |

`encoding()` tells you which one was chosen. It prints as its name, so it works directly in logs. The choice cannot be set by the caller.

**Guarantees:**

* **Every value round-trips exactly:** every `i64` from `i64::MIN` to `i64::MAX`, and every `f64` bit for bit.
* **No hidden copies.** Peak memory while packing is the input plus the output. When the range needs 2 bytes or more, `pack` also builds a temporary lookup table of 8–16 bytes per distinct value (at least 4 KiB); with a 2-byte range it stops at 257 values. When the range needs more than 2 bytes, it also uses a 4 KiB estimator, and builds the table only if the estimate allows a dictionary. `memory_size()` reports the exact footprint, and the benchmark suite checks it against an allocator counter.
* **No vtable on the read path.** `Shrewd` wraps a private `enum` instead of a `Box<dyn Trait>`.
* **No `unsafe` code and no dependencies.** Third-party crates are used only for tests and benchmarks.

**Going deeper:**
* [docs/PACKING.md](docs/PACKING.md) walks through every decision `pack` makes, for `i64` and `f64`, with flowcharts.
* [docs/STRUCTURE.md](docs/STRUCTURE.md) shows how the types fit together.

### 🧭 Design Choices

* **Whole-byte widths, on purpose.** Values and dictionary indices are stored in 1, 2, 4 or 8 bytes, so reading one is a single load with no bit shifting. Packing to the exact number of bits (as Parquet or FastLanes do) would save more space but make every read do more work.
* **Compression of the bytes is left to you.** `shrewd` does the lightweight, random-access part. For storage or transfer, run a general-purpose compressor such as zstd or LZ4 over `to_bytes()` if you want the smallest size. Byte-aligned data suits these encodings well, because unused high bytes and repeated patterns are what they remove.
* **Read-only.** A packed vector never changes, which keeps the encodings simple and every read free of locking or bookkeeping.

---

## ⚡ Performance

### Performance Tips

* **Choose the read method by access pattern.** Use `get` for a few elements, `iter().fold` / `sum` / `for_each` for full scans, and `decode_into` for streaming with a fixed buffer. A plain `for` loop is convenient but slower, because it pulls values one at a time.
* **Pick the iterator block size for your environment.**
  * `iter()` decodes 64 values at a time (512 bytes of stack), which is safe on small embedded stacks and cheap to start.
  * On desktop and server CPUs built for the target CPU (below), `iter_buffered::<1024>()` makes `fold`-style scans 1.5–1.7× faster. In a default build it is slightly slower than `iter()`. It takes 8 KiB of stack and is slower to start, so keep `iter()` for short reads such as `take` or `find`.
  * A block size of 0 does not compile.
* **Build for your CPU when scan speed matters.** The decode loops auto-vectorize. With `-C target-cpu=native` (or a specific `-C target-cpu=...` for your deployment hardware), bulk decoding of `Size` and `Offset` data runs 4–5× faster than the baseline x86-64 build. `Dictionary` data gains little, because every value needs a lookup in its table:
  ```sh
  RUSTFLAGS="-C target-cpu=native" cargo build --release
  ```
  Only use `native` for binaries that run on the machine they're built on.
* **Use a release profile like this one** in your root `Cargo.toml` for the best code generation:
  ```toml
  [profile.release]
  opt-level = 3
  lto = true
  codegen-units = 1
  panic = "abort"
  ```

### Speed Compared with `Vec<i64>`

A rough summary of the measurements. Timings depend on the machine and the build. [BENCHMARKS.md](BENCHMARKS.md) has the full tables, the machine they were measured on, and how to run them yourself.

| Situation | `shrewd` compared with `Vec<i64>` |
| :--- | :--- |
| Random lookups, both fit in the same cache level | 1.1–2× slower (about 3 ns against 2.5 ns per lookup in L1) |
| Random lookups, `shrewd` fits in a faster cache level than the `Vec<i64>` | about 2× faster (4.2–4.7 ns against 10.3 ns at 262,144 values) |
| Random lookups in main memory | about the same for single lookups, about 1.2× slower for independent reads |
| Full scans of data in the cache, default build | 2.3–5× slower (`iter().fold` is the fastest way to scan) |
| Bulk reads from main memory, native build | 3.5–6× faster for `Size` and `Offset`, about the same for `Dictionary` |
| `pack` | 1.7–3.0 G values/s for `Size` and `Offset`, 80–400 M values/s for `Dictionary` |

### Memory

These numbers are exact: they follow from the encoding rules and are checked against an allocator counter, so they don't depend on the machine.

**Values that fit in a given amount of memory:**

| | `Vec<i64>` | Small numbers | Narrow band | Few distinct values |
| :--- | ---: | ---: | ---: | ---: |
| Bytes per value | 8 | 2 | 1 | 1 |
| Number of elements in 48 KiB | 6,141 | 24,548 | 49,096 | 48,968 |
| Number of elements in 1 MiB | 131,069 | 524,260 | 1,048,520 | 1,048,392 |
| Number of elements in 1 GiB | 134 M | 537 M | 1.07 B | 1.07 B |

The three datasets are described in [BENCHMARKS.md](BENCHMARKS.md#datasets). How many bytes a value needs depends on your data: it is the smallest whole-byte width that fits the range (or the number of distinct values). Data gets no saving only when it has many distinct values and a range wider than about 4.3 billion (2³²), such as hashes.

**Chunks and partitions in columnar storage.** Columnar file formats and databases load and spill data in chunks, usually per partition. `shrewd` stores each chunk relative to the middle of its own range, so a column that is wide across the table but narrow inside a partition packs well:

| Column inside one partition | Range | Bytes per value (`Vec<i64>`: 8) |
| :--- | ---: | ---: |
| Timestamps in milliseconds, 1-minute partition | 60,000 | 2 |
| Timestamps in seconds, 1-hour partition | 3,600 | 2 |
| Timestamps in milliseconds, 1-day partition | 86.4 M | 4 |
| IDs in a range partition of 200 IDs | 200 | 1 |
| The partition key column itself | 0 (one value) | 0 (a fixed 56 bytes in all) |

A chunk of 4,096 values in a range of 251 takes 4.05 KiB in `shrewd` and 32.02 KiB in a `Vec<i64>`. The fixed cost per chunk is 56 bytes in memory (a `Vec<i64>` takes 24) and 11–19 bytes when serialized, plus 8 bytes per distinct value for data with few distinct values. The exception is hash partitioning: hashed IDs are spread over the whole 64-bit range in every partition and are almost all distinct, so they get no saving.

---

## ⚠️ Limitations

* **Packing Dictionary data is the slowest path** (4–40× slower than `Size` or `Offset`, and slower with more distinct values), because every value is looked up in a hash table to find its index.
* **`i64` and `f64` only.**
* **A single NaN, infinity or `-0.0` stores all of a vector's `f64` values as bit patterns,** which usually means 8 bytes per value.
* **Requires `std`** (`no_std` support is planned).

## 🤝 Contributing

Bug reports, fixes, benchmark results from new hardware and new features are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md) for how to propose a change and what a pull request needs.

## 📜 License

Licensed under the [Apache License, Version 2.0](https://www.apache.org/licenses/LICENSE-2.0).

# shrewd benchmarks

These are the full measurements behind the summary in the [README](README.md#-performance). Timings depend on the machine and on the build, so use them as a guide and run the benchmarks on your own hardware before relying on a number.

## Machine and build

Results are given for two machines. Each section below shows the AMD table first, then the Apple one.

| | AMD Ryzen 9 9900X | Apple M5 Max |
| :--- | :--- | :--- |
| Date | 2026-11-22 | 2026-12-03 |
| CPU | 48 KiB L1d and 1 MiB L2 per core, 32 MiB L3 per CCD | 6 cores with 128 KiB L1d each and a shared 16 MiB L2, 12 cores with 64 KiB L1d each and a shared 8 MiB L2; no L3 |
| OS | Linux 7.0 | macOS 26.6.2 |
| Compiler | rustc 1.98.0 | rustc 1.100.1 |
| Code | before the fix for [#2](https://github.com/MrTankus/shrewd-rs/issues/2) | with the fix for [#2](https://github.com/MrTankus/shrewd-rs/issues/2) |
| Default build | `cargo bench` (release profile, baseline x86-64) | `cargo bench` (release profile, the target's default CPU, `apple-m1`) |
| Native build | `RUSTFLAGS="-C target-cpu=native" cargo bench` | the same command (`apple-m5`) |

When you update these numbers, update this table too.

## Running the benchmarks

```sh
cargo bench --bench runtime                           # all timings (several minutes)
cargo bench --bench runtime -- equal_elements         # one comparison
cargo bench --bench runtime -- equal_memory::get_latency
cargo bench --bench memory                            # exact memory use, compared with Vec<i64>
RUSTFLAGS="-C target-cpu=native" cargo bench --bench runtime   # native build
```

`cargo test --benches` checks that every benchmark runs. It is slow, because it still builds the largest datasets (up to 128 M values) without optimizations.

## What is measured

The benchmarks measure what it costs to keep data in `shrewd` instead of a `Vec<i64>`. Every read operation runs on both, in two comparisons:

* **Equal number of elements:** both hold the same values. This is the choice you actually make ("I have N values: which container?").
* **Equal memory:** both are filled to the same amount of memory (32 KiB, 512 KiB, 16 MiB and 128 MiB, sized to sit in L1, L2, L3 and main memory). Both then sit in the same cache level, so this shows the cost of decoding alone. The Apple M5 Max has no L3, and 16 MiB is exactly its largest L2, so the "L3" level there sits at the edge of the L2.

Each operation uses each container's natural API: `get(i)` for random reads and `get(i)` loops, `for` loops, `iter().fold` (plus `iter_buffered::<1024>().fold` for `shrewd`), copying values out in chunks of 1,024 (`decode_into` and `copy_from_slice`), and `collect`. `pack`, `to_bytes` and `from_bytes` are measured on their own, because a `Vec<i64>` has nothing equivalent.

### Datasets

Each encoding is measured on its own dataset, shaped so that `pack` picks it. The datasets use fixed random seeds, and every benchmark checks that the expected encoding was chosen. A `Vec<i64>` uses 8 bytes per value and runs at the same speed whatever the values are, so one dataset is enough for it. Where a cell below shows a range, it covers the three read datasets.

| Dataset | Values | Encoding | Bytes per value |
| :--- | :--- | :--- | ---: |
| Small numbers | uniform in ±30,000 (the `i16` range) | `Size` | 2 |
| Narrow band | `i64` values within a range of 251 around 10¹² | `Offset` | 1 |
| Few distinct values | 16 distinct, widely spread `i64` values | `Dictionary` | 1 |
| Many distinct values | widely spread `i64` values, about one distinct value per 8 (`pack` and memory benchmarks only) | `Dictionary` | 3–5 |
| One value | 10¹², repeated (see [Constant data](#constant-data)) | `Constant` | 0 |

## Equal number of elements

### Random lookups

Time per lookup, default build. Because the `shrewd` copy is smaller, it stays in a faster cache level for longer, so lookups are faster once the table outgrows the cache. On the Apple M5 Max the 16 MiB L2 still holds a 2 MiB `Vec<i64>`, so for independent reads `shrewd` only pulls ahead at 4.2 M values.

AMD Ryzen 9 9900X:

| Values | `Vec<i64>` memory | `shrewd` memory | `Vec<i64>` single lookup | `shrewd` single lookup | `Vec<i64>` independent reads | `shrewd` independent reads |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| 4,096 | 32 KiB | 4–8 KiB | 2.5 ns | 2.7–3.2 ns | 0.7 ns | 1.1–1.5 ns |
| 262,144 | 2 MiB | 256–512 KiB | 10.3 ns | 4.2–4.7 ns | 2.6 ns | 1.2–1.5 ns |
| 4.2 M | 32 MiB | 4–8 MiB | 62 ns | 14–31 ns | 8.5 ns | 4.9–7.2 ns |
| 67 M | 512 MiB | 64–128 MiB | 96 ns | 85–90 ns | 10.5 ns | 12.0–13.3 ns |

Apple M5 Max:

| Values | `Vec<i64>` memory | `shrewd` memory | `Vec<i64>` single lookup | `shrewd` single lookup | `Vec<i64>` independent reads | `shrewd` independent reads |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| 4,096 | 32 KiB | 4–8 KiB | 3.0 ns | 2.8–3.7 ns | 0.52 ns | 0.79–0.93 ns |
| 262,144 | 2 MiB | 256–512 KiB | 7.2 ns | 4.1–5.0 ns | 0.63 ns | 0.85–0.96 ns |
| 4.2 M | 32 MiB | 4–8 MiB | 77 ns | 9.6–15.7 ns | 3.0 ns | 1.1–1.8 ns |
| 67 M | 512 MiB | 64–128 MiB | 114 ns | 93–105 ns | 4.7 ns | 5.0–6.6 ns |

A *single lookup* waits for each read before starting the next one, which is how most code reads a value and uses it. *Independent reads* let the CPU run many reads at the same time. Both include the cost of computing a random index.

### Bulk reads

Time per value, native build. `shrewd` reads 1–2 bytes per value from memory instead of 8, which outweighs the decoding work once the data does not fit in the cache. On the Apple M5 Max, copying out is faster than with a `Vec<i64>` at every size, but the high memory bandwidth keeps a `Vec<i64>` sum ahead even at 67 M values.

AMD Ryzen 9 9900X:

| Values | `Vec<i64>` copy out | `shrewd` copy out (`decode_into`) | `Vec<i64>` sum | `shrewd` sum (`iter_buffered::<1024>`) |
| :--- | ---: | ---: | ---: | ---: |
| 4,096 | 0.04 ns | 0.03 ns (0.20 ns\*) | 0.02 ns | 0.06 ns (0.23 ns\*) |
| 262,144 | 0.06 ns | 0.03 ns (0.20 ns\*) | 0.05 ns | 0.05 ns (0.22 ns\*) |
| 4.2 M | 0.13 ns | 0.03 ns (0.20 ns\*) | 0.06 ns | 0.05 ns (0.21 ns\*) |
| 67 M | 0.18 ns | 0.03–0.05 ns (0.20 ns\*) | 0.14 ns | 0.06 ns (0.21 ns\*) |

Apple M5 Max:

| Values | `Vec<i64>` copy out | `shrewd` copy out (`decode_into`) | `Vec<i64>` sum | `shrewd` sum (`iter_buffered::<1024>`) |
| :--- | ---: | ---: | ---: | ---: |
| 4,096 | 0.09 ns | 0.06 ns (0.23 ns\*) | 0.06 ns | 0.12 ns (0.32 ns\*) |
| 262,144 | 0.11 ns | 0.06–0.07 ns (0.24 ns\*) | 0.07 ns | 0.11–0.12 ns (0.30 ns\*) |
| 4.2 M | 0.11 ns | 0.06–0.07 ns (0.24 ns\*) | 0.08 ns | 0.11–0.12 ns (0.30 ns\*) |
| 67 M | 0.11 ns | 0.06–0.07 ns (0.24 ns\*) | 0.09 ns | 0.11–0.12 ns (0.29 ns\*) |

\* Data with few distinct values. Each value needs a lookup in the table of distinct values, so it reads more slowly.

### Scans of data in the cache

Time per value for 262,144 values, default build. Element-by-element loops cannot use SIMD on `shrewd` the way they can on a `Vec<i64>`.

AMD Ryzen 9 9900X:

| Scan | `Vec<i64>` | `shrewd` |
| :--- | ---: | ---: |
| `for` loop | 0.09 ns | 0.38–0.40 ns |
| `iter().fold` | 0.09 ns | 0.21–0.26 ns |
| `get(i)` for every index | 0.09 ns | 0.36–0.37 ns |
| `collect` into a new `Vec<i64>` | 0.11 ns | 0.56–0.58 ns |

Apple M5 Max:

| Scan | `Vec<i64>` | `shrewd` |
| :--- | ---: | ---: |
| `for` loop | 0.07 ns | 0.28–0.51 ns |
| `iter().fold` | 0.07 ns | 0.14–0.29 ns |
| `get(i)` for every index | 0.07 ns | 0.43–0.46 ns |
| `collect` into a new `Vec<i64>` | 0.12 ns | 0.78–1.0 ns |

### Constant data

Measured on the Apple M5 Max only, on 2026-12-04, default build. The `Vec<i64>` numbers in this section come from the same session, so the two columns compare directly. The AMD Ryzen 9 9900X has not been measured with Constant data yet.

A `Constant` holds no data, only the value and the number of elements, so it takes 56 bytes in all and never reads memory. A lookup takes the same time at every size:

| Values | `Vec<i64>` single lookup | `Constant` single lookup | `Vec<i64>` independent reads | `Constant` independent reads |
| :--- | ---: | ---: | ---: | ---: |
| 4,096 | 3.0 ns | 1.1 ns | 0.52 ns | 0.87 ns |
| 262,144 | 7.3 ns | 1.1 ns | 0.59 ns | 0.57 ns |
| 4.2 M | 73 ns | 1.1 ns | 3.0 ns | 0.57 ns |
| 67 M | 115 ns | 1.1 ns | 4.6 ns | 0.87 ns |

Scans are another matter. Iteration still copies the value into its block buffer and reads it back, so scans are slower than a `Vec<i64>` that sits in the cache, as with the other encodings. Copying values out with `decode_into` is a plain fill, and is faster from 262,144 values up. Time per value, from 4,096 to 67 M values:

| Scan | `Vec<i64>` | `Constant` |
| :--- | ---: | ---: |
| `for` loop | 0.05–0.09 ns | 0.28 ns |
| `iter().fold` | 0.05–0.09 ns | 0.11–0.12 ns |
| `iter_buffered::<1024>().fold` | 0.05–0.09 ns | 0.11–0.12 ns |
| Copy out in chunks | 0.09–0.11 ns | 0.06–0.11 ns |
| `collect` into a new `Vec<i64>` | 0.07–0.12 ns | 0.61–0.74 ns |

`get(i)` for every index is not shown: the compiler sees that the loop adds the same value `len` times and removes the loop, so the benchmark measures nothing.

### Default and native builds

Time per value for 4.2 M values. The Apple M5 Max's default build already targets `apple-m1`, so a native build changes little there.

AMD Ryzen 9 9900X:

| Operation | `Vec<i64>`, default build | `shrewd`, default build | `Vec<i64>`, native build | `shrewd`, native build |
| :--- | ---: | ---: | ---: | ---: |
| `for` loop | 0.10 ns | 0.38–0.40 ns | 0.07 ns | 0.24–0.40 ns |
| `iter().fold` (blocks of 64) | 0.10 ns | 0.21–0.26 ns | 0.05 ns | 0.09–0.26 ns |
| `get(i)` for every index | 0.10 ns | 0.36–0.37 ns | 0.07 ns | 0.36 ns |
| Copy out in chunks | 0.13 ns | 0.17–0.20 ns | 0.13 ns | 0.03–0.20 ns |
| `collect` into a new `Vec<i64>` | 1.13 ns | 1.34–1.37 ns | 1.11 ns | 1.20–1.41 ns |

Apple M5 Max:

| Operation | `Vec<i64>`, default build | `shrewd`, default build | `Vec<i64>`, native build | `shrewd`, native build |
| :--- | ---: | ---: | ---: | ---: |
| `for` loop | 0.08 ns | 0.29–0.50 ns | 0.08 ns | 0.28–0.49 ns |
| `iter().fold` (blocks of 64) | 0.08 ns | 0.14–0.29 ns | 0.08 ns | 0.14–0.28 ns |
| `get(i)` for every index | 0.08 ns | 0.44–0.47 ns | 0.08 ns | 0.44–0.47 ns |
| Copy out in chunks | 0.11 ns | 0.06–0.25 ns | 0.11 ns | 0.06–0.24 ns |
| `collect` into a new `Vec<i64>` | 0.12 ns | 0.79–0.99 ns | 0.12 ns | 0.78–1.1 ns |

## Equal memory

Constant data is not part of this comparison. It takes no memory per element, so it cannot be filled to a memory budget, and it never leaves the L1 however many values it holds.

Both containers in the same cache level, so this is the decoding cost alone. Time per value, default build unless noted.

AMD Ryzen 9 9900X:

| Operation | Level | `Vec<i64>` | `shrewd` |
| :--- | :--- | ---: | ---: |
| Single lookup | L1 | 2.5 ns | 2.7–3.2 ns |
| | L2 | 4.5 ns | 4.7–5.3 ns |
| | L3 | 23 ns | 36–74 ns¹ |
| | Main memory | 89 ns | 89–90 ns |
| Independent reads | L1 | 0.7 ns | 1.1–1.5 ns |
| | L2 | 0.7 ns | 1.3–1.5 ns |
| | Main memory | 9.1 ns | 13.2–13.9 ns |
| Copy out in chunks (native build) | L1 | 0.03 ns | 0.04–0.20 ns |
| | L3 | 0.06 ns | 0.03–0.19 ns |
| | Main memory | 0.18 ns | 0.03–0.19 ns |

¹ Noisy and not yet explained: `shrewd` was consistently slower here, but the size of the gap varied widely between runs.

Apple M5 Max:

| Operation | Level | `Vec<i64>` | `shrewd` |
| :--- | :--- | ---: | ---: |
| Single lookup | L1 | 3.0 ns | 2.8–3.9 ns |
| | L2 | 4.6 ns | 4.3–5.2 ns |
| | L3 (16 MiB) | 26–66 ns² | 33–52 ns² |
| | Main memory | 89–110 ns² | 98–109 ns² |
| Independent reads | L1 | 0.52 ns | 0.81–0.93 ns |
| | L2 | 0.59 ns | 0.87–0.94 ns |
| | Main memory | 4.2 ns | 5.0–6.8 ns |
| Copy out in chunks (native build) | L1 | 0.10 ns | 0.06–0.25 ns |
| | L3 (16 MiB) | 0.11 ns | 0.07–0.24 ns |
| | Main memory | 0.11 ns | 0.07–0.24 ns |

² The range covers three runs. 16 MiB is the size of the L2 itself, so how much of the data stays in the L2 changes from run to run; neither container was consistently faster.

## Encoding and serialization

Default build. AMD Ryzen 9 9900X:

| Operation | Result |
| :--- | :--- |
| `pack`, small numbers and narrow band | 1.7–3.0 G values/s |
| `pack`, few distinct values | 210–400 M values/s |
| `pack`, many distinct values | 80–170 M values/s (bound by the hash table) |
| `to_bytes` and `from_bytes` | 70–160 GB/s while the data is in cache; about 7 GB/s for very large data, where getting fresh memory pages from the OS dominates |
| Peak memory during `pack` | the input plus the output; when the range needs 2 bytes or more, plus a lookup table of 8–16 bytes per distinct value (at least 4 KiB) and, for wider ranges, a 4 KiB estimator |

Apple M5 Max:

| Operation | Result |
| :--- | :--- |
| `pack`, small numbers and narrow band | 2.4–5.2 G values/s |
| `pack`, few distinct values | 430–530 M values/s |
| `pack`, many distinct values | 118–146 M values/s (bound by the hash table) |
| `to_bytes` and `from_bytes` | 40–100 GB/s at every size, including 67 M values; `from_bytes` of Dictionary data is the slowest, at 40–54 GB/s |
| `pack`, one value (`Constant`) | 7.8–8.0 G values/s: only the pass that finds the minimum and the maximum (measured 2026-12-04) |
| `to_bytes` and `from_bytes`, `Constant` | about 3 ns at every size: 18 bytes, however many values |
| Peak memory during `pack` | the same as above; it does not depend on the machine |

## Reading the results

* **Noise.** Results for data around the L3 size can vary by 20–40% between runs. On the Apple M5 Max, the same holds for data around the 16 MiB L2 size.
* **Code layout.** Small decode loops can change speed by up to ±30% between builds even when their machine code is identical, because their position in the binary changes. A difference that size after an unrelated change is not a regression on its own; check it against a second build.
* **Comparing changes.** divan does not store results between runs. Save the output before and after a change on the same machine and compare the two:
  ```sh
  cargo bench --bench runtime > before.txt
  # make the change
  cargo bench --bench runtime > after.txt
  ```

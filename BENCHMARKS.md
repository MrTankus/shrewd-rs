# shrewd benchmarks

These are the full measurements behind the summary in the [README](README.md#-performance). Timings depend on the machine and on the build, so use them as a guide and run the benchmarks on your own hardware before relying on a number.

## Machine and build

Results are given for two machines. Each section below shows the AMD table first, then the Apple one.

| | AMD Ryzen 9 9900X | Apple M5 Max |
| :--- | :--- | :--- |
| Date | 2026-12-06 | 2026-12-06 |
| CPU | 48 KiB L1d and 1 MiB L2 per core, 32 MiB L3 per CCD | 6 cores with 128 KiB L1d each and a shared 16 MiB L2, 12 cores with 64 KiB L1d each and a shared 8 MiB L2; no L3 |
| OS | Linux 7.0 | macOS 26.6.2 |
| Compiler | rustc 1.98.0 | rustc 1.100.1 |
| Code | 0.2.0 (`eaddf78`), with the fix for [#2](https://github.com/MrTankus/shrewd-rs/issues/2) | 0.2.0 (`eaddf78`) |
| Power | not recorded | on battery, not in Low Power Mode |
| Default build | `cargo bench` (release profile, baseline x86-64) | `cargo bench` (release profile, the target's default CPU, `apple-m1`) |
| Native build | `RUSTFLAGS="-C target-cpu=native" cargo bench` | the same command (`apple-m5`) |

When you update these numbers, update this table too.

## Running the benchmarks

```sh
cargo bench --bench runtime                           # all timings (several minutes)
cargo bench --bench runtime -- equal_elements         # one comparison
cargo bench --bench runtime -- equal_memory::get_latency
cargo bench --bench runtime -- f64_equal_elements     # the same comparison for Shrewd<f64> and Vec<f64>
cargo bench --bench memory                            # exact memory use, compared with Vec<i64>
RUSTFLAGS="-C target-cpu=native" cargo bench --bench runtime   # native build
```

`cargo test --benches` checks that every benchmark runs. It is slow, because it still builds the largest datasets (up to 128 M values) without optimizations.

## What is measured

The benchmarks measure what it costs to keep data in `shrewd` instead of a `Vec<i64>`. Every read operation runs on both, in two comparisons:

* **Equal number of elements:** both hold the same values. This is the choice you actually make ("I have N values: which container?").
* **Equal memory:** both are filled to the same amount of memory (32 KiB, 512 KiB, 16 MiB and 128 MiB, sized to sit in L1, L2, L3 and main memory). Both then sit in the same cache level, so this shows the cost of decoding alone. The Apple M5 Max has no L3, and 16 MiB is exactly its largest L2, so the "L3" level there sits at the edge of the L2.

Each operation uses each container's natural API: `get(i)` for random reads and `get(i)` loops, `for` loops, `iter().fold` (plus `iter_buffered::<1024>().fold` for `shrewd`), copying values out in chunks of 1,024 (`decode_into` and `copy_from_slice`), and `collect`. `pack`, `to_bytes` and `from_bytes` are measured on their own, because a `Vec<i64>` has nothing equivalent.

`Shrewd<f64>` is compared with a `Vec<f64>` the same way, on its own datasets: see [Floating-point values](#floating-point-values).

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
| 4,096 | 32 KiB | 4–8 KiB | 2.5 ns | 2.7–3.2 ns | 0.66 ns | 1.3 ns |
| 262,144 | 2 MiB | 256–512 KiB | 8.4 ns | 4.2–4.8 ns | 2.4 ns | 1.3–1.4 ns |
| 4.2 M | 32 MiB | 4–8 MiB | 55 ns | 11–18 ns | 8.0 ns | 3.0–7.2 ns |
| 67 M | 512 MiB | 64–128 MiB | 93 ns | 84–87 ns | 10.5 ns | 13.7–15.1 ns |

Apple M5 Max:

| Values | `Vec<i64>` memory | `shrewd` memory | `Vec<i64>` single lookup | `shrewd` single lookup | `Vec<i64>` independent reads | `shrewd` independent reads |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| 4,096 | 32 KiB | 4–8 KiB | 3.0 ns | 3.0–3.9 ns | 0.55 ns | 0.82–0.89 ns |
| 262,144 | 2 MiB | 256–512 KiB | 7.7 ns | 4.4–5.0 ns | 0.63 ns | 0.84–0.90 ns |
| 4.2 M | 32 MiB | 4–8 MiB | 47 ns | 10–18 ns | 3.2 ns | 1.1–2.0 ns |
| 67 M | 512 MiB | 64–128 MiB | 117 ns | 92–103 ns | 4.6 ns | 5.7–6.7 ns |

A *single lookup* waits for each read before starting the next one, which is how most code reads a value and uses it. *Independent reads* let the CPU run many reads at the same time. Both include the cost of computing a random index.

### Bulk reads

Time per value, native build. `shrewd` reads 1–2 bytes per value from memory instead of 8, which outweighs the decoding work once the data does not fit in the cache. On the Apple M5 Max, copying out is faster than with a `Vec<i64>` at every size, but the high memory bandwidth keeps a `Vec<i64>` sum ahead even at 67 M values.

AMD Ryzen 9 9900X:

| Values | `Vec<i64>` copy out | `shrewd` copy out (`decode_into`) | `Vec<i64>` sum | `shrewd` sum (`iter_buffered::<1024>`) |
| :--- | ---: | ---: | ---: | ---: |
| 4,096 | 0.04 ns | 0.04 ns (0.21 ns\*) | 0.02 ns | 0.06 ns (0.23 ns\*) |
| 262,144 | 0.06 ns | 0.03 ns (0.21 ns\*) | 0.05 ns | 0.05 ns (0.22 ns\*) |
| 4.2 M | 0.09 ns | 0.03 ns (0.20 ns\*) | 0.07 ns | 0.05 ns (0.22 ns\*) |
| 67 M | 0.18 ns | 0.04 ns (0.20 ns\*) | 0.14 ns | 0.05–0.06 ns (0.22 ns\*) |

Apple M5 Max:

| Values | `Vec<i64>` copy out | `shrewd` copy out (`decode_into`) | `Vec<i64>` sum | `shrewd` sum (`iter_buffered::<1024>`) |
| :--- | ---: | ---: | ---: | ---: |
| 4,096 | 0.10 ns | 0.06 ns (0.25 ns\*) | 0.06 ns | 0.13 ns (0.32 ns\*) |
| 262,144 | 0.13 ns | 0.06–0.07 ns (0.25 ns\*) | 0.07 ns | 0.12 ns (0.30 ns\*) |
| 4.2 M | 0.11 ns | 0.06–0.07 ns (0.25 ns\*) | 0.08 ns | 0.12 ns (0.30 ns\*) |
| 67 M | 0.11 ns | 0.06–0.07 ns (0.25 ns\*) | 0.09 ns | 0.11–0.12 ns (0.30 ns\*) |

\* Data with few distinct values. Each value needs a lookup in the table of distinct values, so it reads more slowly.

### Scans of data in the cache

Time per value for 262,144 values, default build. Element-by-element loops cannot use SIMD on `shrewd` the way they can on a `Vec<i64>`.

AMD Ryzen 9 9900X:

| Scan | `Vec<i64>` | `shrewd` |
| :--- | ---: | ---: |
| `for` loop | 0.09 ns | 0.38–0.41 ns |
| `iter().fold` | 0.09 ns | 0.22–0.26 ns |
| `get(i)` for every index | 0.09 ns | 0.36–0.53 ns† |
| `collect` into a new `Vec<i64>` | 0.11 ns | 0.56–0.59 ns |

† `get(i)` on small-numbers data took 0.53 ns, up from 0.37 ns in the previous run, while the native build ran the same loop at 0.36 ns. This looks like the code-layout effect described in [Reading the results](#reading-the-results) rather than a real regression.

Apple M5 Max:

| Scan | `Vec<i64>` | `shrewd` |
| :--- | ---: | ---: |
| `for` loop | 0.07 ns | 0.30–0.52 ns |
| `iter().fold` | 0.07 ns | 0.14–0.39 ns |
| `get(i)` for every index | 0.07 ns | 0.40–0.49 ns |
| `collect` into a new `Vec<i64>` | 0.13 ns | 1.0–1.2 ns |

### Constant data

Default build, in the same session as the tables above on each machine.

A `Constant` holds no data, only the value and the number of elements, so it takes 56 bytes in all and never reads memory. A lookup takes the same time at every size.

AMD Ryzen 9 9900X:

| Values | `Vec<i64>` single lookup | `Constant` single lookup | `Vec<i64>` independent reads | `Constant` independent reads |
| :--- | ---: | ---: | ---: | ---: |
| 4,096 | 2.5 ns | 1.0 ns | 0.66 ns | 0.93 ns |
| 262,144 | 8.4 ns | 1.0 ns | 2.4 ns | 0.93 ns |
| 4.2 M | 55 ns | 1.0 ns | 8.0 ns | 0.93 ns |
| 67 M | 93 ns | 1.0 ns | 10.5 ns | 0.96 ns |

Apple M5 Max:

| Values | `Vec<i64>` single lookup | `Constant` single lookup | `Vec<i64>` independent reads | `Constant` independent reads |
| :--- | ---: | ---: | ---: | ---: |
| 4,096 | 3.0 ns | 1.2 ns | 0.55 ns | 0.94 ns |
| 262,144 | 7.7 ns | 1.2 ns | 0.63 ns | 0.93 ns |
| 4.2 M | 47 ns | 1.2 ns | 3.2 ns | 0.93 ns |
| 67 M | 117 ns | 1.2 ns | 4.6 ns | 0.93 ns |

Scans are another matter. Iteration still copies the value into its block buffer and reads it back, so scans are slower than a `Vec<i64>` that sits in the cache, as with the other encodings. Copying values out with `decode_into` is a plain fill, and is faster for larger data (from 4.2 M values on the AMD Ryzen 9 9900X, from 262,144 on the Apple M5 Max). Time per value, from 4,096 to 67 M values.

AMD Ryzen 9 9900X:

| Scan | `Vec<i64>` | `Constant` |
| :--- | ---: | ---: |
| `for` loop | 0.09–0.14 ns | 0.26 ns |
| `iter().fold` | 0.09–0.14 ns | 0.11–0.14 ns |
| `iter_buffered::<1024>().fold` | 0.09–0.14 ns | 0.15–0.17 ns |
| Copy out in chunks | 0.03–0.18 ns | 0.07 ns |
| `collect` into a new `Vec<i64>` | 0.07–1.11 ns | 0.42–1.29 ns |

Apple M5 Max:

| Scan | `Vec<i64>` | `Constant` |
| :--- | ---: | ---: |
| `for` loop | 0.06–0.09 ns | 0.29–0.30 ns |
| `iter().fold` | 0.06–0.09 ns | 0.12 ns |
| `iter_buffered::<1024>().fold` | 0.06–0.09 ns | 0.11–0.13 ns |
| Copy out in chunks | 0.09–0.13 ns | 0.06–0.10 ns |
| `collect` into a new `Vec<i64>` | 0.07–0.13 ns | 0.60–0.87 ns |

`get(i)` for every index is not shown: the compiler sees that the loop adds the same value `len` times and removes the loop, so the benchmark measures nothing.

### Default and native builds

Time per value for 4.2 M values. The Apple M5 Max's default build already targets `apple-m1`, so a native build changes little there.

AMD Ryzen 9 9900X:

| Operation | `Vec<i64>`, default build | `shrewd`, default build | `Vec<i64>`, native build | `shrewd`, native build |
| :--- | ---: | ---: | ---: | ---: |
| `for` loop | 0.09 ns | 0.38–0.41 ns | 0.06 ns | 0.24–0.40 ns |
| `iter().fold` (blocks of 64) | 0.09 ns | 0.22–0.26 ns | 0.07 ns | 0.09–0.26 ns |
| `get(i)` for every index | 0.09 ns | 0.36–0.53 ns† | 0.05 ns | 0.36 ns |
| Copy out in chunks | 0.09 ns | 0.17–0.21 ns | 0.09 ns | 0.03–0.20 ns |
| `collect` into a new `Vec<i64>` | 1.09 ns | 1.29–1.33 ns | 1.07 ns | 1.12–1.26 ns |

Apple M5 Max:

| Operation | `Vec<i64>`, default build | `shrewd`, default build | `Vec<i64>`, native build | `shrewd`, native build |
| :--- | ---: | ---: | ---: | ---: |
| `for` loop | 0.08 ns | 0.29–0.51 ns | 0.08 ns | 0.29–0.52 ns |
| `iter().fold` (blocks of 64) | 0.08 ns | 0.14–0.38 ns | 0.08 ns | 0.14–0.37 ns |
| `get(i)` for every index | 0.08 ns | 0.47–0.48 ns | 0.08 ns | 0.43–0.47 ns |
| Copy out in chunks | 0.11 ns | 0.07–0.25 ns | 0.11 ns | 0.06–0.25 ns |
| `collect` into a new `Vec<i64>` | 0.13 ns | 1.0–1.1 ns | 0.13 ns | 0.80–1.0 ns |

## Equal memory

Constant data is not part of this comparison. It takes no memory per element, so it cannot be filled to a memory budget, and it never leaves the L1 however many values it holds.

Both containers in the same cache level, so this is the decoding cost alone. Time per value, default build unless noted.

AMD Ryzen 9 9900X:

| Operation | Level | `Vec<i64>` | `shrewd` |
| :--- | :--- | ---: | ---: |
| Single lookup | L1 | 2.5 ns | 2.7–3.3 ns |
| | L2 | 4.2 ns | 4.4–4.9 ns |
| | L3 | 37–38 ns¹ | 32–49 ns¹ |
| | Main memory | 80 ns | 84–89 ns |
| Independent reads | L1 | 0.67 ns | 1.3 ns |
| | L2 | 0.71 ns | 1.3–1.5 ns |
| | Main memory | 9.1 ns | 13.8–15.7 ns |
| Copy out in chunks (native build) | L1 | 0.04 ns | 0.04–0.20 ns |
| | L3 | 0.06 ns | 0.03–0.19 ns |
| | Main memory | 0.17 ns | 0.04–0.19 ns |

¹ The range covers the default and the native build. This level is noisy: before the fix for [#2](https://github.com/MrTankus/shrewd-rs/issues/2), `shrewd` was consistently slower here (36–74 ns against 23 ns); now small numbers and narrow-band data are faster than a `Vec<i64>` and data with few distinct values is slower.

Apple M5 Max:

| Operation | Level | `Vec<i64>` | `shrewd` |
| :--- | :--- | ---: | ---: |
| Single lookup | L1 | 3.0 ns | 3.0–3.9 ns |
| | L2 | 4.6 ns | 4.6–5.6 ns |
| | L3 (16 MiB) | 26–28 ns² | 36–41 ns² |
| | Main memory | 89–92 ns² | 102–108 ns² |
| Independent reads | L1 | 0.55 ns | 0.82–0.94 ns |
| | L2 | 0.59 ns | 0.84–0.96 ns |
| | Main memory | 4.3 ns | 5.7–6.9 ns |
| Copy out in chunks (native build) | L1 | 0.07 ns | 0.06–0.25 ns |
| | L3 (16 MiB) | 0.10 ns | 0.07–0.25 ns |
| | Main memory | 0.11 ns | 0.07–0.25 ns |

² The range covers the default and the native build. 16 MiB is the size of the L2 itself, so how much of the data stays in the L2 changes from run to run. In this run `shrewd` was slower at this level; in an earlier run of three, neither container was consistently faster.

## Encoding and serialization

Default build. AMD Ryzen 9 9900X:

| Operation | Result |
| :--- | :--- |
| `pack`, small numbers and narrow band | 1.6–2.8 G values/s |
| `pack`, few distinct values | 340–400 M values/s |
| `pack`, many distinct values | 96–146 M values/s (bound by the hash table) |
| `to_bytes` and `from_bytes` | 80–160 GB/s while the data is in cache; `from_bytes` of Dictionary data is the slowest, at 44–55 GB/s. About 6–7 GB/s at 67 M values, where getting fresh memory pages from the OS dominates |
| `pack`, one value (`Constant`) | 2.9–4.4 G values/s: only the pass that finds the minimum and the maximum |
| `to_bytes` and `from_bytes`, `Constant` | about 8–9 ns at every size: 18 bytes, however many values |
| Peak memory during `pack` | the input plus the output; when the range needs 2 bytes or more, plus a lookup table of 8–16 bytes per distinct value (at least 4 KiB) and, for wider ranges, a 4 KiB estimator |

Apple M5 Max:

| Operation | Result |
| :--- | :--- |
| `pack`, small numbers and narrow band | 2.4–4.9 G values/s |
| `pack`, few distinct values | 430–530 M values/s |
| `pack`, many distinct values | 117–148 M values/s (bound by the hash table) |
| `to_bytes` and `from_bytes` | 70–100 GB/s at every size, including 67 M values; `from_bytes` of Dictionary data is the slowest, at 39–48 GB/s |
| `pack`, one value (`Constant`) | 7.3–7.4 G values/s: only the pass that finds the minimum and the maximum |
| `to_bytes` and `from_bytes`, `Constant` | about 3–5 ns at every size: 18 bytes, however many values |
| Peak memory during `pack` | the same as above; it does not depend on the machine |

## Floating-point values

Measured in the same sessions as the `i64` tables above. As there, each section shows the AMD table first, then the Apple one.

`Shrewd<f64>` is compared with a `Vec<f64>`, with the same operations and the same sizes as the `i64` comparison. `pack` turns each value into an integer: the digits of a decimal, or the value's 64 bits when it has no decimal form (see the [README](README.md#-floating-point-values)). Reading a decimal back costs one division per value, which is the main difference from the `i64` results.

### Datasets

| Dataset | Values | Stored as | Bytes per value |
| :--- | :--- | :--- | ---: |
| Prices | 0.01 to 299.99 | 2 decimal places, `Size` | 2 |
| Temperatures | 15.0 to 40.4, in tenths | 1 decimal place, `Offset` | 1 |
| Rates | 16 values from 0.0625 to 1.46875 | 5 decimal places, `Dictionary` | 1 |
| One value | 1234.5, repeated | 1 decimal place, `Constant` | 0 |
| Random | uniform in ±10⁶, every mantissa bit used | bit patterns, `Size` | 8 |
| Prices with NaN | 0.01 to 99,999.99, about one value in 1,000 NaN (`pack` only) | bit patterns, `Size` | 8 |
| Late NaN | the same prices, with a single NaN as the last value (`pack` only) | bit patterns, `Size` | 8 |
| Late raises | zeros, then 16 values that each need one more decimal place (`pack` only) | 18 decimal places, `Dictionary` | 1 |
| Many digits | 17 significant digits in a narrow range (`pack` only) | bit patterns, `Offset` | 2 |

Random data has nothing to compress, so it takes as much memory as a `Vec<f64>`: it shows the overhead of `Shrewd<f64>` alone. "Decimals" in the tables below means prices and temperatures.

### Random lookups

Time per lookup, equal number of elements, default build. The division makes a decimal lookup about 4 ns slower than an `i64` one while the data is in the L1, on both machines, but the smaller size wins once a `Vec<f64>` outgrows the L2. Random data is the same size as a `Vec<f64>`: single lookups take about the same time, and independent reads are 1.3–2× slower.

AMD Ryzen 9 9900X:

| Values | `Vec<f64>` single lookup | Decimals and rates single lookup | Random single lookup | `Vec<f64>` independent reads | Decimals and rates independent reads | Random independent reads |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| 4,096 | 3.5 ns | 6.7–7.3 ns | 4.0 ns | 0.66 ns | 1.6–1.7 ns | 1.3 ns |
| 262,144 | 10.9 ns | 8.2–8.8 ns | 9.3 ns | 1.1 ns | 1.8–1.9 ns | 2.0 ns |
| 4.2 M | 53 ns | 14–15 ns | 51 ns | 6.7 ns | 3.0–4.2 ns | 12.6 ns |
| 67 M | 93 ns | 68–84 ns | 97 ns | 10.6 ns | 14.8–15.7 ns | 16.8 ns |

Apple M5 Max:

| Values | `Vec<f64>` single lookup | Decimals and rates single lookup | Random single lookup | `Vec<f64>` independent reads | Decimals and rates independent reads | Random independent reads |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| 4,096 | 4.2 ns | 7.2–8.2 ns | 4.9 ns | 0.55 ns | 1.0–1.2 ns | 0.94 ns |
| 262,144 | 11.1 ns | 8.6–9.3 ns | 9.4 ns | 0.63 ns | 1.0–1.2 ns | 0.95 ns |
| 4.2 M | 89 ns | 15–41 ns | 91 ns | 3.3 ns | 1.2–3.4 ns | 5.0 ns |
| 67 M | 116 ns | 111–116 ns | 116 ns | 4.7 ns | 7.7–8.6 ns | 6.0 ns |

A `Constant` lookup takes 1.1 ns at every size on the AMD Ryzen 9 9900X, or 1.15 ns for independent reads, and 1.2 ns for both on the Apple M5 Max.

### Bulk reads

Time per value, native build. On the AMD Ryzen 9 9900X, the native build decodes decimals in blocks with vector division, so prices and temperatures copy out at a steady 0.09 ns per value: as fast as a `Vec<f64>` at 4.2 M values, and twice as fast at 67 M. Rates do not gain from it, because each value needs a lookup in the table of distinct values before the division. On the Apple M5 Max, the default build is already as fast as the native one, and the high memory bandwidth keeps a `Vec<f64>` ahead: decimals copy out at 0.12 ns per value, close to a `Vec<f64>` at every size, and rates at 0.26 ns.

AMD Ryzen 9 9900X:

| Values | `Vec<f64>` copy out | Decimals copy out (`decode_into`) | Random copy out | `Vec<f64>` sum | Decimals sum (`iter_buffered::<1024>`) | Random sum |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| 4,096 | 0.04 ns | 0.09 ns (0.71 ns\*) | 0.04 ns | 0.02 ns | 0.10 ns (0.72 ns\*) | 0.07 ns |
| 262,144 | 0.06 ns | 0.09 ns (0.71 ns\*) | 0.06 ns | 0.05 ns | 0.09 ns (0.71 ns\*) | 0.09 ns |
| 4.2 M | 0.10 ns | 0.09 ns (0.71 ns\*) | 0.14 ns | 0.07 ns | 0.09 ns (0.71 ns\*) | 0.17 ns |
| 67 M | 0.18 ns | 0.09 ns (0.71 ns\*) | 0.19 ns | 0.14 ns | 0.09 ns (0.71 ns\*) | 0.25 ns |

\* Rates.

Apple M5 Max:

| Values | `Vec<f64>` copy out | Decimals copy out (`decode_into`) | Random copy out | `Vec<f64>` sum | Decimals sum (`iter_buffered::<1024>`) | Random sum |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| 4,096 | 0.08 ns | 0.12 ns (0.26 ns\*) | 0.09 ns | 0.06 ns | 0.19 ns (0.32 ns\*) | 0.14 ns |
| 262,144 | 0.11 ns | 0.12 ns (0.26 ns\*) | 0.10 ns | 0.07 ns | 0.17 ns (0.30 ns\*) | 0.15 ns |
| 4.2 M | 0.11 ns | 0.12–0.13 ns (0.26 ns\*) | 0.11 ns | 0.08 ns | 0.17–0.18 ns (0.31 ns\*) | 0.15 ns |
| 67 M | 0.11 ns | 0.12 ns (0.26 ns\*) | 0.11 ns | 0.09 ns | 0.17 ns (0.31 ns\*) | 0.15 ns |

\* Rates.

A `Constant` copies out at 0.03 ns per value and sums at 0.05 ns at every size on the AMD Ryzen 9 9900X; on the Apple M5 Max, at 0.06–0.08 ns and 0.11 ns.

### Scans of data in the cache

Time per value for 262,144 values. `get(i)` decodes one value at a time, so it pays the full latency of a division for each one, in both builds. On the Apple M5 Max, `get(i)` takes about 0.7 ns for random data too, which has no division: there, the cost of decoding one value at a time dominates.

AMD Ryzen 9 9900X, default build:

| Scan | `Vec<f64>` | Decimals | Rates | Random |
| :--- | ---: | ---: | ---: | ---: |
| `for` loop | 0.09 ns | 0.56–0.67 ns | 0.91 ns | 0.25 ns |
| `iter().fold` | 0.09 ns | 0.36–0.47 ns | 0.71 ns | 0.18 ns |
| `iter_buffered::<1024>().fold` | 0.09 ns | 0.42–0.51 ns | 0.78 ns | 0.14 ns |
| `get(i)` for every index | 0.09 ns | 1.42 ns | 0.89 ns | 0.25 ns |
| Copy out in chunks | 0.06 ns | 0.36–0.42 ns | 0.71 ns | 0.06 ns |
| `collect` into a new `Vec<f64>` | 0.09 ns | 0.68–0.81 ns | 1.04 ns | 0.41 ns |

AMD Ryzen 9 9900X, native build:

| Scan | `Vec<f64>` | Decimals | Rates | Random |
| :--- | ---: | ---: | ---: | ---: |
| `for` loop | 0.05 ns | 0.25 ns | 0.86 ns | 0.24 ns |
| `iter().fold` | 0.05 ns | 0.12 ns | 0.71 ns | 0.13 ns |
| `iter_buffered::<1024>().fold` | 0.05 ns | 0.09 ns | 0.71 ns | 0.09 ns |
| `get(i)` for every index | 0.05 ns | 1.42–1.44 ns | 0.72 ns | 0.26 ns |
| Copy out in chunks | 0.06 ns | 0.09 ns | 0.71 ns | 0.06 ns |
| `collect` into a new `Vec<f64>` | 0.11 ns | 0.44 ns | 1.03 ns | 0.43 ns |

Apple M5 Max, default build:

| Scan | `Vec<f64>` | Decimals | Rates | Random |
| :--- | ---: | ---: | ---: | ---: |
| `for` loop | 0.07 ns | 0.32–0.34 ns | 0.52 ns | 0.34 ns |
| `iter().fold` | 0.07 ns | 0.16 ns | 0.38 ns | 0.15 ns |
| `iter_buffered::<1024>().fold` | 0.07 ns | 0.17 ns | 0.30 ns | 0.15 ns |
| `get(i)` for every index | 0.07 ns | 0.70 ns | 0.82 ns | 0.70 ns |
| Copy out in chunks | 0.14 ns | 0.12 ns | 0.26 ns | 0.10 ns |
| `collect` into a new `Vec<f64>` | 0.13 ns | 0.53–0.54 ns | 0.68 ns | 0.49 ns |

Apple M5 Max, native build:

| Scan | `Vec<f64>` | Decimals | Rates | Random |
| :--- | ---: | ---: | ---: | ---: |
| `for` loop | 0.07 ns | 0.33 ns | 0.53 ns | 0.34 ns |
| `iter().fold` | 0.07 ns | 0.16 ns | 0.31 ns | 0.15 ns |
| `iter_buffered::<1024>().fold` | 0.07 ns | 0.17 ns | 0.30 ns | 0.15 ns |
| `get(i)` for every index | 0.07 ns | 0.70 ns | 0.81 ns | 0.70 ns |
| Copy out in chunks | 0.11 ns | 0.12 ns | 0.26 ns | 0.10 ns |
| `collect` into a new `Vec<f64>` | 0.13 ns | 0.61 ns | 0.82 ns | 0.63 ns |

### Equal memory

Both containers filled to the same memory budgets as in the `i64` comparison. Time per value, default build unless noted.

AMD Ryzen 9 9900X:

| Operation | Level | `Vec<f64>` | Decimals and rates | Random |
| :--- | :--- | ---: | ---: | ---: |
| Single lookup | L1 | 3.5 ns | 6.8–7.3 ns | 4.0 ns |
| | L2 | 5.5 ns | 8.8–9.4 ns | 6.1 ns |
| | L3 | 20–28 ns‡ | 26–39 ns‡ | 21–29 ns‡ |
| | Main memory | 80–84 ns‡ | 81–82 ns | 79–80 ns |
| Independent reads | L1 | 0.67 ns | 1.6–1.7 ns | 1.3 ns |
| | L2 | 0.73 ns | 1.9–2.0 ns | 1.4 ns |
| | Main memory | 9.2 ns | 15.7–16.0 ns | 15.1 ns |
| Copy out in chunks (native build) | L1 | 0.03 ns | 0.09 ns (0.71 ns\*) | 0.04 ns |
| | L3 | 0.06 ns | 0.09 ns (0.71 ns\*) | 0.07 ns |
| | Main memory | 0.18 ns | 0.09 ns (0.71 ns\*) | 0.17 ns |

Apple M5 Max:

| Operation | Level | `Vec<f64>` | Decimals and rates | Random |
| :--- | :--- | ---: | ---: | ---: |
| Single lookup | L1 | 4.2 ns | 7.2–8.1 ns | 4.9 ns |
| | L2 | 5.8 ns | 8.9–9.7 ns | 6.7 ns |
| | L3 (16 MiB) | 31–36 ns‡ | 42–50 ns‡ | 40–48 ns‡ |
| | Main memory | 90 ns‡ | 108–114 ns‡ | 104 ns‡ |
| Independent reads | L1 | 0.56 ns | 1.0–1.2 ns | 0.94 ns |
| | L2 | 0.60 ns | 1.0–1.2 ns | 0.87 ns |
| | Main memory | 4.2 ns | 7.7–8.8 ns | 5.7 ns |
| Copy out in chunks (native build) | L1 | 0.09 ns | 0.12 ns (0.26 ns\*) | 0.09 ns |
| | L3 (16 MiB) | 0.11 ns | 0.12 ns (0.26 ns\*) | 0.11 ns |
| | Main memory | 0.11 ns | 0.12 ns (0.26 ns\*) | 0.11 ns |

‡ The range covers the default and the native build.

\* Rates.

### Encoding and serialization

Default build. AMD Ryzen 9 9900X:

| Operation | Result |
| :--- | :--- |
| `pack`, prices and temperatures | 660–760 M values/s |
| `pack`, rates | 260–300 M values/s |
| `pack`, one value (`Constant`) | 810–910 M values/s |
| `pack`, random (bit patterns) | 440–740 M values/s |
| `pack`, prices with NaN | 450–680 M values/s |
| `pack`, late NaN | 380–540 M values/s: every value is checked as a decimal before `pack` falls back to bit patterns |
| `pack`, late raises | 96–102 M values/s: each new decimal place restarts the check, so every value is checked 17 times |
| `pack`, many digits | 1.0–2.6 G values/s |
| `to_bytes` and `from_bytes` | 70–155 GB/s while the data is in cache; `from_bytes` of rates is the slowest, at 44–53 GB/s. About 7 GB/s for very large data (from 4.2 M values for random data, which takes 32 MiB) |
| `to_bytes` and `from_bytes`, `Constant` | about 9 ns and 5 ns at every size: 20 bytes, however many values |
| Memory | the same bytes per value as the datasets table; a `Shrewd<f64>` takes 64 bytes on its own, 8 more than a `Shrewd<i64>`. Peak memory during `pack` is the input plus the output |

Apple M5 Max:

| Operation | Result |
| :--- | :--- |
| `pack`, prices and temperatures | 1.2–1.6 G values/s |
| `pack`, rates | 360–430 M values/s |
| `pack`, one value (`Constant`) | 1.8 G values/s |
| `pack`, random (bit patterns) | 540 M–1.0 G values/s |
| `pack`, prices with NaN | 490 M–1.0 G values/s |
| `pack`, late NaN | 480–770 M values/s |
| `pack`, late raises | 130–143 M values/s |
| `pack`, many digits | 1.4–4.4 G values/s |
| `to_bytes` and `from_bytes` | 69–100 GB/s at every size; `from_bytes` of rates is the slowest, at 39–48 GB/s |
| `to_bytes` and `from_bytes`, `Constant` | about 5 ns at every size: 20 bytes, however many values |
| Memory | the same as above; it does not depend on the machine |

## Reading the results

* **Noise.** Results for data around the L3 size can vary by 20–40% between runs. On the Apple M5 Max, the same holds for data around the 16 MiB L2 size.
* **Code layout.** Small decode loops can change speed by up to ±30% between builds even when their machine code is identical, because their position in the binary changes. A difference that size after an unrelated change is not a regression on its own; check it against a second build.
* **Comparing changes.** divan does not store results between runs. Save the output before and after a change on the same machine and compare the two:
  ```sh
  cargo bench --bench runtime > before.txt
  # make the change
  cargo bench --bench runtime > after.txt
  ```

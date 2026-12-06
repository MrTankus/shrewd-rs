# How `Shrewd::pack` Decides

This page explains how `Shrewd::pack` chooses how to store a vector. The same rules apply to `Shrewd<i64>` and `Shrewd<f64>`. Every choice is made once, inside `pack`, from the data itself; there are no settings. For the types involved, see [STRUCTURE.md](STRUCTURE.md).

`f64` values are first turned into `i64` integers, and those integers are then stored with the same four encodings as `i64` data. So the process has two stages:

1. **`f64` only: how to turn each value into an integer** — as a decimal's digits, or as its bit pattern.
2. **Both types: which encoding stores the integers** — Constant, Dictionary, Offset or Size.

```mermaid
flowchart LR
    F(["Vec&lt;f64&gt;"]) --> S1["Stage 1<br/>f64 → i64<br/>(Decimal or Bits)"]
    S1 --> S2
    I(["Vec&lt;i64&gt;"]) --> S2["Stage 2<br/>choose the encoding<br/>(Constant / Dictionary / Offset / Size)"]
    S2 --> O(["Shrewd"])
```

---

## Stage 1: Turning `f64` Values into Integers

The code is in [`src/shrewd/float.rs`](../src/shrewd/float.rs) (`decimal_places`, `first_misfit` and `FloatContainer::pack`).

### The two ways to store an `f64`

| Scale | Stored integer | Read back as | Good for |
| :--- | :--- | :--- | :--- |
| **Decimal(places)** | `round(x × 10^places)` | `n ÷ 10^places` | Prices, readings and rates that are short decimals: 19.99 → 1999 with 2 places |
| **Bits** | the value's 64-bit pattern | `f64::from_bits(n)` | Anything else, including NaN, infinities and `-0.0` |

The Decimal scale is what makes floating-point data small: 19.99 as a bit pattern is a large, unique-looking 64-bit number, but as 1999 it fits in 2 bytes.

### The rule: every value must come back exactly

A value may only be stored as a decimal if reading it back gives **exactly the same bits**, and if its integer is below 2^51 (about 2.25 × 10^15). The check is done with the same formula that reads use:

```text
fits(x, places)  =  |x × 10^places| < 2^51
                    and  round(x × 10^places) ÷ 10^places  has exactly the bits of x
```

**Why the limit:**
* **Exact rounding:** below 2^51, the rounding is exact and every integer converts to `f64` exactly.
* **The limit sets the digits:** decimals have up to 15 significant digits, or 16 when the digits, read as one number, are below 2.25 × 10^15.
* **Larger integers save nothing:** values such as 1/3 or `0.1 + 0.2` can read back exactly with 16–18 places. But their integers are then as large as their bit patterns, often spread wider, and they would cost a division on every read. Values a few steps apart near 1.0 would take 4 bytes each as decimals, against 2 as bit patterns.

One scale is used for the whole vector. If any value has no decimal form, the whole vector uses Bits.

### Choosing the number of places

```mermaid
flowchart TD
    A(["Shrewd::pack(Vec&lt;f64&gt;)"]) --> EMPTY{"empty?"}
    EMPTY -- "yes" --> BITS
    EMPTY -- "no" --> P["places = 0"]
    P --> CHK{"Check EVERY value, 16 at a time:<br/>does it fit with places?<br/>(exact, and integer below 2^51)"}
    CHK -- "all fit" --> DEC
    CHK -- "a value doesn't" --> N{"Does that value fit<br/>with MORE places?"}
    N -- "yes" --> R["places = what it needs<br/>start over from the first value"] --> CHK
    N -- "no" --> BITS

    DEC["Decimal(places)<br/>x → round(x × 10^places)"]
    BITS["Bits<br/>x → its 64-bit pattern"]

    DEC --> INNER[["Vec&lt;i64&gt;, converted in the input's own buffer"]]
    BITS --> INNER
    INNER --> STAGE2(["→ Stage 2: choose the encoding"])
```

Step by step:

1. **Start with 0 places** and check every value in order. (An empty vector skips this and uses Bits.)
2. **Raise when needed.** When a value doesn't fit, `pack` finds the fewest places (0 to 18) with which it does. If that's more than the current number, the number goes up and the check starts over from the first value: a value that fits with fewer places isn't guaranteed to fit with more, because its integer grows tenfold per place and can pass 2^51. The number only goes up and stops at 18, so this happens at most 18 times; in practice at most 16, because a vector that ends at 18 places can't hold a value that needs only 1 or 2 (see below). For prices, it typically happens within the first few values (12.5 needs 1 place, then 19.99 needs 2), so the restarts are cheap.
3. **Give up when it can't fit.** If a value fits with no number of places, or fits only with fewer places than the others need (more places would push its integer past 2^51), the vector uses Bits.

**16 values at a time.** The check runs over chunks of 16 values without stopping at a failure: each chunk's results are combined with `&`, so there is no branch per value and the check vectorizes. Only a chunk with a failure is searched value by value, to find which value needs more places. On an Apple M-series CPU, this made `f64` packing of decimal data 6–24% faster than stopping at the first failure (14–24% for most decimal datasets). The 2^51 limit then cost 2–3% back. The check needs no conversion to `i64`, so it also vectorizes on x86 CPUs without AVX-512.

Data that can't be stored as decimals, such as computed or random values, usually fails in its first chunk, so rejecting it costs almost nothing. Decimals with 16–17 significant digits usually fail within their first few values too. Many digits in a narrow range still compress, as bit patterns: `F64ManyDigits`, 1234.5678901234000 to 1234.5678901234999, spans only 439 `f64` steps, so Offset stores it in 2 bytes per value.

The two slowest cases are:

* **a vector of decimals with one NaN at the end:** every value is checked once before falling back to Bits;
* **16 raises, all at the end:** every value is checked 17 times. For example, zeros followed by 0.001, 0.0001 and so on, up to 10^-18.

  On an M-series Mac, `pack` took about 7 ns per value in this case, against 0.65 ns for prices, in one run. The `F64LateRaises` benchmark measures it.

  More raises are not possible. With 18 places, every value must be below 0.00225 to keep its integer below 2^51, so no value can need only 1 or 2 places. And the other values must be 0, or need 3 places or more themselves, which would raise the places early.

**Why there is no sample.** An earlier version first checked a sample of 1,024 values to choose the number of places, as ALP does. Benchmarks showed no gain at any length: random data is rejected at its first value anyway, restarts are cheap, and a sample can't see a NaN or an extra decimal place that comes last. It made packing 4,096 values 10–31% slower, so it was removed.

### Values that have no decimal form

| Value | Why not |
| :--- | :--- |
| `NaN` (any sign or payload) | Not a number: there are no digits to store |
| `inf`, `-inf` | Not finite |
| `-0.0` | Its integer would be 0, which reads back as `+0.0`: the sign would be lost |
| `1.0 / 3.0`, `0.1 + 0.2`, π, and other values with 16–17 significant digits | They read back exactly only with 16–18 places, where their integer would pass 2^51. As bit patterns, such values still compress if they are close together: for positive values, each next larger `f64` has the next larger bit pattern, so Offset stores the number of steps from the center |
| `1e300`, and whole numbers of 2^51 or more | Their integer would be 2^51 or more |
| Subnormals such as `f64::from_bits(1)` | Far too small: they need hundreds of places |

So a single NaN marking a missing value moves the whole vector to Bits. The values then usually take 8 bytes each, unless they have few enough distinct values for a dictionary.

### Why reads divide instead of multiply

Multiplying by `10^-places` would be faster than dividing by `10^places`, but `0.01`, `0.1` and the like can't be stored exactly in binary, so the multiplication is often 1 bit off. Measured on 200,000 values per case, multiplying restored only 48–87% of decimals exactly, depending on the number of places (1 to 6) and the data. Division is correctly rounded, and restored 100%. Since a single failure moves a whole vector to Bits, multiplication would almost never be usable.

### Rounding

`round(x × 10^places)` is computed as `(x × p + 1.5·2^52) − 1.5·2^52`. This uses only IEEE additions, so it gives the same result on every platform and needs no `libm` call. It is exact while `|x × p| < 2^51`, the only range `fits` accepts.

### What is stored

The integers are written into the input vector's own buffer (`f64` and `i64` have the same size), so no memory is allocated. The scale is kept next to the encoding, and in `to_bytes` it is the third byte: `0`–`18` for the number of places, `255` for Bits.

---

## Stage 2: Choosing the Encoding

The code is `IntContainer::pack` in [`src/shrewd/encodings.rs`](../src/shrewd/encodings.rs). For `f64`, the input is the integers from stage 1.

### The four encodings

| Encoding | Stores | Bytes per value |
| :--- | :--- | :--- |
| **Constant** | One value and a count | 0 |
| **Dictionary** | A table of the distinct values, and each value's index into it | 1, 2 or 4 for the index, plus 8 per distinct value |
| **Offset** | A center, and each value minus the center | 1, 2, 4 or 8 |
| **Size** | Each value at the smallest width that holds them all | 1, 2, 4 or 8 |

### The decision

```mermaid
flowchart TD
    A(["IntContainer::pack(Vec&lt;i64&gt;)"]) --> E{"empty?"}
    E -- "yes" --> SZ0["Size (length 0)"]
    E -- "no" --> MM["Pass 1: min and max"]
    MM --> C{"min == max?"}
    C -- "yes" --> CONST["Constant"]
    C -- "no" --> W["size_width = bytes for min and max<br/>offset_width = bytes for the values around the center"]
    W --> DQ{"Could a dictionary be smaller?<br/>max_distinct > 0"}
    DQ -- "no" --> OS
    DQ -- "yes" --> HLL{"Values wider than 2 bytes?"}
    HLL -- "yes" --> EST{"Estimated distinct values<br/>≤ max_distinct + 12.5%?"}
    EST -- "no" --> OS
    EST -- "yes" --> IDX
    HLL -- "no" --> IDX["Replace each value with its index<br/>(stop at max_distinct)"]
    IDX -- "too many distinct" --> OS
    IDX -- "fits" --> CMP{"Dictionary bytes<br/>&lt; Offset bytes?"}
    CMP -- "yes" --> DICT["Dictionary"]
    CMP -- "no" --> RS["Restore the values"] --> OS
    OS{"offset_width &lt; size_width?"}
    OS -- "yes" --> OFF["Offset"]
    OS -- "no" --> SIZE["Size"]
```

Step by step:

1. **Empty:** stored as an empty Size.
2. **Minimum and maximum** in one pass, written without branches so that it vectorizes.
3. **Constant** if the minimum equals the maximum: every value is the same.
4. **Two widths** from the minimum and maximum:
   * `size_width`: the bytes needed to store each value as it is;
   * `offset_width`: the bytes needed to store each value minus the midpoint of the range. This is never wider than `size_width`. For example, 1,000,000 to 1,000,200 needs 4 bytes as is, but only 1 around its center.
5. **Is a dictionary worth trying?** `max_distinct` is the most distinct values with which a dictionary could still be smaller. It is the smallest of three limits:
   * **index width:** an index must be narrower than `offset_width`, so with 1-byte values a dictionary never helps, and with 2-byte values it needs at most 256 distinct values (1-byte indices);
   * **table size:** the table costs 8 bytes per distinct value, which must be less than what the narrower indices save;
   * **uniqueness:** fewer than half the values may be distinct: at most `len / 2 − 1` (rounded down). For example, 100 values with 49 distinct can use a dictionary, but not with 50.

   If the limit is 0, the dictionary is skipped.
6. **Estimate first, for wide values.** For values wider than 2 bytes, a HyperLogLog estimate of the distinct count is made in one pass. If it's clearly above the limit, the dictionary is skipped without building a hash table. For narrow values the limit is at most 256, so this is not needed.
7. **Build the indices.** Each value is replaced in place by its index into a table, in order of first appearance. If the table goes over `max_distinct`, the values are put back and the dictionary is skipped.
8. **Compare sizes.** The dictionary is kept only if `len × index_width + distinct × 8` is smaller than `len × offset_width`. Otherwise the values are restored.
9. **Offset or Size:** Offset if it is narrower than Size, otherwise Size.

---

## Examples

| Data | Stage 1 | Stage 2 | Bytes per value |
| :--- | :--- | :--- | :--- |
| `i64` IDs, 0–100 | — | Size, 1 byte | 1 |
| `i64` Unix timestamps in seconds, all within 4 minutes | — | Offset, 1 byte around the center | 1 |
| `i64` status codes, 10 distinct values, 8 bytes wide | — | Dictionary, 1-byte indices | 1 |
| `f64` prices 0.01–299.99 | Decimal(2): 1–29,999 | Size, 2 bytes | 2 |
| `f64` temperatures 15.0–40.4 | Decimal(1): 150–404 | Offset, 1 byte | 1 |
| `f64` 16 rates with 5 places | Decimal(5) | Dictionary, 1-byte indices | 1 |
| `f64` prices with a NaN | Bits | Size, 8 bytes | 8 |
| `f64` all NaN, or all 2.5 | Bits, or Decimal(1) | Constant | 0 |
| `f64` random, full precision | Bits | Size, 8 bytes | 8 |
| `f64` full precision, within 50,000 steps of 1.0 | Bits (their decimals would pass 2^51) | Offset, 2 bytes | 2 |

---

## Guarantees

* **Every value comes back exactly**, bit for bit, through `get`, `iter`, `decode_into` and `to_bytes`/`from_bytes`.
* **The input buffer is reused** where possible: `f64` values become integers in place, and Dictionary indices are first computed in place. The final values or indices are then copied into a narrower buffer, and the input is freed, so peak memory is the input plus the output.
* **The choice is deterministic**: the same input always gives the same encoding and the same bytes.

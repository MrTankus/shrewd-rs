# How Shrewd Is Built

This page shows the crate's types and how they fit together: which struct holds which, which traits they implement, and which parts are public. For how `pack` chooses an encoding, see [PACKING.md](PACKING.md).

## The Short Version

```mermaid
flowchart TD
    S["Shrewd&lt;T&gt;<br/>(public)"] --> R{"T::Repr"}
    R -- "T = i64" --> I["IntContainer<br/>(an enum of 4 encodings)"]
    R -- "T = f64" --> F["FloatContainer<br/>{ ints: IntContainer, scale: Scale }"]
    F --> I
    I --> SZ["SizeEncoding"]
    I --> OF["OffsetEncoding"]
    I --> DI["DictionaryEncoding"]
    I --> CO["ConstantEncoding"]
```

* **`Shrewd<T>`** is the only type users build. It is a thin wrapper around `T::Repr`, the stored form chosen by the value type.
* **`IntContainer`** holds `i64` values in one of four encodings. It does all the real work.
* **`FloatContainer`** turns `f64` values into `i64` integers, keeps them in an `IntContainer`, and remembers how to turn them back (`Scale`).

So `f64` support is a layer on top of the `i64` machinery, not a second copy of it.

**Naming** (settled in #13). The crate uses one word, *encoding*, for how values are stored:
* **the four encodings:** `SizeEncoding`, `OffsetEncoding`, `DictionaryEncoding` and `ConstantEncoding`;
* **the public enum that names them:** `Encoding`.

Every type that holds compressed values implements the `Container` trait: the four encodings, `IntContainer` (which holds one of them), `FloatContainer`, and `Shrewd<T>` itself, which forwards to what it holds. A container holds the data and answers `get`; it is not an algorithm. The associated type `Repr` (declared on the sealed supertrait of `Element`) is named for its role instead: it is what a `Shrewd<T>` holds inside (`Shrewd<T>(T::Repr)`), the way `IntoIterator::IntoIter` is named for its role and bounded by `Iterator`.

---

## 1. Modules

```mermaid
flowchart LR
    lib["lib.rs<br/>public exports"] --> mod["shrewd/mod.rs<br/>Shrewd, Element, Container,<br/>IntContainer, the 4 encoding structs,<br/>Encoding"]
    mod --> encodings["encodings.rs<br/>pack routing, Format trait,<br/>the 4 encodings' code,<br/>byte-format header"]
    mod --> float["float.rs<br/>FloatContainer, Scale,<br/>decimal detection"]
    mod --> iter["iter.rs<br/>Iter"]
    mod --> errors["errors.rs<br/>DecodeError"]
    mod --> sizes["sizes.rs<br/>DataSize, IndexSize,<br/>HyperLogLog"]
    mod --> lookup["lookup.rs<br/>ValueIndex (hash table)"]
    mod --> codec["codec.rs<br/>Reader"]
```

| Module | What it holds |
| :--- | :--- |
| [`lib.rs`](../src/lib.rs) | Re-exports the public API: `Shrewd`, `Element`, `Encoding`, `DecodeError`, `Iter`, `DEFAULT_BLOCK_SIZE` |
| [`shrewd/mod.rs`](../src/shrewd/mod.rs) | The type definitions: `Shrewd`, the `Encoding` enum, the `Element` and `Container` traits, `IntContainer` and the four encoding structs |
| [`shrewd/encodings.rs`](../src/shrewd/encodings.rs) | The behaviour of `i64` storage: `IntContainer::pack` (choosing the encoding), each encoding's reads and byte layout, the format constants (`FORMAT_VERSION = 1`, `F64_TAG = 5`, `SCALE_BITS = 255`) |
| [`shrewd/float.rs`](../src/shrewd/float.rs) | `f64` storage: `FloatContainer`, `Scale`, and choosing the number of decimal places |
| [`shrewd/iter.rs`](../src/shrewd/iter.rs) | The buffered iterator |
| [`shrewd/sizes.rs`](../src/shrewd/sizes.rs) | Byte widths (`DataSize`, `IndexSize`) and the HyperLogLog distinct-count estimate |
| [`shrewd/lookup.rs`](../src/shrewd/lookup.rs) | `ValueIndex`, the hash table that builds a Dictionary |
| [`shrewd/codec.rs`](../src/shrewd/codec.rs) | `Reader`, which reads bytes in `from_bytes` and reports truncation |
| [`shrewd/errors.rs`](../src/shrewd/errors.rs) | `DecodeError` |

`mod shrewd` is private, so only what `lib.rs` re-exports can be named by users.

---

## 2. The Value Types: `Element` and `Repr`

```mermaid
classDiagram
    direction LR
    class Sealed {
        <<trait, private>>
        type Repr: Container~Value = Self~ + Debug + Send + Sync
    }
    class Element {
        <<trait, public, sealed>>
    }
    class i64
    class f64
    class IntContainer
    class FloatContainer

    Sealed <|-- Element : supertrait
    Element <|.. i64
    Element <|.. f64
    i64 ..> IntContainer : Repr =
    f64 ..> FloatContainer : Repr =
```

* **`Element`** is the public trait for "a type `Shrewd` can store". Users can write `fn f<T: Element>(s: &Shrewd<T>)`.
* **`Sealed`** is a supertrait in a private module. Users can't name it, so they can't implement `Element` for their own types. It carries the associated type **`Repr`**: the stored form for that value type.
* `Shrewd<T>` holds a `T::Repr`, so the compiler picks the storage type at compile time. There is no runtime check of which value type is stored, and `Shrewd<i64>` has exactly the layout it had before `f64` support.

---

## 3. The `Container` Trait: One Interface at Every Level

`Container` is the shared interface for anything that stores values. `Shrewd<T>`, `IntContainer`, `FloatContainer` and each of the four encodings implement it.

```mermaid
classDiagram
    class Container {
        <<trait>>
        type Value: Copy
        pack(Vec~Value~) Self
        get(usize) Option~Value~
        memory_size() usize
        len() usize
        encoding() Encoding
        to_bytes() Vec~u8~
        from_bytes(&[u8]) Result~Self~
        decode_into(usize, &mut [Value]) usize
    }
    class ShrewdT["Shrewd~T~"] {
        Value = T
        forwards every call to its Repr
    }
    class FloatContainer {
        Value = f64
    }
    class IntContainer {
        Value = i64
        dispatches to the variant
    }
    class SizeEncoding {
        Value = i64
    }
    class OffsetEncoding {
        Value = i64
    }
    class DictionaryEncoding {
        Value = i64
    }
    class ConstantEncoding {
        Value = i64
    }

    Container <|.. ShrewdT
    Container <|.. FloatContainer
    Container <|.. IntContainer
    Container <|.. SizeEncoding
    Container <|.. OffsetEncoding
    Container <|.. DictionaryEncoding
    Container <|.. ConstantEncoding
```

A call such as `shrewd.get(i)` goes down the levels:

```mermaid
sequenceDiagram
    participant U as user
    participant S as Shrewd‹f64›
    participant F as FloatContainer
    participant I as IntContainer
    participant C as OffsetEncoding
    U->>S: get(i)
    S->>F: get(i)  (inlined)
    F->>I: get(i)
    I->>C: match variant → get(i)
    C-->>I: center + stored offset (i64)
    I-->>F: n: i64
    F-->>S: Decimal(p): n ÷ 10^p  /  Bits: f64::from_bits(n)
    S-->>U: Some(x: f64)
```

For `Shrewd<i64>` the `FloatContainer` step is skipped: `Shrewd<i64>` holds the `IntContainer` directly.

### The crate-internal `Format` trait

The four encodings also implement `Format`: how one encoding lays out its contents in the byte format, and reads its values back. `IntContainer` uses it to dispatch to the encoding it holds. `FloatContainer` uses `IntContainer`'s helpers built on it (`write_tagged`, `read_contents`, `decode_map_into`), so both share the same code:

| Item | Purpose |
| :--- | :--- |
| `const TYPE` | The encoding's tag in the bytes (1–4) |
| `contents_len`, `write_contents`, `read_contents` | The encoding's bytes without the header, so `IntContainer` and `FloatContainer` can each write their own header in front |
| `decode_map_into(start, out, f)` | Decodes a run of `i64` values, applying `f` to each. `i64` passes the identity; `f64` passes `from_bits` or `n ÷ 10^p`. The conversion happens inside the decode loop, without a temporary `i64` buffer |

---

## 4. What Each Struct Holds

```mermaid
classDiagram
    direction TB
    class ShrewdT["Shrewd~T~"] {
        T: Element, i64 by default
        0: T::Repr
    }
    class FloatContainer {
        ints: IntContainer
        scale: Scale
    }
    class Scale {
        <<enum>>
        Bits
        Decimal(u8)
    }
    class IntContainer {
        <<enum>>
        Size(SizeEncoding)
        Offset(OffsetEncoding)
        Dictionary(DictionaryEncoding)
        Constant(ConstantEncoding)
    }
    class SizeEncoding {
        data: Vec~u8~
        data_size: DataSize
    }
    class OffsetEncoding {
        data: Vec~u8~
        data_size: DataSize
        center: i64
    }
    class DictionaryEncoding {
        data: Vec~u8~
        unique_values: Vec~i64~
        index_size: IndexSize
    }
    class ConstantEncoding {
        data: i64
        length: usize
    }
    class DataSize {
        <<enum>>
        I8 = 1
        I16 = 2
        I32 = 4
        I64 = 8
    }
    class IndexSize {
        <<enum>>
        U8 = 1
        U16 = 2
        U32 = 4
        U64 = 8
    }

    ShrewdT *-- IntContainer : T = i64
    ShrewdT *-- FloatContainer : T = f64
    FloatContainer *-- IntContainer
    FloatContainer *-- Scale
    IntContainer *-- SizeEncoding
    IntContainer *-- OffsetEncoding
    IntContainer *-- DictionaryEncoding
    IntContainer *-- ConstantEncoding
    SizeEncoding *-- DataSize
    OffsetEncoding *-- DataSize
    DictionaryEncoding *-- IndexSize
```

| Struct | Fields | Value `i` is | Size (64-bit) |
| :--- | :--- | :--- | :--- |
| `SizeEncoding` | `data`: every value at `data_size` bytes, little-endian | `data[i]`, widened to `i64` | 32 bytes |
| `OffsetEncoding` | `data`: each value minus `center`, at `data_size` bytes | `center + data[i]` | 40 bytes |
| `DictionaryEncoding` | `unique_values`: the distinct values; `data`: one index per value, at `index_size` bytes | `unique_values[data[i]]` | 56 bytes |
| `ConstantEncoding` | `data`: the value; `length`: how many | `data` | 16 bytes |
| `IntContainer` | one of the four | — | 56 bytes: the largest variant; the variant tag fits in spare bits, so it costs nothing |
| `FloatContainer` | `ints: IntContainer`, `scale: Scale` | `Decimal(p)`: `ints[i] ÷ 10^p`; `Bits`: `f64::from_bits(ints[i])` | 64 bytes: `scale` (2 bytes: its tag and the number of places) rounds 56 up to the next multiple of 8 |
| `Shrewd<i64>` | an `IntContainer` | — | 56 bytes |
| `Shrewd<f64>` | a `FloatContainer` | — | 64 bytes |

The sizes are the struct itself; the values live on the heap in `data` and `unique_values` (none for Constant). `memory_size()` adds both.

`DataSize` and `IndexSize` are separate types because they mean different things: a value width is signed (`I8` stores −128 to 127), an index width is unsigned (`U8` stores 0 to 255). Their numeric values are the byte counts, and they are written into the bytes as is.

---

## 5. The Public Surface

```mermaid
classDiagram
    direction LR
    class ShrewdT["Shrewd~T~"] {
        pack(Vec~T~) Shrewd~T~
        get(usize) Option~T~
        len() usize
        is_empty() bool
        memory_size() usize
        encoding() Encoding
        decode_into(usize, &mut [T]) usize
        iter() Iter
        iter_buffered~BLOCK~() Iter
        to_bytes() Vec~u8~
        from_bytes(&[u8]) Result
    }
    class Iter["Iter~T~"] {
        BLOCK: usize = 64, T = i64 by default
        source: &Shrewd~T~
        buffer: BLOCK values of T
        next_start, pos, filled: usize
    }
    class Encoding {
        <<enum, non_exhaustive>>
        Size = 1
        Offset = 2
        Dictionary = 3
        Constant = 4
    }
    class DecodeError {
        <<enum, non_exhaustive>>
        InvalidDataSize(u8)
        InvalidEncoding(u8)
        UnexpectedEOF
        UnsupportedVersion(u8)
        InvalidDictionaryIndex(u64)
        WrongValueType
        InvalidFloatScale(u8)
    }

    ShrewdT --> Iter : iter()
    ShrewdT --> Encoding : encoding()
    ShrewdT --> DecodeError : from_bytes()
```

* **`Shrewd<T>`** also implements `From<Vec<T>>`, `FromIterator<T>` and `IntoIterator for &Shrewd<T>`, and is `Send + Sync`.
* **`Iter`** decodes `BLOCK` values at a time into its own buffer (64 by default; 544 bytes for `i64` or `f64`), then hands them out one by one. It implements `ExactSizeIterator` and `FusedIterator`.
* **`Encoding`** and **`DecodeError`** are `#[non_exhaustive]`, so new encodings or errors can be added without breaking users' `match` statements.

**Public in name only:** `Container`, `IntContainer`, `FloatContainer` and the four encoding structs are declared `pub`, because the `Repr` type of the public `Element` trait refers to them.
* **Required by Rust:** `IntContainer` and `FloatContainer` must be `pub`; anything less is error E0446.
* **Required by CI:** for `Container` and the four encoding structs, Rust only warns (the `private_bounds` and `private_interfaces` lints), but CI treats warnings as errors. They all live in the private `shrewd` module and are not re-exported, so users still can't name them.

---

## 6. Building Blocks Used Only While Packing or Reading Bytes

| Type | Module | Used by | Purpose |
| :--- | :--- | :--- | :--- |
| `HyperLogLog` | [`sizes.rs`](../src/shrewd/sizes.rs) | `IntContainer::pack` | Estimates the distinct count of wide values in one pass, so a dictionary isn't attempted on data that can't use one |
| `ValueIndex` | [`lookup.rs`](../src/shrewd/lookup.rs) | `IntContainer::pack` | The hash table that replaces each value with its dictionary index, stopping at a limit |
| `Reader` | [`codec.rs`](../src/shrewd/codec.rs) | every `from_bytes` | Reads bytes, numbers and lengths from a slice, returning `UnexpectedEOF` instead of panicking when the input is too short |

None of these are kept in a `Shrewd`: they exist only while `pack` or `from_bytes` runs.

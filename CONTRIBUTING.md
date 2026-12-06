# Contributing to shrewd

Thank you for helping. Bug reports, fixes, benchmark results from new hardware, documentation and new features are all welcome. This guide explains how to propose a change, and what a pull request needs before it can be merged.

## Before You Start

* **Bugs:** open an [issue](https://github.com/MrTankus/shrewd-rs/issues) with:
  * the crate version, your platform (OS, CPU, 32 or 64 bit) and your Rust version;
  * the smallest code that shows the problem, with what you expected and what happened;
  * for a problem with `from_bytes`, the bytes themselves, if you can share them.
* **Small changes:** typos, documentation fixes and clear bug fixes can go straight to a pull request.
* **Larger changes:** open an issue first for new features, new encodings, new value types, changes to the public API and anything that touches the byte format. Agreeing on the approach first saves you from rewriting a finished pull request.
* **Looking for something to work on?** See the issues labeled [`good first issue`](https://github.com/MrTankus/shrewd-rs/labels/good%20first%20issue) and [`help wanted`](https://github.com/MrTankus/shrewd-rs/labels/help%20wanted).

## Setting Up

You need a stable Rust toolchain; any recent one works. The `Makefile` wraps the common commands; run `make` to list them:

```sh
make check          # everything CI checks: formatting, Clippy, rustdoc, build, tests
make test           # unit, integration and doc tests (the README examples are doc tests too)
make fmt            # format the code
make bench          # runtime benchmarks (several minutes)
make bench-memory   # exact memory use
```

Run `make check` before you push. A pull request is merged only when CI passes, and CI runs the same checks, plus a check that the library still compiles with Rust 1.88.

[`docs/STRUCTURE.md`](docs/STRUCTURE.md) explains how the code is organized and how the types fit together, and [`docs/PACKING.md`](docs/PACKING.md) explains how `pack` chooses an encoding. Read them before changing either.

## Ground Rules

These keep the crate small, safe and predictable for the people who depend on it.

* **No dependencies.** The library has none, and new ones are not accepted. Dependencies used only by tests and benchmarks (`[dev-dependencies]`) are fine.
* **No `unsafe` code.** The crate uses `#![forbid(unsafe_code)]`.
* **Minimum supported Rust version: 1.88.** Raising it is a deliberate decision, made in its own release and noted in the changelog, not a side effect of using a newer feature.
* **Decoding must not panic.** Anything `from_bytes` accepts must be readable with `get`, `iter` and `decode_into` without a panic, and any length read from the bytes must be checked against the real input before anything is allocated.
* **Values come back exactly.** Every value read back must equal the value packed, bit for bit for `f64`, including `-0.0`, infinities and NaN payloads.
* **The public API stays small.** Only add to it when needed. New enums and error variants are `#[non_exhaustive]` where more may follow, and traits that only this crate may implement are sealed.

### The Byte Format

Bytes written by `to_bytes` may be stored and read years later, by other releases of this crate.

* **Data already written must keep reading the same.** Changing the layout of existing data requires a new format version, and older versions must still be read.
* **New kinds of data get a new tag under the same version,** as Constant data and `f64` did in 0.2.0. Older releases reject the tag as an unknown encoding instead of misreading it.
* **Discuss any format change in an issue first,** and document the layout in the `to_bytes` documentation.

## Making a Change

### Tests

* **Every change in behavior comes with a test,** and every bug fix with a test that fails without the fix.
* **Test the edges:** empty vectors, a single value, `i64::MIN` and `i64::MAX`, and for `f64`, NaN, infinities, `-0.0` and values that only just fit a decimal.
* **Round trips:** a change to packing or to the byte format must be tested through `pack`, every read method and `to_bytes` / `from_bytes`.
* **Where tests go:** in a `tests` module at the end of the file they test. Examples in doc comments and in the README run as doc tests, so keep them working.

### Performance

Speed and memory use are the reason this crate exists, so a change to `pack`, decoding or iteration needs numbers:

* **Measure before and after, on the same machine.** Run the affected benchmarks on `main` and on your branch, ideally alternating the two builds a few times, and put both results in the pull request.
* **Report slowdowns, even small ones,** with the reason they are worth it. A slowdown is not a reason to reject a change on its own, but it must be a decision, not a surprise.
* **Expect noise.** Results can change by up to ±30% between builds because of code layout alone, so check a surprising result against a second build. See [Reading the results](BENCHMARKS.md#reading-the-results).
* **CI does not run the benchmarks,** because shared CI machines are too noisy. It only checks that they compile.

[BENCHMARKS.md](BENCHMARKS.md) describes the datasets and what each benchmark measures. A new encoding or value type needs its own datasets there, shaped so that `pack` picks it; each benchmark checks that it does.

Results from hardware not yet in `BENCHMARKS.md` are welcome. Run `cargo bench --bench runtime` (default build) and `RUSTFLAGS="-C target-cpu=native" cargo bench --bench runtime` (native build) on an otherwise idle machine, plugged in, and open an issue with both outputs, your CPU, OS, memory and Rust version, and the commit you measured.

### Documentation

Keep the documentation in step with the code, in the same pull request:

* **Doc comments** for anything public, with an example where it helps. `make check` fails on broken doc links.
* **The README** when behavior, the API or the summary numbers change. Its examples are compiled and run as doc tests.
* **`CHANGELOG.md`:** add an entry under `## [Unreleased]` for every change a user of the crate would notice. Mark breaking changes, and explain how to update code that they break.
* **`docs/PACKING.md` and `docs/STRUCTURE.md`** when you change how `pack` decides or how the code is organized.

## Pull Requests

* **Branch from `main`,** and keep each pull request to one change. Unrelated fixes are easier to review, and to revert, on their own.
* **Title in the past tense,** describing what changed: "Added a Constant encoding", "Fixed `get` on empty Dictionary data". Pull requests are squash-merged, so the title becomes the commit message on `main`.
* **The description** says what changed and why, links the issue it resolves (`Closes #12`), and includes the before-and-after benchmark results for performance-sensitive changes.
* **Draft pull requests** are welcome for early feedback.
* **Reviews:** expect questions and change requests; they are part of the process, not a judgment of your work. Push fixes as new commits rather than force-pushing, so reviewers can see what changed.

## Releases

Releases are made by the maintainer. Versions follow [Semantic Versioning](https://semver.org/); before 1.0, a breaking change raises the minor version (0.2 → 0.3). Before a release, the changelog's `[Unreleased]` section becomes the new version and the benchmark results are refreshed.

## License

shrewd is licensed under the [Apache License, Version 2.0](LICENSE). Unless you say otherwise, any contribution you submit for inclusion in this project is licensed under the same terms, as described in section 5 of the license, without any additional terms or conditions.

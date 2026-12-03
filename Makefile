# Shortcuts for common cargo commands. Run `make` or `make help` to list them.
# Extra arguments go through ARGS, e.g. `make test ARGS=dictionary` or `make bench ARGS=equal_elements`.

CARGO  ?= cargo
ARGS   ?=
NATIVE := RUSTFLAGS="-C target-cpu=native"

.DEFAULT_GOAL := help
.PHONY: help build release test test-benches fmt fmt-check clippy doc doc-check check \
        bench bench-native bench-memory clean

help: ## List the targets
	@grep -E '^[a-z-]+:.*## ' $(MAKEFILE_LIST) | awk -F':.*## ' '{printf "  \033[36m%-14s\033[0m %s\n", $$1, $$2}'

build: ## Compile everything: library, tests and benchmarks (debug)
	$(CARGO) build --all-targets

release: ## Release build
	$(CARGO) build --release

test: ## Run the unit, integration and doc tests
	$(CARGO) test $(ARGS)

test-benches: ## Check that every benchmark runs (slow: builds the largest datasets unoptimized)
	$(CARGO) test --benches $(ARGS)

fmt: ## Format the code
	$(CARGO) fmt --all

fmt-check: ## Fail if the code is not formatted
	$(CARGO) fmt --all -- --check

clippy: ## Lint everything, warnings as errors
	$(CARGO) clippy --all-targets -- -D warnings

doc: ## Build the API docs and open them
	$(CARGO) doc --no-deps --open

doc-check: ## Fail on broken doc links and other rustdoc warnings
	RUSTDOCFLAGS="-D warnings" $(CARGO) doc --no-deps

check: fmt-check clippy doc-check build test ## The same checks as CI (.github/workflows/ci.yml), run locally

bench: ## Runtime benchmarks, default build (several minutes)
	$(CARGO) bench --bench runtime -- $(ARGS)

bench-native: ## Runtime benchmarks built for this CPU
	$(NATIVE) $(CARGO) bench --bench runtime -- $(ARGS)

bench-memory: ## Exact memory use, compared with Vec<i64>
	$(CARGO) bench --bench memory

clean: ## Remove build output
	$(CARGO) clean

# Task runner configuration

set windows-shell := ["bash", "-cu"]

default:
    @just --list

# Bootstrap toolchain components and install the git hooks
install:
    rustup component add rustfmt clippy llvm-tools
    rustup target add wasm32-wasip1

# Run CLI against the syntax baseline example
dev:
    cargo run -p lunitte-cli -- lex examples/tour.lun

# Produce build artifacts for all workspace crates
build:
    cargo build --workspace

# Optimized binary (profile-guided); this is the one to ship and to measure
release:
    ./scripts/release.sh

# Compare the release binary with CPython
bench: release
    ./scripts/bench.sh

# Coverage-guided fuzzing: `just fuzz source` or `just fuzz formats`
fuzz target seconds="60":
    ./scripts/fuzz.sh {{target}} {{seconds}}

# The command line for WebAssembly, and its JavaScript host under Node
wasm:
    cargo build --release --target wasm32-wasip1 -p lunitte-cli
    node wasm/test.mjs "${CARGO_TARGET_DIR:-target}/wasm32-wasip1/release/lunitte.wasm"

# Run complete test suite across all workspace crates
test:
    cargo test --workspace

# Run correctness and type checking
typecheck:
    cargo check --workspace --all-targets

# Run static analysis and linting
lint:
    cargo clippy --workspace --all-targets -- -D warnings

# Apply automatic formatting
format:
    cargo fmt --all

# Verify formatting without modifying files
format-check:
    cargo fmt --all --check

# Run the complete quality gate (non-mutating)
check: format-check lint typecheck test

# Remove build artifacts and caches
clean:
    cargo clean

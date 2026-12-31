# Task runner configuration

set windows-shell := ["bash", "-cu"]

default:
    @just --list

# Bootstrap toolchain components and install the git hooks
install:
    rustup component add rustfmt clippy llvm-tools
    rustup target add wasm32-wasip1
    git config core.hooksPath .githooks

# Run CLI against the syntax baseline example
dev:
    cargo run -p lunitte-cli -- lex examples/tour.lun

# Produce build artifacts for all workspace crates
build:
    cargo build --workspace --locked

# Optimized binary (profile-guided); this is the one to ship and to measure
release:
    ./scripts/release.sh

# The release archive of this machine, in dist/. TARGET must be its own triple
package:
    ./scripts/package.sh

# The release notes of VERSION, from the commits
changelog:
    git-cliff --tag "v${VERSION:?}" --unreleased --strip all -o RELEASE_NOTES.md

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
    cargo test --workspace --locked

# Run correctness and type checking
typecheck:
    cargo check --workspace --all-targets --locked

# Run static analysis and linting
lint:
    cargo clippy --workspace --all-targets --locked -- -D warnings

# Lint and format-check shell scripts and git hooks
lint-shell:
    @command -v shellcheck >/dev/null || { echo "shellcheck is missing: https://www.shellcheck.net" >&2; exit 1; }
    @command -v shfmt >/dev/null || { echo "shfmt is missing: https://github.com/mvdan/sh" >&2; exit 1; }
    shellcheck scripts/*.sh .githooks/*
    shfmt -d -i 2 scripts/*.sh .githooks/*

# Audit dependencies: advisories, licenses, sources.
# DENY_OFFLINE=1 reuses the cached advisory database instead of fetching it.
deny:
    @command -v cargo-deny >/dev/null || { echo "cargo-deny is missing: cargo install cargo-deny --locked" >&2; exit 1; }
    cargo deny check {{ if env("DENY_OFFLINE", "") != "" { "--disable-fetch" } else { "" } }}

# Apply automatic formatting
format:
    cargo fmt --all

# Verify formatting without modifying files
format-check:
    cargo fmt --all --check

# Lint GitHub Actions workflows
lint-workflows:
    @command -v actionlint >/dev/null && actionlint .github/workflows/*.yml || true

# Run the complete quality gate (non-mutating)
check: format-check lint lint-shell lint-workflows typecheck test deny

# Remove build artifacts and caches
clean:
    cargo clean

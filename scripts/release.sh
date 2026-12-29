#!/usr/bin/env bash
# Profile-guided release build: instrument, run bench/train.lun, rebuild.
# `lunitte build` links the runtime library that is left next to the binary.
# Needs `rustup component add llvm-tools`.
set -euo pipefail
cd "$(dirname "$0")/.."
target=${CARGO_TARGET_DIR:-$PWD/target}
profiles=$target/pgo-profiles
tools=$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin

rm -rf "$profiles"
RUSTFLAGS="-Cprofile-generate=$profiles" cargo build --release -p lunitte-cli -p lunitte-rt
"$target/release/lunitte" run bench/train.lun >/dev/null
# The typed IR's VM, on the programs it covers.
for file in bench/compare/lunitte/{fib,loop,hof,update,trees}.lun; do
    "$target/release/lunitte" run --ir "$file" >/dev/null
done
for file in formats/*.lun examples/*.lun; do
    "$target/release/lunitte" check "$file" >/dev/null
done
"$tools/llvm-profdata" merge -o "$profiles/all.profdata" "$profiles"
RUSTFLAGS="-Cprofile-use=$profiles/all.profdata" cargo build --release -p lunitte-cli -p lunitte-rt
echo "$target/release/lunitte"

#!/usr/bin/env bash
# Coverage-guided fuzzing of one target of `fuzz/`, seeded with the cases of
# `tests/`. Stable Rust: the compiler's own coverage pass, without a sanitizer
# (there is no `unsafe` of ours to look into).
#
#   ./scripts/fuzz.sh source|formats [seconds]
set -euo pipefail
cd "$(dirname "$0")/.."

target=${1:?usage: fuzz.sh source|formats [seconds]}
seconds=${2:-60}
corpus=fuzz/corpus/$target
mkdir -p "$corpus" fuzz/artifacts/"$target"

case $target in
source)
    for file in formats/*.lun examples/*.lun tests/*/*.lun tests/*/*/*.lun; do
        cp "$file" "$corpus/$(echo "$file" | tr / -)"
    done
    ;;
formats)
    # The first byte chooses the format, in the order of the target.
    n=0
    for format in aiff elf mp4 png text wav zip; do
        for file in tests/formats/"$format"/*/*; do
            [[ $file == *.report ]] && continue
            { printf "\\00$n"; cat "$file"; } >"$corpus/$(basename "$file")"
        done
        n=$((n + 1))
    done
    ;;
*)
    echo "unknown target: $target" >&2
    exit 2
    ;;
esac

passes='-Cpasses=sancov-module -Cllvm-args=-sanitizer-coverage-level=4
-Cllvm-args=-sanitizer-coverage-inline-8bit-counters
-Cllvm-args=-sanitizer-coverage-pc-table -Cllvm-args=-sanitizer-coverage-trace-compares'
host=$(rustc -vV | sed -n 's/^host: //p')
# `--target` keeps the instrumentation off the build scripts.
RUSTFLAGS="$(echo $passes) --cfg fuzzing" cargo run --release --target "$host" \
    --manifest-path fuzz/Cargo.toml --bin "$target" -- \
    -max_total_time="$seconds" -timeout=10 -max_len=65536 \
    -artifact_prefix=fuzz/artifacts/"$target"/ "$corpus"

#!/usr/bin/env bash
# CPU seconds (best of 5) for each bench/*.py against its .lun twin.
# Build first with scripts/release.sh. PYTHON picks the interpreter.
set -euo pipefail
cd "$(dirname "$0")/.."
lunitte=${CARGO_TARGET_DIR:-$PWD/target}/release/lunitte
python=${PYTHON:-python3}

best() {
    for _ in 1 2 3 4 5; do
        /usr/bin/time -p "$@" 2>&1 >/dev/null |
            awk '/^user/ { u = $2 } /^sys/ { print u + $2 }'
    done | sort -n | head -1
}

"$python" --version
for script in bench/*.py; do
    name=${script%.py}
    [ "$("$lunitte" run "$name.lun")" = "$("$python" -I "$script")" ] || echo "MISMATCH $name"
    echo "${name#bench/}  lunitte=$(best "$lunitte" run "$name.lun")  python=$(best "$python" -I "$script")"
done

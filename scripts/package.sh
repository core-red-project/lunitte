#!/usr/bin/env bash
# The release archive: the profile-guided binary and the runtime it links.
# Writes dist/lunitte-<version>-<target>.tar.gz. Reads TARGET and VERSION.
set -euo pipefail
cd "$(dirname "$0")/.."
host=$(rustc -vV | sed -n 's/^host: //p')
[[ ${TARGET:=$host} == "$host" ]] || {
  echo "cannot package $TARGET on $host: the profile is made by running the build" >&2
  exit 1
}
: "${VERSION:=$(cargo metadata --no-deps --format-version 1 | jq -r '[.packages[].version] | unique | join(",")')}"

./scripts/release.sh
built=${CARGO_TARGET_DIR:-$PWD/target}/release
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
cp "$built/lunitte" "$built/liblunitte_rt.a" LICENSE README.md "$stage/"
mkdir -p dist
tar -czf "dist/lunitte-$VERSION-$TARGET.tar.gz" -C "$stage" lunitte liblunitte_rt.a LICENSE README.md
echo "dist/lunitte-$VERSION-$TARGET.tar.gz"

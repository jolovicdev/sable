#!/bin/sh
# Builds the release sable-shim with the standard library rebuilt for
# immediate-abort panics, which drops the panic and backtrace machinery
# (about half of the binary). Requires the rust-src component.
# RUSTC_BOOTSTRAP enables -Zbuild-std on a stable toolchain for this build only.
set -eu
target="${TARGET:-x86_64-unknown-linux-gnu}"
limit=409600
RUSTC_BOOTSTRAP=1 RUSTFLAGS="-Zunstable-options -Cpanic=immediate-abort" \
    cargo build --profile shim -p sable-shim --target "$target" -Z build-std=std,panic_abort
bin="target/$target/shim/sable-shim"
size=$(stat -c %s "$bin")
echo "$bin: $size bytes"
if [ "$size" -ge "$limit" ]; then
    echo "sable-shim is over the 400 KB budget" >&2
    exit 1
fi

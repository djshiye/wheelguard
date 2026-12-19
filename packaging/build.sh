#!/bin/sh
# Builds Wheelguard's background service from this source folder:
#
#   packaging/build.sh        ->  rust/target/release/wheelguard-daemon
#
# The one crate it needs (libc) is committed in rust/vendor and rust/.cargo/config.toml
# points cargo at it, so the build needs no network. --frozen refuses any change to
# Cargo.lock. Needs: cargo and rustc 1.93 or newer, and a C compiler to link.
set -eu
cd "$(dirname "$0")/../rust"
cargo build --release --frozen --offline --bin wheelguard-daemon
./target/release/wheelguard-daemon --help >/dev/null

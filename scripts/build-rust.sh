#!/usr/bin/env bash
# build-rust.sh - builds the installer as a static x86_64-unknown-linux-musl
# binary. This binary is the only install engine; Buildroot installs it into
# the initramfs unchanged.
#
# Requirements:
#   * Rust (rustup) with the target x86_64-unknown-linux-musl:
#         rustup target add x86_64-unknown-linux-musl
#   * a musl C cross compiler named musl-gcc (Debian/Ubuntu: musl-tools).
#     It compiles the C/assembly parts of the ring (TLS) and lzma-sys (xz)
#     crates.
#
# Environment overrides: MUSL_CC (default musl-gcc), CARGO (default cargo).
# Extra arguments are passed to cargo build (for example --offline).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET="x86_64-unknown-linux-musl"
CARGO="${CARGO:-cargo}"
MUSL_CC="${MUSL_CC:-musl-gcc}"

die() { echo "build-rust: $*" >&2; exit 1; }

command -v "$CARGO" >/dev/null 2>&1 || die "cargo not found (install Rust or set CARGO)"
command -v "$MUSL_CC" >/dev/null 2>&1 || die "$MUSL_CC not found. Install musl-tools (Debian/Ubuntu) or set MUSL_CC to a working musl C compiler."
if command -v rustup >/dev/null 2>&1; then
	rustup target list --installed 2>/dev/null | grep -qx "$TARGET" \
		|| die "Rust target $TARGET is not installed; run: rustup target add $TARGET"
fi

# cc-rs (used by ring and lzma-sys) looks at CC_<target with underscores> and
# TARGET_CC; cargo uses the linker variable below. All three point at musl-gcc
# so every C object and the final link use the musl toolchain.
export CC_x86_64_unknown_linux_musl="${CC_x86_64_unknown_linux_musl:-$MUSL_CC}"
export AR_x86_64_unknown_linux_musl="${AR_x86_64_unknown_linux_musl:-ar}"
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER="${CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER:-$MUSL_CC}"
export TARGET_CC="${TARGET_CC:-$MUSL_CC}"
export TARGET_AR="${TARGET_AR:-ar}"

cd "$ROOT/installer"
"$CARGO" build --release --locked --target "$TARGET" "$@"

BIN="$ROOT/installer/target/$TARGET/release/haos-installer"
[ -x "$BIN" ] || die "$BIN was not produced"
echo "build-rust: built $BIN"
if command -v file >/dev/null 2>&1; then
	file "$BIN"
fi

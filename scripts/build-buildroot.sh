#!/usr/bin/env bash
# build-buildroot.sh - downloads (if needed) and runs Buildroot for the
# haos-installer initramfs.
#
# Buildroot is pinned to the 2026.02.3 LTS release tarball and checked
# against its SHA256 before use. The build uses the br2-external tree in
# buildroot/br2-external and the prebuilt static binary from
# scripts/build-rust.sh.
#
# Output (in build/br-output/images):
#   bzImage                       Linux 6.18.33 kernel
#   rootfs.cpio.gz                gzipped initramfs
#   efi-part/EFI/BOOT/bootx64.efi GRUB 2.12 x86-64 EFI bootloader
#
# Usage: scripts/build-buildroot.sh [extra make arguments...]
# Environment: BR_OUT (output dir), BR_DL_DIR (download cache), JOBS.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BR_VERSION="2026.02.3"
BR_TARBALL="buildroot-${BR_VERSION}.tar.xz"
BR_URL="https://buildroot.org/downloads/${BR_TARBALL}"
BR_SHA256="5a59e7501b0b4ec52c41f4bfa79412320e0b37eae5f719605a258e8d0c6fc7fb"
BR_EXTERNAL="$ROOT/buildroot/br2-external"
BR_OUT="${BR_OUT:-$ROOT/build/br-output}"
BR_DL_DIR="${BR_DL_DIR:-$ROOT/build/dl}"
BR_SRC_DIR="${BR_SRC_DIR:-$ROOT/build/src}"
BR_SRC="$BR_SRC_DIR/buildroot-$BR_VERSION"
INSTALLER_BIN="$ROOT/installer/target/x86_64-unknown-linux-musl/release/haos-installer"

die() { echo "build-buildroot: $*" >&2; exit 1; }

for t in make tar sha256sum curl; do
	command -v "$t" >/dev/null 2>&1 || die "required tool not found: $t"
done
[ -f "$BR_EXTERNAL/configs/haos_installer_x86_64_defconfig" ] || die "missing $BR_EXTERNAL/configs/haos_installer_x86_64_defconfig"
[ -x "$INSTALLER_BIN" ] || die "$INSTALLER_BIN not found. Run scripts/build-rust.sh first."

# 1. Fetch, verify and unpack the pinned Buildroot tarball.
if [ ! -d "$BR_SRC" ]; then
	mkdir -p "$BR_SRC_DIR" "$ROOT/build"
	TARBALL="$BR_SRC_DIR/$BR_TARBALL"
	if [ ! -f "$TARBALL" ]; then
		echo "build-buildroot: downloading $BR_URL"
		rm -f "$TARBALL.part"
		curl -fL --retry 3 --retry-delay 5 -o "$TARBALL.part" "$BR_URL" || die "download failed: $BR_URL"
		mv "$TARBALL.part" "$TARBALL"
	fi
	echo "$BR_SHA256  $TARBALL" | sha256sum -c - || die "Buildroot tarball SHA256 mismatch"
	tar -C "$BR_SRC_DIR" -xf "$TARBALL"
fi
[ -d "$BR_SRC" ] || die "expected Buildroot source tree at $BR_SRC"

# 2. The overlay scripts must be executable no matter how the files were copied.
chmod 0755 \
	"$BR_EXTERNAL/board/haos-installer/rootfs-overlay/etc/init.d/rcS" \
	"$BR_EXTERNAL/board/haos-installer/rootfs-overlay/usr/share/udhcpc/default.script"

# 3. Configure and build. O= keeps the source tree clean; BR2_DL_DIR is shared
#    so CI can cache downloads.
mkdir -p "$BR_OUT" "$BR_DL_DIR"
JOBS_ARG=()
if [ -n "${JOBS:-}" ]; then
	JOBS_ARG=("-j$JOBS")
fi

echo "build-buildroot: configuring Buildroot $BR_VERSION"
make -C "$BR_SRC" O="$BR_OUT" BR2_EXTERNAL="$BR_EXTERNAL" BR2_DL_DIR="$BR_DL_DIR" \
	haos_installer_x86_64_defconfig

echo "build-buildroot: building (this compiles the kernel, GRUB and the musl toolchain)"
HAOS_INSTALLER_BIN="$INSTALLER_BIN" make -C "$BR_SRC" O="$BR_OUT" BR2_EXTERNAL="$BR_EXTERNAL" BR2_DL_DIR="$BR_DL_DIR" \
	"${JOBS_ARG[@]}" "$@"

for f in bzImage rootfs.cpio.gz efi-part/EFI/BOOT/bootx64.efi; do
	[ -f "$BR_OUT/images/$f" ] || die "Buildroot finished but $BR_OUT/images/$f is missing"
done
echo "build-buildroot: artifacts are in $BR_OUT/images"

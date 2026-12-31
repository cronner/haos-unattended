#!/usr/bin/env bash
# make-test-image.sh - builds a small FAKE Home Assistant OS image for the
# offline "--image" install test (CI loop-device test).
#
# The file is named and compressed like the real image:
#   haos_generic-x86-64-<VERSION>.img.xz  (+ .sha256 sidecar)
# and contains a valid GPT with the two marker partitions hassos-boot and
# hassos-data. It is NOT bootable software and contains NO Home Assistant OS
# code: it only lets the installer's name check, xz check, GPT/HAOS check,
# streaming write, BLKRRPART and read-back verification run without a 530 MB
# download.
#
# Requires: sfdisk (util-linux), xz-utils, coreutils.
# Usage: scripts/make-test-image.sh [OUT_DIR] [VERSION]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="${1:-$ROOT/build/test-image}"
VERSION="${2:-99.0}"
NAME="haos_generic-x86-64-${VERSION}.img.xz"

die() { echo "make-test-image: $*" >&2; exit 1; }
for t in sfdisk xz sha256sum truncate; do
	command -v "$t" >/dev/null 2>&1 || die "required tool not found: $t"
done

WORK="$(mktemp -d "${TMPDIR:-/tmp}/haos-testimg.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

# 64 MiB raw disk image: GPT primary header + entries at the start, backup
# GPT at the end, two partitions named like the real HAOS layout.
RAW="$WORK/raw.img"
truncate -s 64M "$RAW"
cat > "$WORK/disk.sfdisk" <<EOF
label: gpt
label-id: 00112233-4455-6677-8899-aabbccddeeff
unit: sectors

start=2048, size=16384, type=0FC63DAF-8483-4772-8E79-3D69D8477DE4, name="hassos-boot"
start=18432, size=65536, type=0FC63DAF-8483-4772-8E79-3D69D8477DE4, name="hassos-data"
EOF
sfdisk --quiet --no-reread "$RAW" < "$WORK/disk.sfdisk"

mkdir -p "$OUT"
xz -6 -c "$RAW" > "$OUT/$NAME"
(
	cd "$OUT"
	sha256sum "$NAME" > "$NAME.sha256"
)
echo "make-test-image: wrote $OUT/$NAME (fake HAOS image, not bootable)"
echo "make-test-image: raw size $(stat -c %s "$RAW" 2>/dev/null || echo 67108864) bytes"

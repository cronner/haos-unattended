#!/usr/bin/env bash
# make-media.sh - assembles the UEFI ISO and the dd-ready USB image from the
# Buildroot artifacts. Both media carry the very same kernel (bzImage),
# initramfs (rootfs.cpio.gz) and GRUB configuration bytes (grub.cfg), plus
# the same GRUB EFI bootloader.
#
# Two EFI system partitions are built:
#   * ISO: an 8 MiB FAT16 ESP with only EFI/BOOT/{BOOTX64.EFI,grub.cfg}.
#     El Torito stores the boot image load size in a 16-bit sector count, so
#     an EFI boot image above 65535 sectors (32 MiB - 512 bytes) is recorded
#     with load size 0 ("extend to end of medium"), which several UEFI
#     firmwares refuse. The kernel and initramfs are in the ISO root instead
#     (/boot/bzImage, /boot/rootfs.cpio.gz), where GRUB finds them with its
#     built-in iso9660 module through `search --file`.
#   * USB: a 64 MiB FAT32 ESP that carries EFI/BOOT/* and /boot/* (bzImage,
#     rootfs.cpio.gz and grub.cfg), because a GPT USB stick has no ISO 9660
#     volume. GRUB's embedded early config finds the boot volume via
#     /boot/rootfs.cpio.gz and reads /boot/grub.cfg from it.
#
# Usage: scripts/make-media.sh [--images DIR] [--out DIR] [--kernel-args "ARGS"]
#
#   --images DIR       Buildroot images dir (default: build/br-output/images)
#   --out DIR          output dir (default: dist)
#   --kernel-args ARGS extra kernel command line arguments appended to the
#                      linux line of grub.cfg (used by the QEMU smoke tests,
#                      for example "haos.dry_run=1 haos.no_reboot=1")
#
# Outputs in OUT:
#   haos-installer-x86_64.iso        UEFI bootable ISO (CD-ROM / virtual media)
#   haos-installer-x86_64-usb.img    dd-ready USB image (GPT + FAT32 ESP)
#   bzImage, rootfs.cpio.gz, BOOTX64.EFI, grub.cfg   the shared boot files
#   SHA256SUMS                       SHA256 for every file above
#
# Requires: xorriso, mtools (mmd, mcopy), dosfstools (mkfs.vfat), util-linux
# (sfdisk), coreutils (truncate, dd, sha256sum).

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
IMAGES="${IMAGES:-$ROOT/build/br-output/images}"
OUT="${OUT:-$ROOT/dist}"
KERNEL_ARGS=""

# 8 MiB = 16384 sectors, well under the El Torito limit of 65535 sectors,
# and 1-sector clusters give a valid FAT16 cluster count (4085..65524).
ESP_ISO_MIB=8
# 64 MiB = 131072 sectors, 1-sector clusters give a valid FAT32 cluster count.
ESP_USB_MIB=64
ESP_START=2048
ESP_RESERVED_TAIL=2048

die() { echo "make-media: $*" >&2; exit 1; }
need() { command -v "$1" >/dev/null 2>&1 || die "required tool not found: $1"; }

usage() {
	awk 'NR == 1 { next } /^#/ { sub(/^# ?/, ""); print; next } { exit }' "${BASH_SOURCE[0]}"
	exit 0
}

while [ $# -gt 0 ]; do
	case "$1" in
	--images) [ $# -ge 2 ] || die "--images needs a value"; IMAGES="$2"; shift 2 ;;
	--out) [ $# -ge 2 ] || die "--out needs a value"; OUT="$2"; shift 2 ;;
	--kernel-args) [ $# -ge 2 ] || die "--kernel-args needs a value"; KERNEL_ARGS="$2"; shift 2 ;;
	-h|--help) usage ;;
	*) die "unknown argument: $1 (try --help)" ;;
	esac
done

for t in xorriso mcopy mmd mkfs.vfat sfdisk sha256sum gzip truncate dd; do
	need "$t"
done

BZIMAGE="$IMAGES/bzImage"
INITRD="$IMAGES/rootfs.cpio.gz"
BOOTX64="$IMAGES/efi-part/EFI/BOOT/bootx64.efi"
GRUB_SRC="$ROOT/buildroot/br2-external/board/haos-installer/grub.cfg"

[ -f "$BZIMAGE" ] || die "missing $BZIMAGE (run scripts/build-buildroot.sh first)"
[ -f "$INITRD" ] || die "missing $INITRD (run scripts/build-buildroot.sh first)"
[ -f "$BOOTX64" ] || die "missing $BOOTX64 (run scripts/build-buildroot.sh first)"
[ -f "$GRUB_SRC" ] || die "missing $GRUB_SRC"
[ -f "$ROOT/LICENSE" ] || die "missing $ROOT/LICENSE"

WORK="$(mktemp -d "${TMPDIR:-/tmp}/haos-media.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$OUT" "$WORK/iso/boot"

# --- 1. GRUB config: the board file, with optional extra kernel arguments ---
if [ -n "$KERNEL_ARGS" ]; then
	while IFS= read -r line || [ -n "$line" ]; do
		trimmed="${line#"${line%%[![:space:]]*}"}"
		if [ "${trimmed#linux }" != "$trimmed" ]; then
			printf '%s %s\n' "$line" "$KERNEL_ARGS"
		else
			printf '%s\n' "$line"
		fi
	done < "$GRUB_SRC" > "$WORK/grub.cfg"
else
	cp "$GRUB_SRC" "$WORK/grub.cfg"
fi

# --- 2. ISO EFI system partition: 8 MiB FAT16, GRUB files only ---
ISO_ESP="$WORK/iso-esp.img"
truncate -s $((ESP_ISO_MIB * 1024 * 1024)) "$ISO_ESP"
mkfs.vfat -F 16 -s 1 -n HAOSINSTALL -i 48414f53 "$ISO_ESP" >/dev/null
mmd -i "$ISO_ESP" ::/EFI ::/EFI/BOOT
mcopy -i "$ISO_ESP" "$BOOTX64" ::/EFI/BOOT/BOOTX64.EFI
mcopy -i "$ISO_ESP" "$WORK/grub.cfg" ::/EFI/BOOT/grub.cfg

# --- 3. UEFI ISO: ISO 9660 + Joliet + Rock Ridge, El Torito EFI boot entry
#        pointing at the small ESP. The kernel, initramfs and grub.cfg are in
#        the ISO root (/boot/*): GRUB's `search --file` finds them there via
#        the built-in iso9660 module. ---
ISO="$OUT/haos-installer-x86_64.iso"
cp "$ISO_ESP" "$WORK/iso/boot/esp.img"
cp "$BZIMAGE" "$WORK/iso/boot/bzImage"
cp "$INITRD" "$WORK/iso/boot/rootfs.cpio.gz"
cp "$WORK/grub.cfg" "$WORK/iso/boot/grub.cfg"
cp "$ROOT/LICENSE" "$WORK/iso/LICENSE"
rm -f "$ISO"
xorriso -as mkisofs \
	-R -J \
	-V HAOSINSTALL \
	--efi-boot boot/esp.img -no-emul-boot \
	-o "$ISO" \
	"$WORK/iso"

# --- 4. USB EFI system partition: 64 MiB FAT32 with GRUB files and /boot/*
#        (including /boot/grub.cfg: GRUB's early config points $prefix there) ---
USB_ESP="$WORK/usb-esp.img"
truncate -s $((ESP_USB_MIB * 1024 * 1024)) "$USB_ESP"
mkfs.vfat -F 32 -s 1 -n HAOSINSTALL -i 48414f53 "$USB_ESP" >/dev/null
mmd -i "$USB_ESP" ::/EFI ::/EFI/BOOT ::/boot
mcopy -i "$USB_ESP" "$BOOTX64" ::/EFI/BOOT/BOOTX64.EFI
mcopy -i "$USB_ESP" "$WORK/grub.cfg" ::/EFI/BOOT/grub.cfg
mcopy -i "$USB_ESP" "$WORK/grub.cfg" ::/boot/grub.cfg
mcopy -i "$USB_ESP" "$BZIMAGE" ::/boot/bzImage
mcopy -i "$USB_ESP" "$INITRD" ::/boot/rootfs.cpio.gz

# --- 5. dd-ready USB image: GPT with one EFI system partition (type GUID
#        C12A7328-F81F-11D2-BA4B-00A0C93EC93B, name HAOSINSTALL) starting at
#        sector 2048, filled with the FAT32 ESP bytes ---
USB="$OUT/haos-installer-x86_64-usb.img"
ESP_SECTORS=$((ESP_USB_MIB * 1024 * 1024 / 512))
USB_SECTORS=$((ESP_START + ESP_SECTORS + ESP_RESERVED_TAIL))
rm -f "$USB"
truncate -s $((USB_SECTORS * 512)) "$USB"
cat > "$WORK/usb.sfdisk" <<EOF
label: gpt
label-id: 48414f53-484f-5349-4e53-54414c4c0001
unit: sectors

start=$ESP_START, size=$ESP_SECTORS, type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B, name="HAOSINSTALL"
EOF
sfdisk --quiet --no-reread "$USB" < "$WORK/usb.sfdisk"
dd if="$USB_ESP" of="$USB" bs=512 seek="$ESP_START" conv=notrunc status=none

# --- 6. Publish the shared boot files and checksums for every artifact ---
cp "$BZIMAGE" "$OUT/bzImage"
cp "$INITRD" "$OUT/rootfs.cpio.gz"
cp "$BOOTX64" "$OUT/BOOTX64.EFI"
cp "$WORK/grub.cfg" "$OUT/grub.cfg"
(
	cd "$OUT"
	sha256sum \
		haos-installer-x86_64.iso \
		haos-installer-x86_64-usb.img \
		bzImage \
		rootfs.cpio.gz \
		BOOTX64.EFI \
		grub.cfg > SHA256SUMS
)

echo "make-media: wrote $ISO ($(du -h "$ISO" | cut -f1)); El Torito ESP: ${ESP_ISO_MIB} MiB FAT16 (${ESP_ISO_MIB} MiB = $((ESP_ISO_MIB * 2048)) sectors, limit 65535)"
echo "make-media: wrote $USB ($(du -h "$USB" | cut -f1)); USB ESP: ${ESP_USB_MIB} MiB FAT32 at sector ${ESP_START}"
echo "make-media: checksums in $OUT/SHA256SUMS"

#!/usr/bin/env bash
# qemu-smoke-test.sh - boots the haos-installer media in QEMU with OVMF (UEFI)
# and checks the installer end to end. Every scenario uses the real media
# built by scripts/make-media.sh; the kernel command line options come from
# grub.cfg via --kernel-args.
#
# Scenarios:
#   two-disks-guard    two SATA disks, no target: must abort, list both disks
#                      and leave both untouched (no network needed)
#   nvme-virtio        one NVMe disk + virtio-net: full online install
#                      (DHCP, HTTPS, download, verify, write, read-back)
#   sata-e1000         two SATA disks + e1000, target /dev/sda: full online
#                      install to sda; sdb must stay untouched
#   dry-run            one NVMe disk + virtio-net: online --dry-run; the disk
#                      must stay untouched
#
# Usage: scripts/qemu-smoke-test.sh [--images DIR] [--only SCENARIO]
#                                   [--timeout SECONDS] [--work DIR]
#   --images DIR    Buildroot images dir (default build/br-output/images)
#   --only NAME     run one scenario only
#   --timeout SECS  per-scenario timeout for the online scenarios
#                   (default 2700; the guard scenario uses 600)
#   --work DIR      work dir for disks, media and serial logs
#                   (default build/qemu-smoke)
#
# Requires: qemu-system-x86_64, qemu-img, OVMF firmware (ovmf package), and
# everything scripts/make-media.sh needs. The online scenarios need outbound
# network access from QEMU user-mode networking (HTTPS to GitHub).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
IMAGES="${IMAGES:-$ROOT/build/br-output/images}"
ONLY=""
TIMEOUT_ONLINE=2700
TIMEOUT_GUARD=600
WORK="${WORK:-$ROOT/build/qemu-smoke}"
LOGS=""
OVMF_CODE=""
OVMF_VARS=""
DISK_SIZE="${DISK_SIZE:-34G}"

die() { echo "qemu-smoke-test: $*" >&2; exit 2; }
need() { command -v "$1" >/dev/null 2>&1 || die "required tool not found: $1"; }

usage() {
	sed -n '2,28p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
	exit 0
}

while [ $# -gt 0 ]; do
	case "$1" in
	--images) [ $# -ge 2 ] || die "--images needs a value"; IMAGES="$2"; shift 2 ;;
	--only) [ $# -ge 2 ] || die "--only needs a value"; ONLY="$2"; shift 2 ;;
	--timeout) [ $# -ge 2 ] || die "--timeout needs a value"; TIMEOUT_ONLINE="$2"; shift 2 ;;
	--work) [ $# -ge 2 ] || die "--work needs a value"; WORK="$2"; shift 2 ;;
	-h|--help) usage ;;
	*) die "unknown argument: $1 (try --help)" ;;
	esac
done

for t in qemu-system-x86_64 qemu-img sfdisk; do need "$t"; done
for f in bzImage rootfs.cpio.gz efi-part/EFI/BOOT/bootx64.efi; do
	[ -f "$IMAGES/$f" ] || die "missing $IMAGES/$f (run scripts/build-buildroot.sh first)"
done
[ -f "$ROOT/scripts/make-media.sh" ] || die "missing $ROOT/scripts/make-media.sh"

LOGS="$WORK/logs"
mkdir -p "$WORK" "$LOGS"

find_ovmf() {
	local pair code vars
	for pair in \
		/usr/share/OVMF/OVMF_CODE_4M.fd:/usr/share/OVMF/OVMF_VARS_4M.fd \
		/usr/share/OVMF/OVMF_CODE.fd:/usr/share/OVMF/OVMF_VARS.fd \
		/usr/share/OVMF/OVMF_CODE.ms.fd:/usr/share/OVMF/OVMF_VARS.ms.fd \
		/usr/share/edk2/ovmf/OVMF_CODE.fd:/usr/share/edk2/ovmf/OVMF_VARS.fd \
		/usr/share/edk2/x64/OVMF_CODE.4m.fd:/usr/share/edk2/x64/OVMF_VARS.4m.fd \
		/usr/share/edk2-ovmf/x64/OVMF_CODE.fd:/usr/share/edk2-ovmf/x64/OVMF_VARS.fd; do
		code="${pair%%:*}"
		vars="${pair##*:}"
		if [ -f "$code" ] && [ -f "$vars" ]; then
			OVMF_CODE="$code"
			OVMF_VARS="$vars"
			return 0
		fi
	done
	if [ -f /usr/share/ovmf/OVMF.fd ]; then
		OVMF_CODE=/usr/share/ovmf/OVMF.fd
		OVMF_VARS=""
		return 0
	fi
	die "OVMF firmware not found (install the ovmf package)"
}

# Sets OVMF_ARGS for one scenario; every scenario gets its own writable copy
# of the UEFI variable store so firmware state never leaks between runs.
ovmf_args() {
	local name="$1"
	OVMF_ARGS=()
	if [ -n "$OVMF_VARS" ]; then
		local vars="$WORK/$name/OVMF_VARS.fd"
		cp -f "$OVMF_VARS" "$vars"
		chmod u+w "$vars"
		OVMF_ARGS=(-drive "if=pflash,format=raw,readonly=on,file=$OVMF_CODE" -drive "if=pflash,format=raw,file=$vars")
	else
		OVMF_ARGS=(-bios "$OVMF_CODE")
	fi
}

create_disk() {
	rm -f "$1"
	qemu-img create -q -f qcow2 "$1" "$2"
}

build_media() { # dir kernel-args
	local dir="$1" args="$2"
	bash "$ROOT/scripts/make-media.sh" --images "$IMAGES" --out "$dir/media" --kernel-args "$args" \
		> "$dir/make-media.log" 2>&1 || { cat "$dir/make-media.log" >&2; die "make-media failed (see $dir/make-media.log)"; }
}

start_qemu() { # dir serial-log qemu-args...
	local dir="$1" log="$2"
	shift 2
	rm -f "$log"
	qemu-system-x86_64 "$@" -serial "file:$log" > "$dir/qemu.out" 2>&1 &
	QEMU_PID=$!
	echo "$QEMU_PID" > "$dir/qemu.pid"
}

stop_qemu() { # dir
	local dir="$1" pid
	[ -f "$dir/qemu.pid" ] || return 0
	pid="$(cat "$dir/qemu.pid" 2>/dev/null || true)"
	if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null; then
		kill "$pid" 2>/dev/null || true
		wait "$pid" 2>/dev/null || true
	fi
	rm -f "$dir/qemu.pid"
}

wait_result() { # dir log regex timeout-secs
	local dir="$1" log="$2" regex="$3" timeout="$4"
	local start=$SECONDS pid
	while :; do
		if [ -f "$log" ] && grep -qE "$regex" "$log"; then
			return 0
		fi
		pid="$(cat "$dir/qemu.pid" 2>/dev/null || true)"
		if [ -z "$pid" ] || ! kill -0 "$pid" 2>/dev/null; then
			if [ -f "$log" ] && grep -qE "$regex" "$log"; then
				return 0
			fi
			echo "qemu stopped before '$regex' appeared in $log" >&2
			return 1
		fi
		if [ $((SECONDS - start)) -ge "$timeout" ]; then
			echo "timeout after ${timeout}s waiting for '$regex' in $log" >&2
			return 1
		fi
		sleep 2
	done
}

# Waits for the kernel boot banner on the serial console. If the firmware or
# GRUB hangs without booting the kernel, fails after the boot timeout instead
# of waiting for the whole scenario timeout.
wait_boot() { # dir log timeout-secs
	local dir="$1" log="$2" timeout="$3"
	local start=$SECONDS pid
	while :; do
		if [ -s "$log" ] && grep -q "Linux version" "$log"; then
			return 0
		fi
		pid="$(cat "$dir/qemu.pid" 2>/dev/null || true)"
		if [ -z "$pid" ] || ! kill -0 "$pid" 2>/dev/null; then
			echo "qemu exited during boot before the kernel started; qemu output:" >&2
			tail -n 20 "$dir/qemu.out" 2>/dev/null >&2 || true
			return 1
		fi
		if [ $((SECONDS - start)) -ge "$timeout" ]; then
			echo "no kernel boot banner on the serial console after ${timeout}s (firmware/GRUB did not boot the kernel)" >&2
			tail -n 20 "$dir/qemu.out" 2>/dev/null >&2 || true
			return 1
		fi
		sleep 2
	done
}

# Dumps the GPT of a qcow2 disk as sfdisk script format (checks the layout
# the installer wrote, independently of the installer's own verification).
dump_disk_gpt() { # qcow2 raw-out sfdisk-out
	qemu-img convert -O raw "$1" "$2"
	sfdisk -d "$2" > "$3" 2>/dev/null || true
	rm -f "$2"
}

# ---------------------------------------------------------------------------
scenario_two_disks_guard() {
	local name="two-disks-guard" dir="$WORK/two-disks-guard" log="$LOGS/two-disks-guard-serial.log"
	mkdir -p "$dir"
	build_media "$dir" "haos.no_reboot=1"
	create_disk "$dir/sda.qcow2" "$DISK_SIZE"
	cp "$dir/sda.qcow2" "$dir/sda.before.qcow2"
	create_disk "$dir/sdb.qcow2" "$DISK_SIZE"
	cp "$dir/sdb.qcow2" "$dir/sdb.before.qcow2"
	ovmf_args "$name"
	start_qemu "$dir" "$log" \
		-machine q35 -m 2048 -smp 1 -no-reboot -display none -monitor none \
		"${OVMF_ARGS[@]}" \
		-cdrom "$dir/media/haos-installer-x86_64.iso" \
		-device "ich9-ahci,id=ahci" \
		-drive "if=none,id=d1,file=$dir/sda.qcow2,format=qcow2" \
		-device "ide-hd,drive=d1,bus=ahci.0,serial=HAOSSATA00" \
		-drive "if=none,id=d2,file=$dir/sdb.qcow2,format=qcow2" \
		-device "ide-hd,drive=d2,bus=ahci.1,serial=HAOSSATA01" \
		-netdev user,id=n0 -device virtio-net-pci,netdev=n0
	wait_boot "$dir" "$log" 300
	wait_result "$dir" "$log" "HAOS-INSTALLER: RESULT=FAILURE" "$TIMEOUT_GUARD"
	stop_qemu "$dir"
	grep -qF "2 eligible internal disks found" "$log"
	grep -qF "/dev/sda" "$log"
	grep -qF "/dev/sdb" "$log"
	grep -qF -- "pass --target <device>" "$log"
	if grep -qF "RESULT=SUCCESS" "$log"; then echo "installer reported SUCCESS in the guard scenario" >&2; return 1; fi
	qemu-img compare -q "$dir/sda.qcow2" "$dir/sda.before.qcow2"
	qemu-img compare -q "$dir/sdb.qcow2" "$dir/sdb.before.qcow2"
	echo "OK: two-disk guard aborted, listed both disks, left both disks untouched"
}

scenario_nvme_virtio() {
	local name="nvme-virtio" dir="$WORK/nvme-virtio" log
	log="$LOGS/$name-serial.log"
	mkdir -p "$dir"
	build_media "$dir" "haos.no_reboot=1"
	create_disk "$dir/nvme.qcow2" "$DISK_SIZE"
	ovmf_args "$name"
	start_qemu "$dir" "$log" \
		-machine q35 -m 4096 -smp 2 -no-reboot -display none -monitor none \
		"${OVMF_ARGS[@]}" \
		-cdrom "$dir/media/haos-installer-x86_64.iso" \
		-drive "if=none,id=nvm,file=$dir/nvme.qcow2,format=qcow2" \
		-device "nvme,drive=nvm,serial=HAOSNVME01" \
		-netdev user,id=n0 -device virtio-net-pci,netdev=n0
	wait_boot "$dir" "$log" 300
	wait_result "$dir" "$log" "HAOS-INSTALLER: RESULT=SUCCESS" "$TIMEOUT_ONLINE"
	stop_qemu "$dir"
	grep -qF "target (the only eligible internal disk): /dev/nvme0n1" "$log"
	grep -qF "network ready: interface" "$log"
	grep -qF "HAOS release selected:" "$log"
	grep -qF "post-write verification OK" "$log"
	grep -qF "INSTALLATION SUCCEEDED" "$log"
	dump_disk_gpt "$dir/nvme.qcow2" "$dir/nvme.raw" "$dir/nvme.sfdisk.txt"
	grep -qF 'name="hassos-boot"' "$dir/nvme.sfdisk.txt"
	grep -qF 'name="hassos-data"' "$dir/nvme.sfdisk.txt"
	echo "OK: full unattended install to the only (NVMe) disk over virtio-net; HAOS GPT found on the disk"
}

scenario_sata_e1000() {
	local name="sata-e1000" dir="$WORK/sata-e1000" log
	log="$LOGS/$name-serial.log"
	mkdir -p "$dir"
	build_media "$dir" "haos.target=/dev/sda haos.no_reboot=1"
	create_disk "$dir/sda.qcow2" "$DISK_SIZE"
	create_disk "$dir/sdb.qcow2" "$DISK_SIZE"
	cp "$dir/sdb.qcow2" "$dir/sdb.before.qcow2"
	ovmf_args "$name"
	start_qemu "$dir" "$log" \
		-machine q35 -m 4096 -smp 2 -no-reboot -display none -monitor none \
		"${OVMF_ARGS[@]}" \
		-cdrom "$dir/media/haos-installer-x86_64.iso" \
		-device "ich9-ahci,id=ahci" \
		-drive "if=none,id=d1,file=$dir/sda.qcow2,format=qcow2" \
		-device "ide-hd,drive=d1,bus=ahci.0,serial=HAOSSATA00" \
		-drive "if=none,id=d2,file=$dir/sdb.qcow2,format=qcow2" \
		-device "ide-hd,drive=d2,bus=ahci.1,serial=HAOSSATA01" \
		-netdev user,id=n0 -device e1000,netdev=n0
	wait_boot "$dir" "$log" 300
	wait_result "$dir" "$log" "HAOS-INSTALLER: RESULT=SUCCESS" "$TIMEOUT_ONLINE"
	stop_qemu "$dir"
	grep -qF "target (explicit --target): /dev/sda" "$log"
	grep -qF "DHCP lease on eth0" "$log"
	grep -qF "HAOS release selected:" "$log"
	grep -qF "post-write verification OK" "$log"
	grep -qF "INSTALLATION SUCCEEDED" "$log"
	dump_disk_gpt "$dir/sda.qcow2" "$dir/sda.raw" "$dir/sda.sfdisk.txt"
	grep -qF 'name="hassos-boot"' "$dir/sda.sfdisk.txt"
	grep -qF 'name="hassos-data"' "$dir/sda.sfdisk.txt"
	qemu-img compare -q "$dir/sdb.qcow2" "$dir/sdb.before.qcow2"
	echo "OK: full unattended install to SATA /dev/sda over e1000; /dev/sdb untouched; HAOS GPT on sda"
}

scenario_dry_run() {
	local name="dry-run" dir="$WORK/dry-run" log
	log="$LOGS/$name-serial.log"
	mkdir -p "$dir"
	build_media "$dir" "haos.dry_run=1 haos.no_reboot=1"
	create_disk "$dir/nvme.qcow2" "$DISK_SIZE"
	cp "$dir/nvme.qcow2" "$dir/nvme.before.qcow2"
	ovmf_args "$name"
	start_qemu "$dir" "$log" \
		-machine q35 -m 4096 -smp 2 -no-reboot -display none -monitor none \
		"${OVMF_ARGS[@]}" \
		-cdrom "$dir/media/haos-installer-x86_64.iso" \
		-drive "if=none,id=nvm,file=$dir/nvme.qcow2,format=qcow2" \
		-device "nvme,drive=nvm,serial=HAOSNVME01" \
		-netdev user,id=n0 -device virtio-net-pci,netdev=n0
	wait_boot "$dir" "$log" 300
	wait_result "$dir" "$log" "HAOS-INSTALLER: RESULT=DRY-RUN-OK" "$TIMEOUT_ONLINE"
	stop_qemu "$dir"
	grep -qF "DRY RUN summary:" "$log"
	grep -qF "no disk was written" "$log"
	if grep -qF "RESULT=SUCCESS" "$log"; then echo "installer wrote a disk during --dry-run" >&2; return 1; fi
	qemu-img compare -q "$dir/nvme.qcow2" "$dir/nvme.before.qcow2"
	echo "OK: online dry run downloaded and verified the image, wrote nothing"
}

# ---------------------------------------------------------------------------
cleanup() {
	local d
	for d in "$WORK"/*/; do
		[ -f "${d}qemu.pid" ] && stop_qemu "${d%/}"
	done
}
trap cleanup EXIT

main() {
	find_ovmf
	local scenarios=(two-disks-guard nvme-virtio sata-e1000 dry-run)
	if [ -n "$ONLY" ]; then
		case " ${scenarios[*]} " in
		*" $ONLY "*) scenarios=("$ONLY") ;;
		*) die "unknown scenario '$ONLY' (choose from: ${scenarios[*]})" ;;
		esac
	fi
	echo "qemu-smoke-test: OVMF code: $OVMF_CODE"
	echo "qemu-smoke-test: OVMF vars: ${OVMF_VARS:-<combined image, -bios>}"
	echo "qemu-smoke-test: images: $IMAGES"
	local name st
	local passed=() failed=()
	for name in "${scenarios[@]}"; do
		echo "=================== scenario: $name ==================="
		set +e
		( set -e; "scenario_${name//-/_}" )
		st=$?
		set -e
		# Always stop this scenario's QEMU (also after a failure) before the
		# next scenario starts, so a 4 GB guest never competes with the next one.
		stop_qemu "$WORK/$name"
		if [ "$st" -eq 0 ]; then
			passed+=("$name")
			echo "=== PASS: $name"
		else
			failed+=("$name")
			echo "=== FAIL: $name"
			echo "--- last serial lines ($LOGS/$name-serial.log) ---"
			tail -n 40 "$LOGS/$name-serial.log" 2>/dev/null || true
		fi
	done
	echo
	echo "qemu-smoke-test: passed: ${passed[*]:-none}"
	echo "qemu-smoke-test: failed: ${failed[*]:-none}"
	echo "qemu-smoke-test: serial logs: $LOGS"
	[ "${#failed[@]}" -eq 0 ]
}

main "$@"

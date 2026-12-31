# haos-unattended

An unattended installer for **Home Assistant OS** on x86-64 machines, built
with Buildroot 2026.02.3. Boot the installer (UEFI) from a USB stick or an
ISO. It finds the target disk, gets the current stable Home Assistant OS
(`generic-x86-64`) over wired Ethernet, verifies the image **before** it
touches the disk, writes it, verifies the write, and reboots.

The install logic is one static Rust binary (`x86_64-unknown-linux-musl`).
BusyBox and a few shell lines only start it and give it a console. There is
no install logic in shell scripts, no Python, no Node, no Wi-Fi and no GUI.

This is a rebuild of `PocketFR/haos-netinstall` (the original
`haos-installer.sh` + `build-iso.sh`). The installer logic and its safety
rules were ported to Rust and kept; the build moved from a hand-made
initramfs to a pinned Buildroot tree. See [Deviations](#deviations) for every
difference that matters.

On Windows, [`windows/`](windows/) is a desktop creator tool for the install
USB stick. It looks like the official
[Home Assistant Installer](https://github.com/home-assistant/installer) and
writes `haos-installer-x86_64-usb.img` to a USB stick in a few clicks; the
stick then runs the unattended install described here. It can also put the
current Home Assistant OS image on the same stick (offline option), so the
PC needs no network at install time.

---

## Status: what is verified and what is not

Be careful with this section. This repository was written on a Windows
machine without Linux, WSL, Docker, QEMU or a musl C compiler. The evidence
that exists is in [`docs/evidence/`](docs/evidence/):

| Check | Status |
|---|---|
| 90 Rust unit tests (`cargo test`, host) | **Passed** on the development host: `docs/evidence/unit-tests.txt` |
| Host release compile of the crate | **Passed**: `docs/evidence/host-build.txt` |
| Linux/musl type check of the syscall-heavy modules (`console`, `disk`, `diskio`, `efi`, `fat`, `gpt`, `network`, `sysblock`, `timeutil`) | **Passed** (`cargo check --target x86_64-unknown-linux-musl`): `docs/evidence/host-build.txt` |
| Buildroot 2026.02.3 symbols, GRUB module name list, tarball SHA256, download hash-file lookup rules, xorriso 1.5.6 El Torito 65535-sector load-size limit | **Checked** against the extracted Buildroot 2026.02.3 tree and the xorriso 1.5.6 source |
| Upstream release facts (HAOS 18.4 version, URL, HTTP 200/206/404 behaviour, first MiB of the real image parsed: 8 GPT partitions) | **Checked** against GitHub / version.home-assistant.io on 2026-12-30 |
| `bash -n` / `sh -n` on all scripts | **Passed** on the development host |
| Windows creator tool: 52 Rust unit tests (`cd windows && cargo test`, host), including the offline bundle (header, GPT rewrite, payload read-back on a temporary file) | **Passed**: `docs/evidence/windows-creator-tests.txt` |
| Offline stick bundle (`HAOSOFFLINE` partition, installer + creator side) | **Windows side tested on a real 8 GB USB stick**: a synthetic 18 MiB installer image and the real Home Assistant OS 18.4 image (538,830,908 bytes) were written to a SanDisk Cruzer Force stick; GPT, backup GPT, offline header and payload SHA256 were verified independently. **Linux side not run end-to-end**: booting the stick and the installer's lookup, payload copy and offline install have not run on Linux here; there is no QEMU scenario for the offline stick |
| Windows creator tool: release exe (`cd windows && cargo build --release`) | **Passed**: exe of about 5 MB built on the development host |
| Windows creator tool: CLI modes (`--version`, `--help`, `--list-drives`, `--self-test`, `--check-image` on a synthetic USB image and on ISO-like input) | **Passed**: `docs/evidence/windows-creator-cli.txt` |
| Windows creator tool: window (Welcome, Choose the image with the three option cards, file picker with a validated synthetic image, offline download start and 404 error notice, Choose the USB stick, light and dark) | **Looked at** on the development host; no automated UI test |
| Windows creator tool: offline option in the window (Write summary row, confirm dialog, offline progress stages, Done text) | **Looked at** with the real stick attached (elevated start); no automated UI test |
| Windows creator tool: write to a real USB stick (lock, dismount, write, read-back) | **Tested once on a real 8 GB USB stick** (SanDisk Cruzer Force, disk 2) in offline mode: synthetic 18 MiB installer image + real Home Assistant OS 18.4, 513.9 MiB; completed and verified with Get-Partition and a raw read-back (`docs/evidence/windows-creator-cli.txt`). **Not tested**: writing the Buildroot-built `haos-installer-x86_64-usb.img` from Windows (it is made in CI), the online (no HAOS) variant on a real stick (its flash step ran as part of the offline write and from a file via `--self-test`), and booting the written stick on Linux |
| Windows creator tool: "Download the latest image" from GitHub | **Not tested.** The default repository has no release with `haos-installer-x86_64-usb.img` yet |
| Windows creator tool CI job (`windows`) | **Not run here.** Runs the tests, the release build and the CLI smoke test on `windows-latest` |
| Static musl build (`scripts/build-rust.sh`) | **Not run here.** Done by the CI `rust` job |
| Linux `cargo test` (full Linux code paths) | **Not run here.** Done by the CI `rust` job |
| Buildroot build (`scripts/build-buildroot.sh`) | **Not run here.** Done by the CI `buildroot` job |
| ISO + USB assembly (`scripts/make-media.sh`) | **Not run here.** Done by the CI `media` job |
| Offline `--image` install to a loop device | **Not run here.** Done by the CI `loop-offline` job |
| QEMU/OVMF scenarios (NVMe + virtio-net, SATA + e1000, two-disk guard, dry run) | **Not run here.** Done by the CI `qemu` job |
| Physical target hardware (real UEFI boards, real NICs; booting the installer on a PC) | **Not tested.** See `docs/evidence/hardware-matrix.md`. The Windows creator tool did write one real USB stick (row above) |

No log or test result is claimed that does not exist. The CI workflow
(`.github/workflows/ci.yml`) runs every unverified step on Linux and uploads
the logs and serial consoles as artifacts.

---

## Quick start

Build requirements (Linux; Ubuntu 24.04 package names):

```bash
# Rust with the musl target and a musl C compiler (for ring and lzma-sys)
rustup target add x86_64-unknown-linux-musl
sudo apt-get install -y musl-tools file binutils
# Buildroot host tools
sudo apt-get install -y build-essential bison flex gawk gettext libncurses-dev \
  libssl-dev libelf-dev bc rsync unzip zip cpio wget curl file perl python3
# Media assembly
sudo apt-get install -y xorriso mtools dosfstools fdisk util-linux gzip
# Tests only
sudo apt-get install -y qemu-system-x86 qemu-utils ovmf
```

Build:

```bash
bash scripts/build-rust.sh        # static musl binary -> installer/target/x86_64-unknown-linux-musl/release/
bash scripts/build-buildroot.sh   # Buildroot 2026.02.3 -> build/br-output/images/{bzImage,rootfs.cpio.gz,efi-part/...}
bash scripts/make-media.sh        # -> dist/haos-installer-x86_64.iso, dist/haos-installer-x86_64-usb.img, dist/SHA256SUMS
```

Use:

* **USB stick**: `sudo dd if=dist/haos-installer-x86_64-usb.img of=/dev/sdX bs=4M conv=fsync status=progress`
  (double-check the device and check `sha256sum -c dist/SHA256SUMS`).
* **CD-ROM / virtual media / VM**: attach `dist/haos-installer-x86_64.iso`.
  The ISO is UEFI-only and is not isohybrid: do not `dd` it to a USB stick,
  use the USB image.
* Boot the machine in **UEFI mode** with wired Ethernet and DHCP. After 3 s
  GRUB starts the installer. It writes the only eligible internal disk and
  reboots. With more than one eligible disk it stops and lists them; pass
  `--target` (or `haos.target=` on the kernel command line) to choose.

Command line (`haos-installer --help`):

```
--dry-run             Discover, download and verify the image; write nothing
--target <DEVICE>     Install to this disk (/dev/nvme0n1, /dev/sda,
                      /dev/disk/by-id/...). Default: the only eligible disk
--image <PATH>        Use a local haos_generic-x86-64-<version>.img.xz file
                      (offline mode: no network, no version discovery)
--reinstall           Allow a target that already holds a Home Assistant OS
--no-reboot           Test mode: do not reboot; exit non-zero on failure
-h, --help / -V, --version
```

The installer runs with no arguments from BusyBox init. The same options can
be given on the kernel command line for tests (GRUB passes them through):
`haos.target=<device>`, `haos.image=<path>`, `haos.dry_run=1`,
`haos.reinstall=1`, `haos.no_reboot=1`. Command line arguments win.

Every run ends with a machine-readable marker on the console:

```
HAOS-INSTALLER: RESULT=SUCCESS
HAOS-INSTALLER: RESULT=DRY-RUN-OK
HAOS-INSTALLER: RESULT=FAILURE: <reason>
```

---

## Windows creator tool (`windows/`)

`windows/` is a native Windows app (Rust + egui) that writes
`haos-installer-x86_64-usb.img` to a USB stick. It looks like the official
[Home Assistant Installer](https://github.com/home-assistant/installer) for
Windows: the same palette (`#006787` primary in light mode, `#7bd4fb` in
dark mode, `#00883c` / `#5dc36f` success, `#b30532` / `#fd8f90` error),
Segoe UI, 12 px cards, pill buttons, the header with Back and the three
steps Image - Drive - Write, and a gear that switches between light and
dark. The window icon and the Home Assistant logo are drawn in code; there
are no binary assets. It is this project's own tool: it writes the
unattended installer image described here, not the image of the official
installer. The footer says "Unofficial project - Not affiliated with the
Home Assistant project".

Flow:

1. **Welcome** - "Let's go".
2. **Image** - *Download the latest image* takes the assets
   `haos-installer-x86_64-usb.img` and `SHA256SUMS` from the latest stable
   GitHub release of `cronner/haos-unattended` (change it with
   `--repo owner/name` or `HAOS_CREATOR_REPO`), checks the SHA256, inspects
   the file and keeps it in `%LOCALAPPDATA%\haos-unattended\cache` (or the
   temp folder). *Use an image file on this PC* opens a file picker; a file
   dropped on the window works too. Every file is validated before it is
   accepted: GPT, an EFI system partition named `HAOSINSTALL`, a FAT boot
   sector labelled `HAOSINSTALL`. The `.iso` is rejected with a hint.
   *Offline installer (Home Assistant OS on the stick)* downloads the same
   installer image and then the current Home Assistant OS image: the version
   comes from `https://version.home-assistant.io/stable.json`
   (`hassos["generic-x86-64"]`), the file from
   `https://github.com/home-assistant/operating-system/releases/download/<v>/haos_generic-x86-64-<v>.img.xz`
   (about 515 MiB for HAOS 18.4, kept in the cache folder and reused for the
   same version). Its SHA256 is computed on the PC (upstream publishes no
   checksum file for it) and its xz header is checked.
3. **USB stick** - only disks on the USB or SD bus are listed; internal
   disks, including the system disk, never appear. One stick is selected
automatically; several are shown as cards, and *Refresh* scans again.
   Without administrator rights the stick can still be picked; the Write
   step then offers *Restart as administrator* (UAC). The image and the
   stick are passed to the new process (`--image`, `--disk`), and with the
   offline option also the Home Assistant OS file (`--haos`), so it
   continues where the user left off instead of starting over.
4. **Write** - summary of image and stick, a warning that the whole stick is
   erased, *Erase and write*, then the confirmation dialog "Erase drive and
   create?". The progress view shows Writing, Verifying and Done. With the
   offline option the summary has an extra `HOME ASSISTANT OS` row, the
   dialog lists the offline version, and a stick that is too small (less than
   about 580 MiB for HAOS 18.4) is refused before anything is erased. The
   progress view then has a fourth stage, *Offline image*.
5. **Done** - "Installer USB is ready!" with the next steps for the PC (for
   the offline option the last step says that Home Assistant OS comes from
   the stick and no network is needed).

Offline option (how the OS image is stored): the EFI system partition is
not touched. The tool extends the stick's GPT with a second partition named
`HAOSOFFLINE` (type "Linux filesystem data", raw bytes, no filesystem) right
after the ESP, rounded up to whole MiB, and writes a backup GPT at the end of
the stick. The partition starts with a 512-byte header block: a 96-byte
header - magic `HAOSOFF1`, payload length (u64 little-endian), SHA256 of the
payload, version as ASCII (for example `18.4`) - followed by zero padding to
a sector boundary; the raw `.img.xz` file starts at offset 512. The primary
and backup GPT headers and entry arrays are rebuilt with correct CRC32 values,
and the existing protective MBR sector is kept. The offline part runs in the
same locked, dismounted disk session as the image write (a new write handle
on the same locked disk, so volume letters are never used again). Before
anything is erased the cached Home Assistant OS file is hashed again and
must match the downloaded SHA256. Every raw write is sector aligned: the
primary GPT is written as one padded block at offset 0, the backup GPT as one
33-sector block at the end, and the header block + payload in 4 MiB chunks
(the last chunk is zero-padded to 4096 bytes). Then the tool flushes, reads
the GPTs back, and hashes the header block + payload through the unbuffered
handle. No filesystem is mounted or formatted on Windows, and the Linux
installer does not need FAT/VFAT support for it. Nothing changes in the
release assets: the normal `haos-installer-x86_64-usb.img` is the base of
both modes.

Safety: the write thread checks admin rights again and re-reads the disk
list, refuses a stick that disappeared or changed (disk number, size and
reported vendor/product must match), locks and dismounts the stick's
volumes, writes in 4 MiB chunks (the last chunk is zero-padded to 4096
bytes), flushes, then reads the written range back **unbuffered** and
compares its SHA256 with the image. Disks that carry the running Windows
installation are excluded by disk number and, as a fallback, by the
`SystemDrive` letter.

Build (Windows 10/11 x64, Rust stable with the MSVC toolchain):

```powershell
cd windows
cargo test                 # 52 unit tests
cargo build --release      # -> target\release\haos-unattended-creator.exe
```

Command line modes (the CI `windows` job runs them too):

```
--repo <owner/name>    GitHub repository for "Download the latest image"
                       (default: cronner/haos-unattended, or $HAOS_CREATOR_REPO)
--image <file>         Start with this image (used when the tool restarts
                       itself as administrator)
--disk <number>        Select this USB disk number (used with --image)
--haos <file>          Home Assistant OS image for the offline installer
                       (used with --image after the administrator restart)
--list-drives          List the USB sticks this tool would offer, then exit
--check-image <file>   Validate an installer USB image
--self-test            Write a 5 MiB test pattern to a temporary file through
                       the Win32 writer (4 MiB chunks, unbuffered read-back)
                       and verify the SHA256; no disk is touched
-h, --help / -V, --version
```

Status: the 52 unit tests pass, the release exe builds, the CLI modes were
run (`docs/evidence/windows-creator-cli.txt`), and the window was looked at
on the development host (Welcome, Choose the image with three option cards,
the file picker with a synthetic 18 MiB USB image, the offline card while it
checks the release and its 404 error notice, Choose the USB stick, light and
dark theme; starting the exe with `--image <image> --disk 0`, the hand-off
used by *Restart as administrator*, opened at the Choose the USB stick step
with the Image step marked done; with `--haos` a missing offline file keeps
the tool on Choose the image with an error, and a valid file continues to
Choose the USB stick).
Real stick test (2026-12-31): with an elevated start (`--image`, `--haos`,
`--disk 2`) the tool wrote a synthetic 18 MiB installer image and the real
Home Assistant OS 18.4 image (downloaded with curl, 538,830,908 bytes) to a
SanDisk Cruzer Force 8 GB stick. The Write screen, confirm dialog, all
offline progress stages and the Done screen were looked at; afterwards
Get-Partition and a raw read-back confirmed the primary and backup GPT CRCs,
the two partitions (`HAOSINSTALL`, `HAOSOFFLINE`), the header (`HAOSOFF1`,
version 18.4, 538,830,908 bytes) and a payload SHA256 equal to the
downloaded file (`docs/evidence/windows-creator-cli.txt`). The test exposed
and fixed three bugs: `VOLUME_DISK_EXTENTS` was parsed at the wrong offset
(the stick was not found without admin rights), sticks without a drive
letter got no size without admin rights (now read with
`IOCTL_DISK_GET_DRIVE_GEOMETRY_EX`), and the confirm dialog overlapped its
last row with the buttons when the offline row was present.
Not yet verified: "Download the latest image" and the offline download
against a real release (the repository has no release with
`haos-installer-x86_64-usb.img` yet; the Home Assistant OS download itself
was not run through the tool), writing the real Buildroot-built USB image
from Windows (a synthetic image was used), the *Restart as administrator*
button itself (the exe was started elevated directly; the UAC hand-off
arguments were the same), and booting the written stick on a PC (the Linux
installer's offline path has not run). The exe is not code-signed, so
SmartScreen may warn on first start.

---

## How it works

### Boot chain

1. UEFI firmware loads `\EFI\BOOT\BOOTX64.EFI`, the GRUB 2.12 x86-64 EFI
   image built by Buildroot (modules built in: `boot linux ext2 fat squash4
   part_msdos part_gpt iso9660 normal efi_gop search search_fs_file probe
   echo test sleep reboot halt`).
2. Both media carry the same GRUB EFI binary, `grub.cfg`, `bzImage` and
   `rootfs.cpio.gz`, in two ESP layouts:
   * **ISO**: an 8 MiB FAT16 El Torito ESP (label `HAOSINSTALL`, volume ID
     `48414f53`) with only `EFI/BOOT/BOOTX64.EFI` and `EFI/BOOT/grub.cfg`.
     The kernel and initramfs are in the ISO 9660 root (`/boot/bzImage`,
     `/boot/rootfs.cpio.gz`). The ESP stays under the El Torito 16-bit load
     size limit (65535 sectors = 32 MiB - 512 bytes): xorriso records load
     size 0 for a larger EFI boot image, and several firmwares refuse that.
   * **USB image**: a GPT disk whose single ESP (type `C12A7328-...`, name
     `HAOSINSTALL`, start sector 2048, 64 MiB FAT32, same label and volume
     ID) holds `EFI/BOOT/*` and `/boot/*`.
3. `grub.cfg` (timeout 3 s, default entry 0):
   * `search --no-floppy --file --set=root /boot/rootfs.cpio.gz`,
   * `probe --set=haos_boot_partuuid --part-uuid $root`,
   * loads `bzImage` + `rootfs.cpio.gz` with
     `console=tty0 console=ttyS0,115200n8 rdinit=/sbin/init loglevel=7
     haos.boot.partuuid=$haos_boot_partuuid`.
4. The kernel (6.18.33, all drivers built in, no modules) unpacks the
   initramfs and runs BusyBox init. `/etc/inittab` runs
   `::sysinit:/etc/init.d/rcS` (mounts proc, sysfs, devtmpfs, devpts, run,
   efivarfs; creates `/var/log -> /tmp/log`), then
   `::once:/usr/bin/haos-installer`. There is no getty and no shell.

### Install pipeline (`installer/src/pipeline.rs`)

1. **Disks.** List `/sys/block`, read size, model, serial, removable flag,
   USB attachment (sysfs path contains a `usbN` node), virtual device name
   and the primary GPT of every disk. Identify the installer's own boot disk
   from `haos.boot.partuuid=` (matched against `/sys/class/block/*/uevent`
   `PARTUUID`) or, as fallback, by the FAT label `HAOSINSTALL` on any block
   device. Print every disk with its role (`candidate` or `excluded: ...`).
2. **Target selection** (fail fast, before any network activity):
   * auto-select only when **exactly one** disk is internal, non-removable,
     not USB-attached, has a backing device, is at least 32,000,000,000
     bytes, and is not the boot disk;
   * two or more eligible disks: abort and list all of them with model,
     serial, size and partitions;
   * `--target` names a disk directly (partitions and files are refused);
     the boot-disk guard and the 32 GB minimum still apply;
   * a disk that already carries `hassos-boot` or `hassos-data` is refused
     unless `--reinstall` is given.
3. **Image source.**
   * Offline stick (no `--image`): if the boot disk's GPT has a partition
     named `HAOSOFFLINE`, its 96-byte header is read (magic `HAOSOFF1`,
     payload length, SHA256, version). After a `MemAvailable` check
     (payload + 256 MiB) the payload (partition offset 512) is copied to RAM
     (`/tmp/haos_generic-x86-64-<version>.img.xz`) and must match the header
     SHA256. The copy then takes the local `--image` path, with the header
     SHA256 as the official hash. A `HAOSOFFLINE` partition that is
     malformed or damaged is an error; the installer does not silently fall
     back to the network. No such partition means the online path.
   * `--image <path>`: the file name must be
     `haos_generic-x86-64-<version>.img.xz` (a wrong board would produce a
     disk that boots nothing). Network and release discovery are skipped. A
     `<path>.sha256` sidecar is checked if present.
   * Online: wired interfaces only (`eth*`, `enp*`, `eno*`, `ens*` with a
     backing device, no wireless). BusyBox `udhcpc -n -q -t N -T 4 -s
     /usr/share/udhcpc/default.script` gets a lease within 30 s overall,
     trying interfaces with carrier first. On failure the installer dumps
     `ip link` and the NIC lines of `dmesg`.
4. **Clock before TLS.** SNTP over UDP to `time.cloudflare.com`,
   `pool.ntp.org`, `time.google.com` (3 s each); if all fail, the `Date`
   header of `http://version.home-assistant.io/stable.json`; if that fails,
   a local clock that is already plausible (2024..2100) is accepted with a
   warning. Otherwise the install stops before any HTTPS request.
5. **Release discovery.** `https://version.home-assistant.io/stable.json`,
   key `hassos["generic-x86-64"]` (must report channel `stable`). Only when
   that is unreachable or silent: GitHub
   `/repos/home-assistant/operating-system/releases/latest`, which is
   accepted only when it is not a draft, not a pre-release, has a strict
   numeric version tag and actually carries the `generic-x86-64` asset.
   URL: `https://github.com/home-assistant/operating-system/releases/download/<v>/haos_generic-x86-64-<v>.img.xz`.
6. **Download to RAM.** `HEAD` must be 200, a binary Content-Type
   (`application/octet-stream`, `binary/octet-stream`, `application/x-xz`,
   `application/x-lzma`) and give a size. `MemAvailable` must be at least
   image size + 256 MiB, otherwise the installer aborts **before** any
   download and before any disk write. The file is staged in RAM
   (`/tmp/haos.img.xz`). Up to 5 attempts; every retry sends
   `Range: bytes=<bytes on disk>-`, requires HTTP 206 with a matching
   `Content-Range` start (or a fresh 200, which restarts the file), and
   re-checks Content-Type and total size. HTTP 416 drops the partial file.
   HTML error pages are rejected before a single byte is stored.
7. **Verify before touching the disk.** The whole `.img.xz` is decoded once
   with `xz2` (validates the xz stream checksums; a corrupt or truncated
   file stops here), the SHA256 of the compressed file and of the raw image
   are computed, and the primary GPT of the raw image is parsed and must
   contain `hassos-boot` and `hassos-data`. If a `.sha256` sidecar exists
   (upstream or local) it must match the compressed file. `--dry-run` stops
   here and prints the summary.
8. **Write.** Zero the first and last 16 MiB of the target, then stream the
   xz file through a bounded pipeline (decompressor thread -> channel of at
   most 3 x 2 MiB buffers -> writer) onto the target while computing the
   SHA256 of the decompressed stream. That hash must equal the pre-write
   raw image hash; then `fsync`.
9. **Post-write verification.** `BLKRRPART` (retried on `EBUSY`), check that
   `/sys/class/block/<disk>pN` exists for every expected partition with the
   expected `PARTNAME`, read the GPT back from the disk and compare every
   partition (name, LBAs, type and unique GUID), drop caches
   (`posix_fadvise` + `/proc/sys/vm/drop_caches`), then read the written
   range back from the disk and compare its SHA256 with the raw image hash.
10. **UEFI boot order (best effort).** With `efibootmgr`: remove stale
    entries that point at the target's partitions, create `HAOS` on
    partition 1 with `\EFI\BOOT\BOOTX64.EFI`, move it to the front of
    `BootOrder` (fallback `-n` BootNext). Failures are logged only.
11. **Summary and reboot.** Print version, target, partitions, sizes and
    both SHA256 values, then reboot after 10 s. On failure the installer
    prints `RESULT=FAILURE`, dumps the captured log to the console and stays
    there (no shell, no reboot). `--no-reboot` turns both endings into a
    normal exit (0 on success, 1 on failure) for tests.

All installer output goes to stdout (the console BusyBox init gives it), is
mirrored to `/dev/tty0` and `/dev/ttyS0` when those are different devices,
and is written to `/var/log/haos-install.log` (RAM, symlinked to
`/tmp/log`).

### Image (Buildroot `br2-external` tree)

* **Architecture**: baseline x86-64 (`BR2_x86_x86_64`), runs on every
  x86-64 CPU; Buildroot internal musl toolchain; kernel headers taken from
  the kernel being built. The target rootfs is dynamically linked (needed
  for `efibootmgr`); the installer binary is static.
* **Init**: BusyBox init + mdev, BusyBox shell as `/bin/sh`, no getty.
  BusyBox applets used: `udhcpc`, `ifconfig`, `route`, `ip`, `dmesg`,
  `mdev`, `mount`, `grep`, `mknod`.
* **Kernel** (`board/haos-installer/kernel.config` on top of
  `x86_64_defconfig`, version 6.18.33): built in
  `BLK_DEV_NVME`, `SATA_AHCI`, `ATA_PIIX`, `BLK_DEV_SD`, `USB_STORAGE`,
  `USB_UAS`, `VIRTIO_BLK`, `VIRTIO_PCI`, `USB_XHCI_HCD`, `USB_EHCI_HCD`,
  `USB_OHCI_HCD`, `E1000`, `E1000E`, `IGB`, `IGC`, `IXGBE`, `R8169`,
  `USB_USBNET`, `USB_RTL8152`, `MII`, `VIRTIO_NET`, `FB`, `FB_EFI`,
  `FRAMEBUFFER_CONSOLE`, `VT`, `VT_CONSOLE`, `VGA_CONSOLE`,
  `SERIAL_8250_CONSOLE`, `BLK_DEV_INITRD`, `RD_GZIP`, `DEVTMPFS`,
  `DEVTMPFS_MOUNT`, `TMPFS`, `EFI`, `EFI_STUB`, `EFI_PARTITION`,
  `EFIVAR_FS`, `FW_LOADER`, `RTC_CLASS`, `RTC_HCTOSYS`, `RTC_DRV_CMOS`.
  Off: `MODULES`, `DRM`, `SOUND`, `WLAN`, `CFG80211`, `BT`,
  `MEDIA_SUPPORT`.
* **Firmware**: only `linux-firmware` bits for wired Realtek NICs
  (`BR2_PACKAGE_LINUX_FIRMWARE_RTL_8169`, `..._RTL_815X`). They land in
  `/lib/firmware/rtl_nic` inside the initramfs.
* **TLS roots**: compiled into the binary with `webpki-roots` (Mozilla
  store) and validated by `rustls` + `ring`; nothing on disk is trusted (see
  `rootfs-overlay/etc/ssl/certs/README`).
* **UEFI boot order**: `efibootmgr` (`BR2_PACKAGE_EFIBOOTMGR=y`, selects
  `efivar` and `popt`).
* **GRUB 2.12**: `BR2_TARGET_GRUB2_X86_64_EFI=y` only; produces
  `efi-part/EFI/BOOT/bootx64.efi`.
* **Initramfs**: `BR2_TARGET_ROOTFS_CPIO_GZIP=y` ->
  `rootfs.cpio.gz`, shared byte for byte by the ISO and the USB image.
* `BR2_DOWNLOAD_FORCE_CHECK_HASHES=y`: every Buildroot download must match
  a hash. GRUB 2.12 has a hash in the Buildroot tree. For the custom kernel
  version, Buildroot 2026.02.3 keeps the 6.18.33 hash only in
  `linux/from-6.17/linux.hash`, which its hash-file lookup does not consult
  for custom versions (it checks `<pkgdir>/<ver>/<pkg>.hash`,
  `<pkgdir>/<pkg>.hash` and the same paths under each `BR2_GLOBAL_PATCH_DIR`
  entry). The br2-external tree therefore adds
  `board/haos-installer/patches/linux/linux.hash` and
  `patches/linux-headers/linux-headers.hash` (kernel.org SHA256
  `6f16ff30...af0fb782` for `linux-6.18.33.tar.xz`) and sets
  `BR2_GLOBAL_PATCH_DIR` to that patches directory, so the kernel and
  header downloads are hash-checked.

### Media (`scripts/make-media.sh`)

Two ESP images are built (both label `HAOSINSTALL`, volume ID `48414f53`,
1-sector clusters so the cluster counts are valid FAT16/FAT32):

* **ISO ESP: 8 MiB FAT16** with `EFI/BOOT/BOOTX64.EFI` and
  `EFI/BOOT/grub.cfg` only. It is the El Torito EFI boot image (`xorriso -as
  mkisofs -R -J -V HAOSINSTALL --efi-boot boot/esp.img -no-emul-boot`).
  El Torito stores the load size in 16 bits; xorriso 1.5.6 records 0 for an
  EFI image above 65535 sectors (32 MiB - 512 bytes) and warns "Boot image
  load size exceeds 65535 blocks", which some UEFI firmwares refuse to
  boot. The ISO root carries the kernel and initramfs: `/boot/bzImage`,
  `/boot/rootfs.cpio.gz`, `/boot/grub.cfg`, `/LICENSE`; GRUB's built-in
  `iso9660` module finds them with `search --file`.
* **USB ESP: 64 MiB FAT32** with `EFI/BOOT/*` and `/boot/bzImage`,
  `/boot/rootfs.cpio.gz`. `haos-installer-x86_64-usb.img` is a GPT disk
  (`label-id 48414f53-484f-5349-4e53-54414c4c0001`) with that ESP at sector
  2048. Write it with `dd` to a USB stick and boot in UEFI mode.
* `SHA256SUMS` covers the ISO, the USB image, `bzImage`, `rootfs.cpio.gz`,
  `BOOTX64.EFI` and `grub.cfg` (all copied to `dist/`).
* `--kernel-args "..."` appends arguments to the `linux` line of the
  embedded `grub.cfg`; only the QEMU tests use it.

### Tests

Unit tests (`cd installer && cargo test`, 90 tests) never touch a real block
device:

* `disk.rs`: internal-only filtering, removable/USB exclusion, boot-disk
  exclusion (auto and explicit), two-disk abort listing both disks, `--target`
  resolution, loop devices allowed only as explicit targets and never as the
  boot disk, 32 GB minimum, existing-HAOS guard and `--reinstall`.
* `gpt.rs`: GPT CRC32 header/entry checks, partition numbers with holes,
  truncation, HAOS vs non-HAOS layouts, GUID/PARTUUID formatting, CRC test
  vector.
* `fat.rs`: FAT12/16/32 volume label parsing.
* `release.rs`: version syntax, stable channel parsing (board key, not the
  Home Assistant Core key), wrong channel, missing board, draft /
  pre-release / tag-only / missing-asset GitHub releases, stable-first
  selection, official URL construction.
* `download.rs`: `Content-Range` parsing, binary Content-Type whitelist,
  SHA256 sidecar parsing; against a local `TcpListener`: interrupted
  download resumes with `Range` and ends byte-identical, HTML error page is
  refused before a file is created, HTTP 404 is not retried.
* `image.rs`: image file-name classification; corrupted xz (flipped byte)
  and truncated xz rejected; valid xz with a non-HAOS GPT rejected; full
  pre-write inspection, bounded stream write to a temporary regular file
  with hash check, mismatched hash/size detection, read-back hash.
* `verify.rs`: partition presence/naming, GPT layout comparison.
* `efi.rs`: `efibootmgr` output parsing, `HAOS` entry detection, boot-order
  rewrite without duplicates, PARTUUID matching.
* `time_sync.rs` / `timeutil.rs`: SNTP request packet, reply validation
  (stratum, mode, plausibility), epoch offset, HTTP `Date` parsing,
  plausibility window, civil date round trips.
* `sysblock.rs`: partition naming rules (`sda1`, `nvme0n1p1`), PARTUUID
  normalisation, cmdline extraction, uevent parsing.
* `offline.rs`: offline header parsing and rejection of bad headers, a
  golden header layout shared with the Windows tool, `HAOSOFFLINE`
  partition selection by name, payload extraction (offset 512) to a
  temporary file with SHA256 check, damaged and short payloads rejected with
  the output file removed.
* `cli.rs`: argv and kernel command line parsing, precedence.
* `console.rs`: log file mirroring.

The Windows tool has its own unit tests (`cd windows && cargo test`, 52
tests). For the offline bundle they cover: CRC32 test vector, header round
trip and the same golden layout as the installer, partition planning after
the ESP, stick-too-small refusal, primary and backup GPT building with the
preserved ESP entry, reading a source GPT from a file, offline write to a
temporary file (MBR kept, GPTs, header block, payload at the right sector
aligned offsets, zero padding, read-back hash), detection of a read-back
mismatch and of a payload hash mismatch. They also cover the drive
enumeration parsers, including bytes captured from the real test stick.

QEMU/OVMF smoke tests (`scripts/qemu-smoke-test.sh`, run by CI): boot the
real media with OVMF and check the serial console:

| Scenario | Disks / NIC | Expectation |
|---|---|---|
| `two-disks-guard` | 2x SATA AHCI, virtio-net | `RESULT=FAILURE`, both disks listed, `pass --target` hint, both disks unchanged |
| `nvme-virtio` | 1x NVMe, virtio-net | full online install to `/dev/nvme0n1`; `RESULT=SUCCESS`; HAOS GPT (`hassos-boot`, `hassos-data`) found on the disk afterwards |
| `sata-e1000` | 2x SATA AHCI, e1000, `haos.target=/dev/sda` | full online install to `/dev/sda`; DHCP on `eth0`; `RESULT=SUCCESS`; `hassos-boot`/`hassos-data` on sda; `/dev/sdb` byte-identical to before |
| `dry-run` | 1x NVMe, virtio-net, `haos.dry_run=1` | `RESULT=DRY-RUN-OK`; disk byte-identical to before |

CI `loop-offline` job: builds a fake HAOS image (`scripts/make-test-image.sh`:
valid GPT with `hassos-boot`/`hassos-data`, xz, `.sha256`), attaches a 40 GB
sparse file as a loop device and runs `haos-installer --image <fake> --target
/dev/loopN --no-reboot`; then compares the first 64 MiB of the loop device
with the decompressed image and checks the GPT with `sfdisk -d`.

CI (`.github/workflows/ci.yml`):

1. `rust`: `cargo test --locked` on Linux, `scripts/build-rust.sh`, checks
   the binary is statically linked (no `INTERP`), runs `--version`/`--help`.
2. `loop-offline`: offline install to a loop device.
3. `buildroot`: caches `build/dl`, runs `scripts/build-buildroot.sh`, checks
   the artifacts, checks the initramfs contents (installer binary static,
   inittab, rcS, udhcpc script, efibootmgr, rtl_nic firmware) and the
   effective kernel `.config` (drivers `=y`, `CONFIG_MODULES` off, DRM /
   SOUND / WLAN / CFG80211 off).
4. `media`: assembles the ISO, USB image and `SHA256SUMS`; validates the ISO
   El Torito EFI entry including its recorded load size (non-zero and at most
   65535 sectors), the ISO root files, the USB GPT (ESP, start 2048, name,
   type) and the FAT32 label in the USB ESP; uploads `media` and the logs.
5. `qemu`: runs all four QEMU scenarios and uploads the serial logs.
6. `windows`: on `windows-latest`, runs `cargo test --locked` and
   `cargo build --release --locked` in `windows/`, runs the CLI smoke test
   (`--version`, `--help`, `--list-drives`, `--self-test`; the self-test
   writes and verifies a 5 MiB file on the runner) and uploads
   `haos-unattended-creator.exe` and the logs.
7. `release` (only on tags `v*`): publishes `haos-installer-x86_64.iso`,
   `haos-installer-x86_64-usb.img`, `bzImage`, `rootfs.cpio.gz`,
   `BOOTX64.EFI`, `grub.cfg`, `SHA256SUMS`, the bare `haos-installer`
   binary and `haos-unattended-creator.exe` as release assets.

Artifacts: `haos-installer-bin`, `buildroot-images`, `media`,
`haos-unattended-creator-windows`, and the log bundles `logs-rust`,
`logs-loop-offline`, `logs-buildroot`, `logs-media`, `qemu-serial-logs`,
`logs-windows-creator`.

---

## Repository layout

```
installer/                     Rust crate: the complete install engine
  Cargo.toml, Cargo.lock
  src/main.rs                  entry point, result markers, reboot/halt
  src/cli.rs                   argv + kernel cmdline options
  src/pipeline.rs              orchestration of the steps above
  src/disk.rs                  disk model + target selection rules
  src/sysblock.rs              /sys/block, /sys/class/block, boot disk detection
  src/gpt.rs                   GPT reader (CRC-checked)
  src/fat.rs                   FAT volume label reader (boot medium fallback)
  src/diskio.rs                wipe, BLKRRPART, drop caches, reboot, MemAvailable
  src/download.rs              HTTPS agent, HEAD checks, retry + Range resume
  src/image.rs                 file-name check, xz inspect, stream write, read-back
  src/release.rs               stable.json + GitHub fallback, URL
  src/time_sync.rs             SNTP + HTTP Date fallback + clock_settime
  src/timeutil.rs              UTC formatting/parsing
  src/network.rs               wired interface list, udhcpc, diagnostics
  src/verify.rs                post-write partition/GPT checks
  src/efi.rs                   efibootmgr boot order
  src/console.rs               console mirror + RAM log file
buildroot/br2-external/        Buildroot external tree (name HAOS_INSTALLER)
  external.desc, external.mk, Config.in
  configs/haos_installer_x86_64_defconfig
  board/haos-installer/kernel.config
  board/haos-installer/grub.cfg
  board/haos-installer/patches/linux/linux.hash
  board/haos-installer/patches/linux-headers/linux-headers.hash
  board/haos-installer/rootfs-overlay/{etc/inittab,etc/init.d/rcS,
      usr/share/udhcpc/default.script,etc/ssl/certs/README}
  package/haos-installer/{Config.in,haos-installer.mk}
scripts/
  build-rust.sh                static musl build
  build-buildroot.sh           pinned Buildroot 2026.02.3 download + build
  make-media.sh                ESP, ISO, USB image, SHA256SUMS
  make-test-image.sh           fake HAOS image for the loop test
  qemu-smoke-test.sh           QEMU/OVMF scenarios
windows/                       Windows creator tool (Rust + egui, native .exe)
  Cargo.toml, Cargo.lock
  src/main.rs                  entry point, CLI modes (--list-drives, --check-image, --self-test)
  src/app.rs                   the window: Welcome, Image, Drive, Write, Progress, Done
  src/theme.rs                 palette and Segoe UI fonts of the official installer
  src/widgets.rs               painting: cards, pill buttons, notices, steps, logo
  src/icon.rs                  window icon, drawn in code
  src/drives.rs                USB/SD disk enumeration (Win32)
  src/syswin.rs                Win32 handle, ioctls, admin check, UAC restart
  src/writer.rs                lock/dismount, 4 MiB chunks, unbuffered read-back verify
  src/source.rs                GitHub release download + SHA256SUMS check
  src/image.rs                 USB image validation (GPT, ESP, FAT label)
  src/util.rs                  SHA256, SHA256SUMS parsing, formatting
.github/workflows/ci.yml       tests, Buildroot, media, QEMU, loop test, Windows creator, release
docs/evidence/                 what was tested, logs, hardware matrix
README.md, LICENSE, .gitignore, .gitattributes
```

---

## Deviations

These are the differences from the original request and from
`haos-installer.sh`. They are deliberate.

1. **UEFI only; legacy BIOS is not supported.** GRUB is built only for
   `x86-64-efi`; SeaBIOS was not tested, so BIOS/CSM machines are documented
   as unsupported instead of claiming they work. Secure Boot is unsupported
   too (GRUB is unsigned).
2. **No upstream SHA256 or signature exists for the image.** Checked on
   2026-12-30: `haos_generic-x86-64-18.4.img.xz.sha256` returns HTTP 404 and
   no signature file is published for `.img.xz`. The installer therefore:
   decodes the complete xz stream before erasing (this validates the xz
   stream checksums and rejects truncated/corrupt files), computes and logs
   the SHA256 of both the compressed file and the raw image, checks the raw
   image hash against a `.sha256` sidecar whenever one is present (upstream
   or a local sidecar next to `--image`), enforces the raw image hash on the
   write stream, and compares the full read-back hash against it. What this
   does **not** give is cryptographic proof that the image came from Home
   Assistant: that trust rests on GitHub's HTTPS (with the compiled-in
   Mozilla roots and the clock synced first) and on the image name, version
   and GPT markers. If upstream starts publishing a `.sha256` sidecar, it is
   used automatically.
3. **RAM staging is mandatory.** The image is always downloaded completely
   to RAM and verified before the target is erased; there is no
   download-to-disk stream mode. The installer aborts before downloading if
   `MemAvailable` is below image size + 256 MiB (about 770 MiB for HAOS
   18.4: 538,830,908 bytes compressed). The stage-and-verify approach is the
   original script's behaviour; it is stated here because it sets a minimum
   RAM requirement.
4. **Time sync before TLS.** SNTP first, then the HTTP `Date` header of a
   plain-HTTP request to `version.home-assistant.io` as fallback, then a
   local clock that is already plausible (2024..2100) with a warning;
   otherwise fail closed before any HTTPS connection. The plain-HTTP
   fallback only sets the clock and cannot bypass certificate validation.
5. **Trusted CA roots are compiled into the binary** (`webpki-roots` +
   `rustls` + `ring`) instead of files in `/etc/ssl/certs`. Nothing on the
   initramfs file system is trusted for TLS.
6. **`--image` file name is enforced** (`haos_generic-x86-64-<version>.img.xz`;
   `generic-x86_64` is accepted as the same board). A wrong-board image would
   otherwise pass the GPT check only by luck and produce an unbootable disk.
   The offline path shares the whole verification and write pipeline with
   the online path, including the 32 GB minimum and the existing-HAOS guard.
   The offline stick bundle (`HAOSOFFLINE` partition) feeds the same local
   image path: its SHA256 comes from the stick header and is checked when
   the payload is copied from the stick to RAM.
7. **Disk selection is slightly stricter than "single disk".** Only
   internal, non-removable, non-USB, backed devices of at least 32 GB are
   candidates; the boot disk is always excluded (by PARTUUID from the kernel
   command line, or FAT label `HAOSINSTALL` as fallback). If the boot disk
   cannot be identified the installer warns and continues; removable/USB
   media are still excluded by their sysfs flags. An explicit `--target` may
   name a virtual device (loop devices in CI) but never the boot disk.
8. **Extra test options**: `--reinstall`, `--no-reboot`, and the kernel
   command line keys `haos.target`, `haos.image`, `haos.dry_run`,
   `haos.reinstall`, `haos.no_reboot`. They exist so the QEMU tests steer
   the same production binary and so a re-install can be confirmed on
   purpose. Production runs use none of them.
9. **Result markers** (`HAOS-INSTALLER: RESULT=...`) are printed for the
   test harness. They are part of normal output.
10. **The ISO is UEFI-only and not isohybrid**; USB sticks use the separate
    GPT USB image. Both carry the identical kernel, initramfs, GRUB EFI
    binary and GRUB configuration, but two ESP layouts: an 8 MiB FAT16 El
    Torito ESP (GRUB files only; kernel and initramfs in the ISO root) for
    the ISO, and a 64 MiB FAT32 ESP (GRUB files and `/boot`) for the USB
    image. The small ISO ESP is required by the El Torito 16-bit load-size
    limit; it is not a shared ESP image.
11. **Kernel is 6.18.33** (the version pinned in the Buildroot tree's hashes
    for this release line), built from `x86_64_defconfig` + the fragment in
    `board/haos-installer/kernel.config`; no loadable modules at all, so a
    missing driver fails visibly at probe time instead of at module load.
12. **Buildroot builds GRUB, the kernel and the initramfs; the installer
    binary is built outside Buildroot** (`scripts/build-rust.sh`, musl-gcc)
    and installed by `package/haos-installer/haos-installer.mk`. Buildroot
    has no Rust toolchain for the target, and the binary must be static musl
    regardless of the rootfs libc.
13. **The target rootfs is dynamically linked** (BusyBox, efibootmgr);
    `[BR2_STATIC_LIBS]` is not set because `efibootmgr`/`efivar` require
    shared libc. This does not affect the static installer binary.
14. **The offline stick layout is defined by this project, not by upstream.**
    The Windows tool adds a second GPT partition named `HAOSOFFLINE` (raw
    bytes, no filesystem) to the normal USB image and stores a 512-byte header
    block (a 96-byte header with magic `HAOSOFF1`, payload length, SHA256,
    version, then zeros) followed by the `.img.xz` file at offset 512. The online USB image asset and the ISO are unchanged, so
    no new release asset or media script change is needed. A `HAOSOFFLINE`
    partition with a bad header or a wrong hash is an error on boot, not a
    silent fall-through to the network; a stick without the partition takes
    the online path as before.

---

## Known limitations and risks

* **The Windows creator tool has written one real USB stick, with a
  synthetic installer image.** On a SanDisk Cruzer Force 8 GB stick the
  offline write (synthetic 18 MiB USB image + real Home Assistant OS 18.4)
  completed and the stick was verified (GPT, backup GPT, header, payload
  SHA256). The real Buildroot-built `haos-installer-x86_64-usb.img` has not
  been written from Windows, the stick has not been booted, and the online
  mode on a real stick was not run separately. "Download the latest image"
  needs a GitHub release with `haos-installer-x86_64-usb.img` and
  `SHA256SUMS` in `cronner/haos-unattended` (or a repository given with
  `--repo`). The exe is not code-signed.
* **The offline stick path is only partly exercised.** The Windows side was
  run on a real 8 GB stick: the Write screen, confirm dialog, progress
  stages and Done screen were seen, and a synthetic 18 MiB installer image
  plus the real Home Assistant OS 18.4 image (passed with `--haos`) were
  written; the finished stick was checked independently (GPT and backup GPT
  CRCs, `HAOSINSTALL` + `HAOSOFFLINE` partitions, header, payload SHA256).
  The creator tool's own downloads were not run (third card, download start
  and 404 error were seen; the project has no release yet, and the Home
  Assistant OS image was downloaded with curl). The Linux side (find
  `HAOSOFFLINE` on the boot disk, copy the payload to RAM, install from it)
  is unit-tested only for the pure parts; it has not run on Linux or in
  QEMU, and there is no CI scenario for a boot from an offline stick yet.
  Booting the written stick and installing with no network has not been run
  end-to-end.
* **Offline stick size and hash.** The offline partition is rounded up to
  whole MiB and needs room for the backup GPT, so HAOS 18.4 needs a stick of
  about 580 MiB or more; the Write screen refuses a smaller stick before
  erasing. Upstream publishes no checksum file for `haos_generic-x86-64-<v>.img.xz`,
  so its SHA256 is computed locally when it is downloaded, stored in the
  stick header, checked again when the stick is written, and checked again
  when the installer copies it from the stick to RAM. This detects damaged
  copies; it is not a signature from upstream.
* **Physical hardware is untested.** Expected NIC coverage is in
  `docs/evidence/hardware-matrix.md`; only e1000 (e1000e/igb/igc/ixgbe by
  driver, no firmware files) and r8169/r8152 (with firmware in the
  initramfs) are built in. Other NICs are not supported.
* **ISO boot depends on the ISO 9660 volume.** The ISO's El Torito ESP
  carries only GRUB; `search --file` resolves the kernel and initramfs to
  the ISO volume (the built-in `iso9660` module reads it). The QEMU tests
  boot the ISO, so CI exercises this path; the USB ESP carries `/boot`
  itself.
* **Boot-disk identification on the ISO.** GRUB's `probe --part-uuid` on
  the ISO volume may not yield a GPT PARTUUID; the installer then falls back
  to the `HAOSINSTALL` FAT label (present on the USB image's ESP). On the
  ISO path the boot medium is a virtual optical device (`sr0`), which is
  excluded anyway; the installer warns when no boot disk is identified.
* **QEMU smoke tests are slow without KVM** (TCG on hosted runners): two
  full installs download ~538 MB each and hash a 1.73 GB raw image several
  times. Timeouts are 45 minutes per online scenario and 180 minutes for the
  job.
* **The first MiB of the real HAOS image** (GPT) was parsed by hand during
  development; the complete 538 MB download, decode and install were not
  executed here. The CI QEMU scenarios do exactly that.
* **`efibootmgr` is best effort.** Firmware bugs can reject `-o` or `-B`;
  failures are logged and do not fail the install. On machines whose
  firmware always prefers the installer medium, remove it after the
  installer reboots.
* **The image is not resized by the installer.** HAOS grows its data
  partition on first boot, as with the original script.
* **No signature verification** is possible until upstream publishes one.

---

## Security notes

* Download and metadata requests use HTTPS only, validated by `rustls`
  against Mozilla roots compiled into the binary; no gzip/HTTP redirects to
  other hosts are followed beyond 10 hops (redirect target is still
  validated the same way). Content-Type and Content-Length are checked on
  HEAD and on GET; mismatched sizes abort.
* `Range` resume is validated: the server must answer 206 with a
  `Content-Range` start equal to the byte count already on disk; a 200
  response restarts the file from zero.
* Nothing is written to a disk before the complete xz stream has been
  decoded and its embedded checksums validated, the SHA256 was computed, and
  the raw image GPT contains the HAOS partitions. `--dry-run` stops there.
* The disk is wiped at both ends (16 MiB) before writing so stale GPT or
  bootloader signatures cannot survive.
* After writing, the data is fsynced, the partition table is re-read, the
  kernel partitions and the on-disk GPT are compared with the image, and the
  full written range is read back and hashed.
* The log contains sizes and SHA256 values (no secrets). Logs live in RAM
  and vanish on reset.

---

## License

MIT, see [`LICENSE`](LICENSE). The upstream copyright (Sébastien CANAT,
`PocketFR/haos-netinstall`) and the fork's changes (cronner) are both kept.
The licence note lists the licences of the components shipped inside the
image (Linux, BusyBox, GRUB, musl, efibootmgr, linux-firmware, Rust crates)
and of Home Assistant OS (downloaded at install time, Apache-2.0).
Home Assistant is a trademark of Nabu Casa, Inc.; this project is not
affiliated with or endorsed by Nabu Casa or the Home Assistant project.

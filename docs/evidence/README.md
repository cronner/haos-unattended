# Evidence

This folder contains the test evidence that really exists for this repository,
and it says plainly what does not exist yet.

## What is in this folder

| File | What it is | Where it was produced |
|---|---|---|
| `unit-tests.txt` | Full output of `cargo test` for the installer crate: 90 unit tests, all passing. | Windows development host (Git Bash), 2026-12-30. |
| `host-build.txt` | `cargo build --release` on the host (a compile check only, not the deliverable binary) plus a `cargo check --target x86_64-unknown-linux-musl` of the syscall-heavy modules (`console`, `disk`, `diskio`, `efi`, `fat`, `gpt`, `network`, `sysblock`, `timeutil`). | Windows development host (Git Bash), 2026-12-30. |
| `windows-creator-tests.txt` | `cargo test --locked` output for the Windows creator tool crate (`windows/`): 52 unit tests, all passing (including the offline bundle header, GPT rebuild and payload read-back on a temporary file, and the volume disk-extent / disk-geometry parsers). | Windows development host (Git Bash), 2026-12-31. |
| `windows-creator-cli.txt` | CLI modes of the creator tool (`--version`, `--help`, `--list-drives`, `--self-test`, `--check-image` on a synthetic 18 MiB USB image, on ISO-like input and on a missing file), the window checks of the offline option (third card, download start and 404 error, `--haos` hand-off), the real upstream version/URL checks, and the real-stick test on 2026-12-31 (Write/confirm/progress/Done screens, the finished partition layout and a raw read-back of the GPT, offline header and payload SHA256). | Windows development host (Git Bash), 2026-12-30 and 2026-12-31. |
| `hardware-matrix.md` | Which storage/NIC/firmware combinations the design covers, and their test status. | Written by hand; every row says whether it was executed. |

The unit tests run on every host. The Linux-only code (sysfs/ioctl/efibootmgr/
udhcpc calls) is compiled by the CI `rust` job on Linux and executed by the
CI `loop-offline`, `buildroot`, `media` and `qemu` jobs. The Windows creator
tool is built and tested by the CI `windows` job on `windows-latest`.

## What was verified on the development host

* `cargo test`: 90 tests pass (see `unit-tests.txt`). The tests cover disk
  filtering and boot-disk exclusion, the two-disk ambiguity abort, the
  existing-HAOS guard, release selection from the stable channel and the
  GitHub fallback, pre-release/draft rejection, Content-Type rejection,
  download resume with `Range` against a local HTTP server, SHA256 sidecar
  parsing, xz corruption/truncation detection, rejection of non-HAOS GPT
  images, the bounded streaming write and read-back hash on a temporary file,
  GPT parsing (including CRC checks), EFI boot-order parsing, SNTP packet
  parsing, and HTTP `Date` parsing, and the offline stick bundle (header
  parsing and rejection, `HAOSOFFLINE` partition selection, payload copy to
  a temporary file with SHA256 check, damaged/short payload rejection).
* `cargo build --release`: the crate compiles for the Windows host (the
  deliverable is the Linux musl binary, which needs `musl-gcc`; see below).
* `cargo check --target x86_64-unknown-linux-musl` of the modules that hold
  all Linux-only syscalls: passes (see `host-build.txt`).
* Buildroot 2026.02.3: the tarball SHA256, the Kconfig symbols used by
  `configs/haos_installer_x86_64_defconfig`, the GRUB 2.12 module names in
  `BR2_TARGET_GRUB2_BUILTIN_MODULES_EFI`, the download hash-file lookup
  rules (`package/pkg-generic.mk`, `package/pkg-utils.mk`,
  `support/download/check-hash`) and the xorriso 1.5.6 El Torito
  65535-sector load-size limit were checked against the extracted
  Buildroot 2026.02.3 tree and the xorriso 1.5.6 source. The Buildroot
  build itself was **not** run here (no Linux host, WSL, Docker or QEMU on
  the development machine).
* Upstream facts (2026-12-30): `stable.json` lists HAOS **18.4** for
  `generic-x86-64`; the image URL is
  `https://github.com/home-assistant/operating-system/releases/download/18.4/haos_generic-x86-64-18.4.img.xz`
  (`538830908` bytes, `application/octet-stream`, `Range` resumes with
  HTTP 206, `.sha256` sidecar returns HTTP 404); the first MiB of the real
  image was decompressed and parsed: primary GPT with 8 partitions
  (`hassos-boot`, `hassos-kernel0`, `hassos-system0`, `hassos-kernel1`,
  `hassos-system1`, `hassos-bootstate`, `hassos-overlay`, `hassos-data`),
  image size `1729122304` bytes from the alternate-LBA field.
* `bash -n` on all scripts and `sh -n` on the two overlay shell scripts.
* Windows creator tool (`windows/`): `cargo test --locked` passes 52 tests
  (USB image validation, release selection and `SHA256SUMS` parsing, drive
  descriptor, disk extent and disk geometry size parsing (including bytes
  captured from a real stick), system-disk exclusion by disk number
  and by the SystemDrive letter, same-stick comparison, writer chunking,
  zero padding and read-back verification against a file, command line
  quoting for the administrator restart, button sizing, and the offline
  bundle: `HAOSOFF1` header, GPT planning after the ESP, stick-too-small
  refusal, primary/backup GPT building with CRC32, reading a source GPT
  from a file, offline write into a temporary disk file at the right
  offsets (MBR kept, 512-byte header block, payload at offset 512, zero
  padding) with unbuffered read-back, detection of read-back and payload
  hash mismatches, a shared golden header layout, Home Assistant OS
  version/URL parsing);
  `cargo build --release --locked` builds `haos-unattended-creator.exe`
  (about 5 MB); the CLI modes run (`windows-creator-cli.txt`);
  `--self-test` wrote 5,244,114 bytes through the Win32 writer in 4 MiB
  chunks with padding and an unbuffered read-back hash check. The window
  was opened and looked at on the host: Welcome, Choose the image (file
  picker with the filter "Installer USB image", a synthetic 18 MiB image
  shown as "Ready"), Choose the USB stick (no stick attached, admin notice)
  and the dark theme. Starting the exe with `--image <synthetic image>
  --disk 0` (the hand-off used when the tool restarts as administrator)
  opened at Choose the USB stick with the Image step marked done. File
  selection was tried with the synthetic image only. The offline option was
  looked at: the third card ("Offline installer (Home Assistant OS on the
  stick)"), its download start ("Checking the latest release on GitHub...")
  and the 404 error notice, and the `--haos` hand-off (a missing file keeps
  the tool on Choose the image with an error; a fake
  `haos_generic-x86-64-99.1.img.xz` with an xz header continues to Choose
  the USB stick). No automated UI test exists.
* Real USB stick test (2026-12-31): a SanDisk Cruzer Force 8 GB stick
  (8,004,304,896 bytes, disk 2) was attached. Without admin rights the
  tool first did not see it; the cause was a wrong offset in the
  `VOLUME_DISK_EXTENTS` parser (the first disk number is at byte 8, not 4),
  fixed and covered by a test with the captured bytes. After that,
  `--list-drives` showed the stick both with its `E:` FAT32 volume and,
  after the write, without a drive letter (size now read through
  `IOCTL_DISK_GET_DRIVE_GEOMETRY_EX` when `IOCTL_DISK_GET_LENGTH_INFO` is
  denied). The release exe was started elevated with `--image <synthetic 18
  MiB image with valid GPT CRCs> --haos <real haos_generic-x86-64-18.4.img.xz,
  538,830,908 bytes, SHA256 6923ed74...b561c, downloaded with curl> --disk 2`.
  The test driver clicked the real buttons of the elevated window through a
  temporary elevated helper (Windows blocks normal input to elevated
  windows). Screens looked at: the Write screen with the IMAGE / HOME
  ASSISTANT OS / USB STICK summary ("Home Assistant OS 18.4 - Offline - no
  network needed - 513.9 MiB"), the confirm dialog (a layout bug that pushed
  the Offline row into the buttons was found and fixed), the four-stage
  progress screen (Writing, Verifying, Offline image with "Writing Home
  Assistant OS..." and "Checking Home Assistant OS...", Done) and the Done
  screen ("Installer USB is ready!" with the offline step text). After the
  write, `Get-Partition -DiskNumber 2` showed GPT with partition 1
  (offset 1,048,576, 16 MiB, System, {22222222-...}) and partition 2 (offset
  17,825,792, 538,968,064 bytes = 514 MiB, type Unknown, GUID
  {48414f53-4f46-464c-494e-450000000001}); the system disk stayed untouched.
  A read-only raw read of `\\.\PhysicalDrive2` confirmed: MBR signature
  55 AA; primary GPT (`EFI PART`, header and entries CRC32 OK, backup LBA
  15,633,407, last usable 15,633,374); entries `HAOSINSTALL` (2048..34815)
  and `HAOSOFFLINE` (type `0fc63daf-...`, 34816..1,087,487); backup GPT at
  the last sector with both CRCs OK; ESP boot signature and label
  `HAOSINSTALL`; offline header `HAOSOFF1`, payload length 538,830,908,
  version `18.4`, SHA256 `6923ed74...b561c`; payload read back from the
  stick hashed to the same SHA256. Not covered by this test: the real
  `haos-installer-x86_64-usb.img` (not built here) and booting the stick.

## What is NOT verified yet

The following are implemented and wired into `.github/workflows/ci.yml`, but
they could not be executed in the development environment (Windows, no
Linux, WSL, Docker or QEMU, no `musl-gcc`, no Buildroot host tools; for the
Windows creator tool: no release published yet, and only a synthetic
installer image was written to the test stick):

* the static `x86_64-unknown-linux-musl` build (`scripts/build-rust.sh`);
* `cargo test` on Linux (including the Linux-only code that the host tests do
  not compile into the test binary the same way; the type check above covers
  most of it, not `time_sync::set_unix_time` and `main.rs`'s small Linux
  blocks);
* the Buildroot build (`scripts/build-buildroot.sh`): kernel, initramfs,
  GRUB 2.12, efibootmgr;
* ISO and USB image assembly (`scripts/make-media.sh`);
* the QEMU/OVMF scenarios (`scripts/qemu-smoke-test.sh`): NVMe + virtio-net
  full install, SATA AHCI + e1000 full install with `--target`, two-disk
  guard, online dry run;
* the loop-device offline `--image --no-reboot` test in the CI
  `loop-offline` job;
* the Windows creator tool writing the real Buildroot-built
  `haos-installer-x86_64-usb.img` to a USB stick, and the online (no
  Home Assistant OS) mode on a real stick: the real-stick test wrote a
  synthetic 18 MiB installer image plus real Home Assistant OS 18.4; the
  plain flash step ran as the first phase of that write and from files via
  `--self-test`;
* pressing *Restart as administrator* in the window (the UAC prompt itself);
  the real-stick session started the exe elevated directly with the same
  `--image` / `--haos` / `--disk` arguments the button passes;
* "Download the latest image" in the Windows creator tool against a real
  GitHub release - `cronner/haos-unattended` has no release with
  `haos-installer-x86_64-usb.img` and `SHA256SUMS` yet; only release
  selection and checksum parsing ran (unit tests); the same applies to the
  offline option's downloads (the tool stops before the Home Assistant OS
  download, so that download was not run through the tool; the version
  endpoint and the image URL were checked with curl only);
* the Linux side of the offline stick: booting the Linux installer from
  the written stick (GPT lookup, payload copy to RAM, offline install), and
  the creator tool's own download of the Home Assistant OS image; no QEMU
  scenario for the offline stick exists. (The Windows write side ran on a
  real stick; see above.)
* the CI `windows` job;
* physical target hardware of any kind (real UEFI boards, real NICs, booting
  the Linux installer on a PC; see `hardware-matrix.md`; the Windows creator
  tool did write one real USB stick, as described above).

When the GitHub Actions workflow runs, its logs are kept as the artifacts
`logs-rust`, `logs-loop-offline`, `logs-buildroot`, `logs-media`,
`qemu-serial-logs` and `logs-windows-creator` (plus the built
`haos-unattended-creator-windows` exe). Copy the relevant logs into this
folder only after they exist; do not pre-write them.

## Reproducing the local evidence

```bash
cd installer
cargo test                      # -> docs/evidence/unit-tests.txt (host tests)
cargo build --release           # host compile check only
bash -n ../scripts/*.sh
```

Windows creator tool on a Windows host:

```bash
cd windows
cargo test                      # -> docs/evidence/windows-creator-tests.txt
cargo build
./target/debug/haos-unattended-creator.exe --self-test
cargo build --release
```

On a Linux machine (or CI) the full evidence set is produced by:

```bash
bash scripts/build-rust.sh
bash scripts/build-buildroot.sh
bash scripts/make-media.sh
bash scripts/qemu-smoke-test.sh
```

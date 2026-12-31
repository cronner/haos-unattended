# Hardware and firmware matrix

Status legend:

* **TESTED (host unit tests)** - pure logic is covered by `cargo test`.
* **TYPE-CHECKED (musl)** - compiled for `x86_64-unknown-linux-musl`, not run.
* **CI (not yet executed)** - the scenario exists in `.github/workflows/ci.yml`
  and/or `scripts/qemu-smoke-test.sh`, but it was not run in the development
  environment. It is unverified until CI logs say otherwise.
* **NOT TESTED** - no test exists. Do not assume it works.

## Boot firmware

| Firmware / boot mode | Media | Status | Notes |
|---|---|---|---|
| OVMF (UEFI, q35, x86-64) | ISO via El Torito EFI | CI (not yet executed) | QEMU scenarios: `nvme-virtio`, `sata-e1000`, `dry-run`, `two-disks-guard` |
| OVMF (UEFI, q35, x86-64) | USB image as `-drive` | NOT TESTED | The USB image carries the same kernel, initramfs and GRUB configuration in a 64 MiB FAT32 ESP; CI boots the ISO in QEMU, not the USB image |
| Real UEFI firmware on a physical board | ISO or USB image | NOT TESTED | No physical hardware was available |
| UEFI Secure Boot enabled | any | NOT SUPPORTED | GRUB 2.12 is not signed; turn Secure Boot off or use a signed setup |
| Legacy BIOS / CSM | any | NOT SUPPORTED | GRUB is built for `x86-64-efi` only (no `i386-pc`); SeaBIOS was not tested and is not supported |

## Storage

| Controller / device | Kernel driver (built in) | Verification path | Status |
|---|---|---|---|
| NVMe (QEMU `-device nvme`) | `CONFIG_BLK_DEV_NVME=y` | QEMU `nvme-virtio`: auto-select the only disk, full install, GPT check | CI (not yet executed) |
| SATA AHCI (QEMU ICH9 AHCI) | `CONFIG_SATA_AHCI=y` | QEMU `sata-e1000`: two disks + `haos.target=/dev/sda`, `sdb` untouched | CI (not yet executed) |
| SATA AHCI, real hardware | `CONFIG_SATA_AHCI=y` | none | NOT TESTED |
| USB mass storage (internal USB disk or stick) | `CONFIG_USB_STORAGE=y`, `CONFIG_USB_UAS=y`, `CONFIG_USB_XHCI_HCD=y`, `CONFIG_USB_EHCI_HCD=y`, `CONFIG_USB_OHCI_HCD=y` | none | NOT TESTED |
| virtio-blk | `CONFIG_VIRTIO_BLK=y` | none in QEMU (the smoke tests use NVMe/SATA) | NOT TESTED |

USB-attached disks and removable media are never auto-selected (only an
explicit `--target` can pick one, and never the installer's own boot disk).

## Wired Ethernet (the only network type in the image)

| NIC | Kernel driver | Firmware in initramfs | DHCP/HTTPS install test | Status |
|---|---|---|---|---|
| virtio-net | `CONFIG_VIRTIO_NET=y` | none needed | QEMU `nvme-virtio` and `dry-run` | CI (not yet executed) |
| Intel e1000 (82540EM) | `CONFIG_E1000=y` | none needed | QEMU `sata-e1000` | CI (not yet executed) |
| Intel e1000e | `CONFIG_E1000E=y` | none needed by the driver | none | NOT TESTED |
| Intel igb (82575/82576/i350) | `CONFIG_IGB=y` | none needed by the driver | none | NOT TESTED |
| Intel igc (I225/I226) | `CONFIG_IGC=y` | none needed by the driver | none | NOT TESTED |
| Intel ixgbe (82598/82599/X540/X550) | `CONFIG_IXGBE=y` | none needed by the driver | none | NOT TESTED |
| Realtek r8169 (8168/8111 PCIe) | `CONFIG_R8169=y` | `rtl_nic/*.fw` via `BR2_PACKAGE_LINUX_FIRMWARE_RTL_8169=y` | none | NOT TESTED |
| Realtek USB RTL8152/8153/8156 | `CONFIG_USB_RTL8152=y` (+ `USB_USBNET`, `MII`) | `rtl_nic/rtl8153*.fw`, `rtl8156*.fw` via `BR2_PACKAGE_LINUX_FIRMWARE_RTL_815X=y` | none | NOT TESTED |
| Wi-Fi (any) | not built (`CONFIG_WLAN`, `CONFIG_CFG80211` off) | none | - | NOT SUPPORTED |

## Console, clock, firmware services

| Feature | Implementation | Status |
|---|---|---|
| Serial console `ttyS0` at 115200n8 | `console=ttyS0,115200n8`, `CONFIG_SERIAL_8250_CONSOLE=y` | CI logs are captured from the emulated serial port (not yet executed) |
| Screen console `tty0` via UEFI GOP | `CONFIG_FB=y`, `CONFIG_FB_EFI=y`, `CONFIG_FRAMEBUFFER_CONSOLE=y`; the installer mirrors its output to `/dev/tty0` and `/dev/ttyS0` | NOT TESTED (no display output was viewed) |
| Clock before TLS | SNTP (`time.cloudflare.com`, `pool.ntp.org`, `time.google.com`), then HTTP `Date` from `http://version.home-assistant.io/stable.json`, then a plausible local clock | unit-tested parsers; live SNTP/HTTP path CI only (not yet executed) |
| UEFI boot entry `HAOS` + first in `BootOrder` | `efibootmgr` (`BR2_PACKAGE_EFIBOOTMGR=y`), best effort after a verified write | parsing unit-tested; live `efibootmgr` call NOT TESTED |
| Hardware clock (`rtc0`) | `CONFIG_RTC_DRV_CMOS=y`, `CONFIG_RTC_HCTOSYS=y` | NOT TESTED |

## Windows creator tool (the app that writes the USB stick)

| Item | Status | Notes |
|---|---|---|
| 52 unit tests and release build on a Windows 11 host | TESTED (host) | `cargo test` and `cargo build --release` in `windows/` (`windows-creator-tests.txt`) |
| Image validation: GPT, ESP type, partition name `HAOSINSTALL`, FAT label `HAOSINSTALL`, ISO rejection, truncation | TESTED (host) | unit tests plus `--check-image` on a synthetic 18 MiB image and on ISO-like input (`windows-creator-cli.txt`) |
| Write path: 4 MiB chunks, zero padding to 4096, unbuffered read-back SHA256 | TESTED (host) on a regular file | `--self-test`, 5 MiB + 1234 bytes; the same Win32 handle, write and read-back code as for a stick |
| USB/SD disk enumeration (Win32 storage descriptor + volume disk extents + disk geometry size) | TESTED on a real stick | SanDisk Cruzer Force 8 GB, disk 2: `--list-drives` listed it with its `E:` volume (non-admin) and again after the write without a drive letter (size from `IOCTL_DISK_GET_DRIVE_GEOMETRY_EX`). The first real run found a wrong offset in the `VOLUME_DISK_EXTENTS` parser; fixed and covered by a unit test with captured bytes |
| Write to a physical USB stick: admin check, `FSCTL_LOCK_VOLUME`, `FSCTL_DISMOUNT_VOLUME`, `\\.\PhysicalDriveN` write and read-back | TESTED once on a real stick (offline write) | Elevated start with `--image <synthetic 18 MiB image> --haos <real HAOS 18.4> --disk 2` on the SanDisk Cruzer Force; completed, UI stages seen. Independent checks: `Get-Partition` showed GPT with `HAOSINSTALL` (16 MiB) and `HAOSOFFLINE` (514 MiB); raw read-back confirmed primary and backup GPT CRCs, header `HAOSOFF1` (version 18.4, 538,830,908 bytes) and payload SHA256 equal to the downloaded HAOS file. The Buildroot-built `haos-installer-x86_64-usb.img` was not written |
| Restart as administrator (UAC) | NOT TESTED | the button was not pressed; the admin check was only seen in its non-elevated state. The real-stick session started the exe elevated with the same `--image` / `--haos` / `--disk` arguments; starting the exe non-elevated with `--image <synthetic image> --disk 0` opened at the Drive step with Image marked done, and the command line quoting for the restart is unit-tested |
| "Download the latest image" from a GitHub release | NOT TESTED | no release with `haos-installer-x86_64-usb.img` / `SHA256SUMS` exists in `cronner/haos-unattended` yet; release selection and checksum parsing are unit-tested |
| Offline bundle: `HAOSOFF1` header, GPT planning, primary/backup GPT rebuild, payload write and read-back | TESTED (host) on a temporary disk file | unit tests in `windows/src/offline.rs` and `writer.rs`; the same raw offset/read-back code as the physical disk; no filesystem is mounted |
| Offline option in the window and `--haos` hand-off | SEEN on the development host, with and without the stick | Third card, download start and 404 error notice, `--haos` restore (missing file stays on Choose the image with an error; valid file continues to Choose the USB stick), and with the real stick the Write summary rows, the confirm dialog (a row/button overlap bug was found and fixed), the four offline progress stages and the Done screen |
| Offline stick: Windows write side | TESTED once on a real 8 GB stick | Synthetic 18 MiB installer image + real Home Assistant OS 18.4 (538,830,908 bytes); finished stick checked with `Get-Partition` and a raw read-back (see above) |
| Offline stick: Linux installer boots from it without network (GPT lookup, payload copy to RAM, offline install) | NOT TESTED | No Linux host and no QEMU scenario for the offline stick. Unit tests cover the pure parts only |
| Window and screens (light and dark) | SEEN on the development host | Welcome, Choose the image (three option cards, file picker, validated synthetic image), Choose the USB stick; no automated UI test |
| CI `windows` job | CI (not yet executed) | `cargo test`, release build and CLI smoke test on `windows-latest` |

## Host test environment (what the unit tests ran on)

* Windows 11 x86-64 host, Git Bash, Rust 1.101.0 (`x86_64-pc-windows-msvc`).
* No Linux, WSL, Docker, QEMU or `musl-gcc` was available on that machine.
* `cargo test` (installer crate): 90 passed, 0 failed (`unit-tests.txt`).
* `cargo test` (Windows creator tool): 52 passed, 0 failed (`windows-creator-tests.txt`).

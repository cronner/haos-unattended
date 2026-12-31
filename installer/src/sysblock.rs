//! Block device discovery through `/sys/block`, `/sys/class/block` and
//! `/dev`. The pure parsing helpers are compiled and tested on every host;
//! the sysfs accessors only produce results on Linux.

use crate::disk::DiskInfo;
#[cfg(target_os = "linux")]
use crate::fat::{fat_volume_label, ESP_VOLUME_LABEL};
#[cfg(target_os = "linux")]
use crate::gpt;
use crate::gpt::Partition;

pub const HEAD_LEN: usize = 1024 * 1024;

/// `/sys/class/block` partition name of partition `n` of `disk`
/// (`sda` -> `sda1`, `nvme0n1` -> `nvme0n1p1`, `mmcblk0` -> `mmcblk0p1`).
pub fn part_name_for(disk: &str, n: u32) -> String {
    if disk.ends_with(|c: char| c.is_ascii_digit()) {
        format!("{disk}p{n}")
    } else {
        format!("{disk}{n}")
    }
}

/// Normalises a PARTUUID: lowercase, no dashes, 32 hex digits.
pub fn normalize_partuuid(s: &str) -> Option<String> {
    let t: String = s
        .trim()
        .trim_matches('"')
        .chars()
        .filter(|c| *c != '-')
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if t.len() == 32 && t.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(t)
    } else {
        None
    }
}

/// Extracts `haos.boot.partuuid=<uuid>` from the kernel command line.
pub fn boot_partuuid_from_cmdline(cmdline: &str) -> Option<String> {
    for tok in cmdline.split_whitespace() {
        if let Some(v) = tok.strip_prefix("haos.boot.partuuid=") {
            if let Some(u) = normalize_partuuid(v) {
                return Some(u);
            }
        }
    }
    None
}

/// Reads `KEY=value` from a sysfs uevent file.
pub fn parse_uevent_field(uevent: &str, key: &str) -> Option<String> {
    let prefix = format!("{key}=");
    for line in uevent.lines() {
        if let Some(v) = line.trim().strip_prefix(&prefix) {
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::fs;
    use std::io::Read;
    use std::path::Path;

    pub fn read_trim(path: &str) -> Option<String> {
        fs::read_to_string(path)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    pub fn is_virtual_name(name: &str) -> bool {
        const PREFIXES: [&str; 12] = [
            "loop", "ram", "zram", "dm-", "md", "sr", "nbd", "fd", "mtdblock", "rbd", "drbd", "nullb",
        ];
        PREFIXES.iter().any(|p| name.starts_with(p))
    }

    /// True when a canonical sysfs device path passes through a USB host
    /// controller (components like `usb1`, `usb2`).
    pub fn path_is_usb(real_path: &str) -> bool {
        real_path.split('/').any(|c| {
            c.len() > 3
                && c.starts_with("usb")
                && c[3..].chars().all(|ch| ch.is_ascii_digit())
        })
    }

    pub fn read_gpt_partitions(dev: &str) -> Result<Vec<Partition>, String> {
        let mut f = fs::File::open(dev).map_err(|e| format!("cannot open {dev}: {e}"))?;
        let mut buf = vec![0u8; HEAD_LEN];
        let mut n = 0usize;
        while n < buf.len() {
            match f.read(&mut buf[n..]) {
                Ok(0) => break,
                Ok(k) => n += k,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    if n == 0 {
                        return Err(format!("cannot read {dev}: {e}"));
                    }
                    break;
                }
            }
        }
        gpt::parse_primary_gpt(&buf[..n]).map(|g| g.partitions)
    }

    pub fn disk_from_sysfs(name: &str) -> Option<DiskInfo> {
        let base = format!("/sys/block/{name}");
        let size_sectors: u64 = read_trim(&format!("{base}/size"))?.parse().ok()?;
        if size_sectors == 0 {
            return None;
        }
        let device_link = format!("{base}/device");
        let has_device_link = Path::new(&device_link).exists();
        let mut usb_attached = false;
        if has_device_link {
            if let Ok(real) = fs::canonicalize(&device_link) {
                usb_attached = path_is_usb(&real.to_string_lossy());
            }
        }
        let model = read_trim(&format!("{base}/device/model"))
            .or_else(|| read_trim(&format!("{base}/device/name")))
            .unwrap_or_else(|| {
                if name.starts_with("vd") {
                    "virtio-blk".to_string()
                } else {
                    "-".to_string()
                }
            });
        let vendor = read_trim(&format!("{base}/device/vendor")).unwrap_or_default();
        let serial = read_trim(&format!("{base}/device/serial"))
            .or_else(|| read_trim(&format!("{base}/serial")))
            .unwrap_or_default();
        let removable = read_trim(&format!("{base}/removable")).as_deref() == Some("1");
        let rotational = read_trim(&format!("{base}/queue/rotational")).as_deref() == Some("1");
        let dev_path = format!("/dev/{name}");
        let (partitions, gpt_ok) = match read_gpt_partitions(&dev_path) {
            Ok(p) => (p, true),
            Err(_) => (Vec::new(), false),
        };
        Some(DiskInfo {
            name: name.to_string(),
            path: dev_path,
            size_bytes: size_sectors * 512,
            model,
            vendor,
            serial,
            rotational,
            removable,
            virtual_device: is_virtual_name(name),
            usb_attached,
            has_device_link,
            partitions,
            gpt_ok,
        })
    }

    pub fn read_disks() -> Result<Vec<DiskInfo>, String> {
        let mut names: Vec<String> = fs::read_dir("/sys/block")
            .map_err(|e| format!("cannot read /sys/block: {e}"))?
            .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
            .collect();
        names.sort();
        let mut disks = Vec::new();
        for name in names {
            if name.starts_with("ram") || name.starts_with("zram") {
                continue;
            }
            if let Some(d) = disk_from_sysfs(&name) {
                disks.push(d);
            }
        }
        Ok(disks)
    }

    fn parent_disk_of(part: &str) -> Option<String> {
        let real = fs::canonicalize(format!("/sys/class/block/{part}")).ok()?;
        // .../block/<disk>/<part> -> <disk>
        real.parent()?.file_name().map(|n| n.to_string_lossy().into_owned())
    }

    fn is_partition(name: &str) -> bool {
        Path::new(&format!("/sys/class/block/{name}/partition")).exists()
    }

    fn disk_by_partuuid(uuid: &str) -> Option<String> {
        let want = normalize_partuuid(uuid)?;
        let mut names: Vec<String> = fs::read_dir("/sys/class/block")
            .ok()?
            .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
            .collect();
        names.sort();
        for name in names {
            if !is_partition(&name) {
                continue;
            }
            let uevent = match fs::read_to_string(format!("/sys/class/block/{name}/uevent")) {
                Ok(u) => u,
                Err(_) => continue,
            };
            if let Some(partuuid) = parse_uevent_field(&uevent, "PARTUUID") {
                if normalize_partuuid(&partuuid).as_deref() == Some(want.as_str()) {
                    return parent_disk_of(&name);
                }
            }
        }
        None
    }

    fn find_disk_by_fat_label(label: &str) -> Option<String> {
        let mut names: Vec<String> = fs::read_dir("/sys/class/block")
            .ok()?
            .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
            .collect();
        names.sort();
        for name in names {
            if name.starts_with("ram") || name.starts_with("zram") {
                continue;
            }
            let mut f = match fs::File::open(format!("/dev/{name}")) {
                Ok(f) => f,
                Err(_) => continue,
            };
            let mut sector = [0u8; 512];
            if f.read_exact(&mut sector).is_err() {
                continue;
            }
            if let Some(lbl) = fat_volume_label(&sector) {
                if lbl == label {
                    if is_partition(&name) {
                        if let Some(d) = parent_disk_of(&name) {
                            return Some(d);
                        }
                    } else {
                        return Some(name);
                    }
                }
            }
        }
        None
    }

    /// Identifies the disk the installer was booted from:
    /// 1. `haos.boot.partuuid=<PARTUUID>` from the kernel command line (set
    ///    by GRUB after probing the ESP it loaded the kernel from),
    /// 2. the FAT volume label `HAOSINSTALL` on any partition or whole disk.
    pub fn read_boot_disk() -> Option<String> {
        let cmdline = fs::read_to_string("/proc/cmdline").unwrap_or_default();
        if let Some(uuid) = boot_partuuid_from_cmdline(&cmdline) {
            if let Some(disk) = disk_by_partuuid(&uuid) {
                return Some(disk);
            }
        }
        find_disk_by_fat_label(ESP_VOLUME_LABEL)
    }

    /// Resolves `--target` (including `/dev/disk/by-id/...` symlinks) to a
    /// whole-disk `/dev/<name>` path.
    pub fn resolve_explicit_target(input: &str) -> Result<String, String> {
        use std::os::unix::fs::FileTypeExt;
        let canon = fs::canonicalize(input)
            .map_err(|e| format!("--target {input}: cannot resolve device: {e}"))?;
        let s = canon
            .to_str()
            .ok_or_else(|| format!("--target {input}: device path is not valid UTF-8"))?;
        if !s.starts_with("/dev/") {
            return Err(format!("--target {input}: resolves to {s}, which is not a device under /dev"));
        }
        let name = canon
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if Path::new(&format!("/sys/block/{name}")).is_dir() {
            let md = fs::metadata(&canon).map_err(|e| format!("--target {input}: {e}"))?;
            if !md.file_type().is_block_device() {
                return Err(format!("--target {input}: {s} is not a block device"));
            }
            return Ok(format!("/dev/{name}"));
        }
        if is_partition(&name) {
            return Err(format!(
                "--target {input}: {name} is a partition, not a whole disk; pass the whole-disk device (for example /dev/sda or /dev/nvme0n1)"
            ));
        }
        Err(format!("--target {input}: not a whole-disk block device"))
    }

    /// Partitions the kernel created for `disk`: `(number, exists, PARTNAME)`.
    /// PARTNAME is present in the uevent file of GPT partitions; when it is
    /// absent the caller only checks the count.
    pub fn sysfs_partition_names(disk: &str, count: u32) -> Vec<(u32, bool, Option<String>)> {
        let mut out = Vec::new();
        for n in 1..=count {
            let part = part_name_for(disk, n);
            let part_dir = format!("/sys/class/block/{part}");
            let exists = fs::read_to_string(format!("{part_dir}/partition"))
                .map(|s| s.trim() == n.to_string())
                .unwrap_or(false);
            let name = if exists {
                fs::read_to_string(format!("{part_dir}/uevent"))
                    .ok()
                    .and_then(|u| parse_uevent_field(&u, "PARTNAME"))
            } else {
                None
            };
            out.push((n, exists, name));
        }
        out
    }
}

#[cfg(target_os = "linux")]
pub use linux::*;

#[cfg(not(target_os = "linux"))]
pub fn read_disks() -> Result<Vec<DiskInfo>, String> {
    Err("block device enumeration is only supported on Linux".to_string())
}

#[cfg(not(target_os = "linux"))]
pub fn read_boot_disk() -> Option<String> {
    None
}

#[cfg(not(target_os = "linux"))]
pub fn resolve_explicit_target(input: &str) -> Result<String, String> {
    Err(format!("--target {input}: block devices are only supported on Linux"))
}

#[cfg(not(target_os = "linux"))]
pub fn sysfs_partition_names(_disk: &str, _count: u32) -> Vec<(u32, bool, Option<String>)> {
    Vec::new()
}

#[cfg(target_os = "linux")]
pub fn read_gpt_partitions(dev: &str) -> Result<Vec<Partition>, String> {
    linux::read_gpt_partitions(dev)
}

#[cfg(not(target_os = "linux"))]
pub fn read_gpt_partitions(dev: &str) -> Result<Vec<Partition>, String> {
    Err(format!("cannot read {dev}: block devices are only supported on Linux"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partition_names_follow_kernel_rules() {
        assert_eq!(part_name_for("sda", 1), "sda1");
        assert_eq!(part_name_for("vda", 2), "vda2");
        assert_eq!(part_name_for("nvme0n1", 1), "nvme0n1p1");
        assert_eq!(part_name_for("mmcblk0", 3), "mmcblk0p3");
    }

    #[test]
    fn partuuid_normalisation() {
        assert_eq!(
            normalize_partuuid("00112233-4455-6677-8899-AABBCCDDEEFF").as_deref(),
            Some("00112233445566778899aabbccddeeff")
        );
        assert_eq!(
            normalize_partuuid("\"00112233-4455-6677-8899-aabbccddeeff\"").as_deref(),
            Some("00112233445566778899aabbccddeeff")
        );
        assert_eq!(normalize_partuuid("not-a-uuid"), None);
        assert_eq!(normalize_partuuid(""), None);
    }

    #[test]
    fn cmdline_partuuid_extraction() {
        let cmd = "console=ttyS0 rdinit=/sbin/init haos.boot.partuuid=00112233-4455-6677-8899-aabbccddeeff haos.dry_run=1";
        assert_eq!(
            boot_partuuid_from_cmdline(cmd).as_deref(),
            Some("00112233445566778899aabbccddeeff")
        );
        assert_eq!(boot_partuuid_from_cmdline("haos.boot.partuuid= haos.dry_run=1"), None);
        assert_eq!(boot_partuuid_from_cmdline("console=tty0"), None);
    }

    #[test]
    fn uevent_parsing() {
        let u = "MAJOR=259\nMINOR=1\nDEVNAME=nvme0n1p1\nDEVTYPE=partition\nPARTN=1\nPARTNAME=hassos-boot\n";
        assert_eq!(parse_uevent_field(u, "PARTNAME").as_deref(), Some("hassos-boot"));
        assert_eq!(parse_uevent_field(u, "PARTN").as_deref(), Some("1"));
        assert_eq!(parse_uevent_field(u, "PARTUUID"), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn usb_path_detection() {
        assert!(linux::path_is_usb("/sys/devices/pci0000:00/0000:00:14.0/usb1/1-1/1-1:1.0/host0/target0:0:0/0:0:0:0"));
        assert!(linux::path_is_usb("/sys/devices/platform/usb2/1-1"));
        assert!(!linux::path_is_usb("/sys/devices/pci0000:00/0000:00:1f.2/ata1/host0/target0:0:0/0:0:0:0"));
        assert!(!linux::path_is_usb("/sys/devices/pci0000:00/0000:00:1d.0/usbcontroller/foo"));
    }

    #[test]
    fn virtual_device_names() {
        #[cfg(target_os = "linux")]
        {
            assert!(linux::is_virtual_name("loop0"));
            assert!(linux::is_virtual_name("dm-0"));
            assert!(linux::is_virtual_name("sr0"));
            assert!(!linux::is_virtual_name("sda"));
            assert!(!linux::is_virtual_name("nvme0n1"));
            assert!(!linux::is_virtual_name("vda"));
        }
    }
}

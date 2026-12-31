//! Disk model and the unattended target-selection rules (pure logic).
//!
//! The rules are kept free of syscalls so the unit tests exercise the exact
//! code that runs on the installer: nothing in this module can write to a
//! block device.

use crate::gpt::{has_existing_haos, Partition};

/// Home Assistant OS needs a disk of at least 32 GB (same threshold as the
/// original haos-installer.sh: below it the write would fail after erasing).
pub const MIN_DISK_BYTES: u64 = 32_000_000_000;

/// Everything the selection rules need to know about one block device.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DiskInfo {
    /// Kernel name, e.g. `nvme0n1`, `sda`, `vda`.
    pub name: String,
    /// Device node, `/dev/<name>`.
    pub path: String,
    pub size_bytes: u64,
    pub model: String,
    pub vendor: String,
    pub serial: String,
    pub rotational: bool,
    pub removable: bool,
    /// loop, dm-*, md*, sr*, nbd*, ... (never an internal disk, still usable
    /// as an explicit `--target` for tests).
    pub virtual_device: bool,
    /// The device sits behind a USB host controller (not internal).
    pub usb_attached: bool,
    /// `/sys/block/<name>/device` exists.
    pub has_device_link: bool,
    /// Partitions read from the primary GPT (empty when no GPT is present).
    pub partitions: Vec<Partition>,
    /// True when a valid GPT was found on the disk.
    pub gpt_ok: bool,
}

impl DiskInfo {
    pub fn size_gb(&self) -> u64 {
        self.size_bytes / 1_000_000_000
    }

    pub fn display_name(&self) -> String {
        let s = format!("{} {}", self.vendor.trim(), self.model.trim());
        let s = s.trim().to_string();
        if s.is_empty() {
            "-".to_string()
        } else {
            s
        }
    }

    pub fn serial_or_dash(&self) -> &str {
        if self.serial.trim().is_empty() {
            "-"
        } else {
            self.serial.trim()
        }
    }

    pub fn existing_haos(&self) -> bool {
        has_existing_haos(&self.partitions)
    }

    /// One line: path, size, model, serial.
    pub fn describe(&self) -> String {
        format!(
            "{}  {} GB  {}  serial {}",
            self.path,
            self.size_gb(),
            self.display_name(),
            self.serial_or_dash()
        )
    }

    /// Existing partitions, for the console listing.
    pub fn partitions_summary(&self) -> String {
        if self.partitions.is_empty() {
            return if self.gpt_ok {
                "no partitions".to_string()
            } else {
                "no GPT partition table".to_string()
            };
        }
        self.partitions
            .iter()
            .map(|p| {
                format!(
                    "#{} {} ({:.2} GB)",
                    p.number,
                    if p.name.is_empty() { "unnamed" } else { p.name.as_str() },
                    p.size_bytes() as f64 / 1e9
                )
            })
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Why a disk is not an automatic candidate, or `None` when it is one.
///
/// Only internal, non-removable disks qualify. The installer boot medium is
/// always excluded, even when the firmware reports it as a fixed disk.
pub fn exclusion_reason(d: &DiskInfo, boot_disk: Option<&str>) -> Option<&'static str> {
    if Some(d.name.as_str()) == boot_disk {
        return Some("installer boot disk");
    }
    if d.virtual_device {
        return Some("virtual device");
    }
    if !d.has_device_link {
        return Some("no backing device");
    }
    if d.removable {
        return Some("removable media");
    }
    if d.usb_attached {
        return Some("USB attached");
    }
    if d.size_bytes < MIN_DISK_BYTES {
        return Some("smaller than 32 GB");
    }
    None
}

/// Internal, non-removable disks that may be selected automatically.
pub fn eligible_disks<'a>(disks: &'a [DiskInfo], boot_disk: Option<&str>) -> Vec<&'a DiskInfo> {
    disks
        .iter()
        .filter(|d| exclusion_reason(d, boot_disk).is_none())
        .collect()
}

/// Internal disks that were rejected only because they are too small.
fn too_small_internal<'a>(disks: &'a [DiskInfo], boot_disk: Option<&str>) -> Vec<&'a DiskInfo> {
    disks
        .iter()
        .filter(|d| {
            !d.virtual_device
                && d.has_device_link
                && !d.removable
                && !d.usb_attached
                && Some(d.name.as_str()) != boot_disk
                && d.size_bytes < MIN_DISK_BYTES
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetChoice {
    pub disk: DiskInfo,
    /// True when the device was named with `--target`.
    pub explicit: bool,
    pub existing_haos: bool,
}

fn find_disk<'a>(disks: &'a [DiskInfo], device: &str) -> Option<&'a DiskInfo> {
    let want = device.trim_end_matches('/');
    disks.iter().find(|d| d.path == want || d.name == want || format!("/dev/{}", d.name) == want)
}

/// Applies the unattended selection rules.
///
/// * `--target` given: that disk is used directly, after the boot-disk,
///   size and existing-HAOS checks. The internal-only filter does not apply
///   to an explicit target (the user may name a USB SSD or a loop device),
///   but the boot-disk guard always does.
/// * no `--target`: exactly one eligible internal disk is used; zero or more
///   than one is an error that lists what was found.
pub fn select_target(
    disks: &[DiskInfo],
    boot_disk: Option<&str>,
    explicit: Option<&str>,
    reinstall: bool,
) -> Result<TargetChoice, String> {
    if let Some(dev) = explicit {
        let disk = find_disk(disks, dev).ok_or_else(|| {
            format!("target {dev}: no such whole-disk block device (partitions and files are not accepted)")
        })?;
        if Some(disk.name.as_str()) == boot_disk {
            return Err(format!(
                "refusing target {}: it is the disk the installer was booted from",
                disk.path
            ));
        }
        if disk.size_bytes < MIN_DISK_BYTES {
            return Err(format!(
                "target {} is only {} GB; Home Assistant OS needs at least {} GB",
                disk.path,
                disk.size_gb(),
                MIN_DISK_BYTES / 1_000_000_000
            ));
        }
        if disk.existing_haos() && !reinstall {
            return Err(format!(
                "target {} already holds a Home Assistant OS installation (hassos-boot/hassos-data found); pass --reinstall to erase it on purpose",
                disk.path
            ));
        }
        return Ok(TargetChoice {
            existing_haos: disk.existing_haos(),
            disk: disk.clone(),
            explicit: true,
        });
    }

    let eligible = eligible_disks(disks, boot_disk);
    match eligible.len() {
        1 => {
            let disk = eligible[0];
            if disk.existing_haos() && !reinstall {
                return Err(format!(
                    "the only eligible disk {} already holds a Home Assistant OS installation (hassos-boot/hassos-data found); pass --reinstall to erase it on purpose",
                    disk.path
                ));
            }
            Ok(TargetChoice {
                existing_haos: disk.existing_haos(),
                disk: disk.clone(),
                explicit: false,
            })
        }
        0 => {
            let small = too_small_internal(disks, boot_disk);
            if !small.is_empty() {
                let list = small
                    .iter()
                    .map(|d| format!("  {}  ({} GB)", d.describe(), d.size_gb()))
                    .collect::<Vec<_>>()
                    .join("\n");
                return Err(format!(
                    "no internal disk of at least {} GB found:\n{list}\nHome Assistant OS needs at least {} GB",
                    MIN_DISK_BYTES / 1_000_000_000,
                    MIN_DISK_BYTES / 1_000_000_000
                ));
            }
            let boot = boot_disk.unwrap_or("<not identified>");
            return Err(format!(
                "no eligible internal disk found (only internal, non-removable disks are candidates; boot disk excluded: {boot})"
            ));
        }
        n => {
            let list = eligible
                .iter()
                .map(|d| format!("  {}\n    partitions: {}", d.describe(), d.partitions_summary()))
                .collect::<Vec<_>>()
                .join("\n");
            Err(format!(
                "{n} eligible internal disks found; pass --target <device> to choose one:\n{list}"
            ))
        }
    }
}

#[cfg(test)]
pub(crate) fn test_partitions(names: &[&str]) -> Vec<Partition> {
    names
        .iter()
        .enumerate()
        .map(|(i, n)| Partition {
            number: i as u32 + 1,
            name: n.to_string(),
            type_guid: "00000000-0000-0000-0000-000000000000".into(),
            unique_guid: format!("00000000-0000-0000-0000-{:012}", i + 1),
            first_lba: 2048 + i as u64 * 100000,
            last_lba: 2048 + (i as u64 + 1) * 100000 - 1,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn disk(name: &str, gb: u64) -> DiskInfo {
        DiskInfo {
            name: name.to_string(),
            path: format!("/dev/{name}"),
            size_bytes: gb * 1_000_000_000,
            model: "TestDisk".into(),
            vendor: "ACME".into(),
            serial: format!("SN-{name}"),
            rotational: false,
            removable: false,
            virtual_device: false,
            usb_attached: false,
            has_device_link: true,
            partitions: Vec::new(),
            gpt_ok: false,
        }
    }

    fn with_parts(mut d: DiskInfo, names: &[&str]) -> DiskInfo {
        d.partitions = test_partitions(names);
        d.gpt_ok = true;
        d
    }

    #[test]
    fn single_internal_disk_is_selected_automatically() {
        let disks = vec![disk("nvme0n1", 500)];
        let c = select_target(&disks, None, None, false).unwrap();
        assert_eq!(c.disk.name, "nvme0n1");
        assert!(!c.explicit);
    }

    #[test]
    fn removable_and_usb_disks_are_not_candidates() {
        let mut usb = disk("sdb", 64);
        usb.removable = true;
        let mut usb_ssd = disk("sdc", 1000);
        usb_ssd.usb_attached = true;
        let disks = vec![disk("sda", 500), usb, usb_ssd];
        let names: Vec<_> = eligible_disks(&disks, None).iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, vec!["sda"]);
        let c = select_target(&disks, None, None, false).unwrap();
        assert_eq!(c.disk.name, "sda");
    }

    #[test]
    fn removable_only_machine_has_no_candidate() {
        let mut usb = disk("sda", 64);
        usb.removable = true;
        let err = select_target(&[usb], None, None, false).unwrap_err();
        assert!(err.contains("no eligible internal disk"), "{err}");
    }

    #[test]
    fn boot_disk_is_always_excluded() {
        let disks = vec![disk("sda", 500), disk("sdb", 500)];
        // sda is the only "internal" disk but it is the boot disk: sdb is selected.
        let c = select_target(&disks, Some("sda"), None, false).unwrap();
        assert_eq!(c.disk.name, "sdb");
        // Explicit boot disk is refused, never written.
        let err = select_target(&disks, Some("sda"), Some("/dev/sda"), false).unwrap_err();
        assert!(err.contains("booted from"), "{err}");
        // Boot disk is not counted: with only sda present there is no candidate.
        let err = select_target(&disks[..1], Some("sda"), None, false).unwrap_err();
        assert!(err.contains("boot disk excluded: sda"), "{err}");
    }

    #[test]
    fn two_eligible_disks_abort_and_list_both() {
        let disks = vec![disk("nvme0n1", 500), disk("sda", 250)];
        let err = select_target(&disks, None, None, false).unwrap_err();
        assert!(err.contains("2 eligible internal disks"), "{err}");
        assert!(err.contains("/dev/nvme0n1"), "{err}");
        assert!(err.contains("/dev/sda"), "{err}");
        assert!(err.contains("--target"), "{err}");
        assert!(err.contains("serial SN-nvme0n1"), "model/serial shown: {err}");
    }

    #[test]
    fn explicit_target_resolves_multi_disk_ambiguity() {
        let disks = vec![disk("nvme0n1", 500), disk("sda", 250)];
        let c = select_target(&disks, None, Some("/dev/sda"), false).unwrap();
        assert_eq!(c.disk.name, "sda");
        assert!(c.explicit);
    }

    #[test]
    fn virtual_and_disklike_devices_are_excluded() {
        let mut loopdev = disk("loop0", 40);
        loopdev.virtual_device = true;
        loopdev.has_device_link = false;
        let mut sr0 = disk("sr0", 500);
        sr0.virtual_device = true;
        sr0.has_device_link = false;
        let disks = vec![loopdev, sr0, disk("vda", 40)];
        let names: Vec<_> = eligible_disks(&disks, None).iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, vec!["vda"]);
    }

    #[test]
    fn explicit_target_may_be_a_virtual_device_but_boot_guard_remains() {
        let mut loopdev = disk("loop0", 40);
        loopdev.virtual_device = true;
        loopdev.has_device_link = false;
        let disks = vec![loopdev];
        // loop devices are not automatic candidates ...
        assert!(select_target(&disks, None, None, false).is_err());
        // ... but are accepted when named explicitly (used by the CI loop test).
        let c = select_target(&disks, None, Some("/dev/loop0"), false).unwrap();
        assert_eq!(c.disk.name, "loop0");
        // Never when it is the boot disk.
        assert!(select_target(&disks, Some("loop0"), Some("/dev/loop0"), false).is_err());
    }

    #[test]
    fn too_small_disks_are_rejected_with_a_specific_message() {
        let disks = vec![disk("sda", 16)];
        let err = select_target(&disks, None, None, false).unwrap_err();
        assert!(err.contains("no internal disk of at least 32 GB"), "{err}");
        assert!(err.contains("/dev/sda"), "{err}");
        // Explicit target too small:
        let err = select_target(&disks, None, Some("/dev/sda"), false).unwrap_err();
        assert!(err.contains("only 16 GB"), "{err}");
        // A small disk beside a big one is simply ignored:
        let disks = vec![disk("sda", 16), disk("sdb", 500)];
        assert_eq!(select_target(&disks, None, None, false).unwrap().disk.name, "sdb");
    }

    #[test]
    fn unknown_explicit_target_is_an_error() {
        let disks = vec![disk("sda", 500)];
        let err = select_target(&disks, None, Some("/dev/nvme9n1"), false).unwrap_err();
        assert!(err.contains("no such whole-disk block device"), "{err}");
    }

    #[test]
    fn existing_haos_requires_reinstall() {
        let disks = vec![with_parts(disk("sda", 500), &["hassos-boot", "hassos-kernel0", "hassos-data"])];
        let err = select_target(&disks, None, None, false).unwrap_err();
        assert!(err.contains("already holds a Home Assistant OS"), "{err}");
        assert!(err.contains("--reinstall"), "{err}");
        let c = select_target(&disks, None, None, true).unwrap();
        assert!(c.existing_haos);
        // Explicit target follows the same rule.
        let err = select_target(&disks, None, Some("/dev/sda"), false).unwrap_err();
        assert!(err.contains("--reinstall"), "{err}");
        let c = select_target(&disks, None, Some("/dev/sda"), true).unwrap();
        assert_eq!(c.disk.name, "sda");
    }

    #[test]
    fn other_partitions_do_not_count_as_haos() {
        let disks = vec![with_parts(disk("sda", 500), &["EFI System", "root"])];
        let c = select_target(&disks, None, None, false).unwrap();
        assert!(!c.existing_haos);
    }

    #[test]
    fn describe_and_partition_summary_are_human_readable() {
        let d = with_parts(disk("nvme0n1", 500), &["hassos-boot", "hassos-data"]);
        let desc = d.describe();
        assert!(desc.contains("/dev/nvme0n1") && desc.contains("500 GB") && desc.contains("ACME TestDisk") && desc.contains("SN-nvme0n1"));
        let ps = d.partitions_summary();
        assert!(ps.contains("#1 hassos-boot") && ps.contains("#2 hassos-data"), "{ps}");
        assert_eq!(disk("sda", 500).partitions_summary(), "no GPT partition table");
    }
}

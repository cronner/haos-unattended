//! USB drive discovery.
//!
//! Only USB (and SD-card reader) disks are listed, and the disk that carries
//! the running Windows installation is never listed. A drive that Windows
//! does not report as removable is still listed when its bus is USB: many
//! USB sticks and all USB SSDs report `removable = 0` on the disk while they
//! are perfectly ordinary sticks.
//!
//! The property parsing is plain Rust and unit tested; the Win32 calls sit in
//! `list_usb_drives` behind `cfg(windows)`.

use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DriveInfo {
    pub disk_number: u32,
    /// Drive letters of the volumes on this disk ("E:" etc.), sorted.
    pub letters: Vec<char>,
    pub vendor: String,
    pub product: String,
    pub size_bytes: u64,
    pub bus: String,
    pub removable: bool,
}

impl DriveInfo {
    /// Model text for the card, like "SanDisk Ultra USB 3.0".
    pub fn model(&self) -> String {
        let vendor = self.vendor.trim();
        let product = self.product.trim();
        match (vendor.is_empty(), product.is_empty()) {
            (false, false) => format!("{vendor} {product}"),
            (true, false) => product.to_string(),
            (false, true) => vendor.to_string(),
            (true, true) => "USB drive".to_string(),
        }
    }

    pub fn letters_label(&self) -> String {
        if self.letters.is_empty() {
            "No drive letter".to_string()
        } else {
            self.letters
                .iter()
                .map(|c| format!("{c}:"))
                .collect::<Vec<_>>()
                .join(", ")
        }
    }

    pub fn details(&self) -> String {
        format!("{} · {}", self.bus, self.letters_label())
    }

    pub fn device_path(&self) -> String {
        format!("\\\\.\\PhysicalDrive{}", self.disk_number)
    }

    pub fn volume_paths(&self) -> Vec<String> {
        self.letters.iter().map(|c| format!("\\\\.\\{c}:")).collect()
    }

    /// True when `other` describes the same physical stick: same disk number,
    /// size and reported vendor/product. Used to re-check the stick right
    /// before the write starts.
    pub fn same_stick(&self, other: &DriveInfo) -> bool {
        self.disk_number == other.disk_number
            && self.size_bytes == other.size_bytes
            && self.vendor == other.vendor
            && self.product == other.product
    }
}

/// True when `disk` carries the running Windows installation: the disk that
/// owns the SystemDrive volume, or - when that lookup failed - any disk that
/// has the SystemDrive letter. Such a disk is never offered, even when it is
/// attached over USB or SD.
pub fn is_system_disk(
    disk: u32,
    system_disk: Option<u32>,
    system_letter: Option<char>,
    letters_by_disk: &BTreeMap<u32, Vec<char>>,
) -> bool {
    if Some(disk) == system_disk {
        return true;
    }
    match (system_letter, letters_by_disk.get(&disk)) {
        (Some(letter), Some(letters)) => letters.contains(&letter),
        _ => false,
    }
}

/// The fields of STORAGE_DEVICE_DESCRIPTOR that matter here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceDescriptor {
    pub bus_type: u32,
    pub removable: bool,
    pub vendor: String,
    pub product: String,
}

fn c_string(buf: &[u8], offset: u32) -> String {
    let off = offset as usize;
    if offset == 0 || off >= buf.len() {
        return String::new();
    }
    let end = buf[off..]
        .iter()
        .position(|&b| b == 0)
        .map(|n| off + n)
        .unwrap_or(buf.len());
    buf[off..end]
        .iter()
        .filter(|&&b| (0x20..0x7f).contains(&b))
        .map(|&b| b as char)
        .collect::<String>()
        .trim()
        .to_string()
}

/// Parses a STORAGE_DEVICE_DESCRIPTOR returned by IOCTL_STORAGE_QUERY_PROPERTY.
///
/// Layout (all offsets from the start): Size @4, RemovableMedia @10,
/// VendorIdOffset @12, ProductIdOffset @16, BusType @28.
pub fn parse_device_descriptor(buf: &[u8]) -> Option<DeviceDescriptor> {
    const MIN_SIZE: usize = 36;
    if buf.len() < MIN_SIZE {
        return None;
    }
    let declared = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]) as usize;
    if declared < MIN_SIZE {
        return None;
    }
    let vendor_off = u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]);
    let product_off = u32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]);
    let bus_type = u32::from_le_bytes([buf[28], buf[29], buf[30], buf[31]]);
    Some(DeviceDescriptor {
        bus_type,
        removable: buf[10] != 0,
        vendor: c_string(buf, vendor_off),
        product: c_string(buf, product_off),
    })
}

/// Parses a VOLUME_DISK_EXTENTS buffer into the disk numbers it names.
///
/// Layout on disk: `NumberOfDiskExtents` (4 bytes), 4 bytes padding (the
/// array is 8-byte aligned), then `DISK_EXTENT[24]`: DiskNumber (4 bytes),
/// 4 bytes padding, StartingOffset (8), ExtentLength (8). The first disk
/// number is therefore at byte offset 8, not 4.
pub fn parse_disk_extents(buf: &[u8]) -> Vec<u32> {
    if buf.len() < 8 {
        return Vec::new();
    }
    let count = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    let mut disks = Vec::new();
    for i in 0..count.min(64) {
        let off = 8 + i * 24;
        if off + 24 > buf.len() {
            break;
        }
        disks.push(u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]));
    }
    disks
}

pub fn parse_length_info(buf: &[u8]) -> Option<u64> {
    if buf.len() < 8 {
        return None;
    }
    let v = i64::from_le_bytes([buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7]]);
    if v <= 0 {
        None
    } else {
        Some(v as u64)
    }
}

/// Parses the size from a DISK_GEOMETRY_EX buffer (IOCTL_DISK_GET_DRIVE_GEOMETRY_EX):
/// DISK_GEOMETRY (24 bytes) followed by DiskSize (i64) at offset 24.
///
/// Windows allows this query on a disk handle opened without read access, so
/// a stick without a drive letter still gets its real size without admin rights.
pub fn parse_geometry_ex_size(buf: &[u8]) -> Option<u64> {
    if buf.len() < 32 {
        return None;
    }
    let v = i64::from_le_bytes([buf[24], buf[25], buf[26], buf[27], buf[28], buf[29], buf[30], buf[31]]);
    if v <= 0 {
        None
    } else {
        Some(v as u64)
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use crate::syswin::*;
    use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetDiskFreeSpaceExW};

    fn volume_extents(volume_path: &str) -> Option<Vec<u32>> {
        let h = WinHandle::open_query(volume_path).ok()?;
        let mut out = [0u8; 256];
        let n = h.ioctl(IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, None, &mut out).ok()?;
        let disks = parse_disk_extents(&out[..n]);
        if disks.is_empty() {
            None
        } else {
            Some(disks)
        }
    }

    fn volume_total_bytes(root: &str) -> Option<u64> {
        let wide = wide_null(root);
        let mut free_to_caller: u64 = 0;
        let mut total: u64 = 0;
        let mut total_free: u64 = 0;
        let ok = unsafe {
            GetDiskFreeSpaceExW(wide.as_ptr(), &mut free_to_caller, &mut total, &mut total_free)
        };
        if ok != 0 && total > 0 {
            Some(total)
        } else {
            None
        }
    }

    /// Disk number that carries the running Windows installation.
    pub fn system_disk() -> Option<u32> {
        let sys = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
        let letter = sys.chars().next()?;
        volume_extents(&format!("\\\\.\\{letter}:")).and_then(|d| d.into_iter().next())
    }

    fn query_descriptor(h: &WinHandle) -> Option<DeviceDescriptor> {
        let mut query = [0u8; 12];
        query[0..4].copy_from_slice(&STORAGE_DEVICE_PROPERTY.to_le_bytes());
        // Query type 0 = PropertyStandardQuery; bytes 8..12 stay zero.
        let mut buf = vec![0u8; 1024];
        let n = h.ioctl(IOCTL_STORAGE_QUERY_PROPERTY, Some(&query), &mut buf).ok()?;
        parse_device_descriptor(&buf[..n])
    }

    fn query_length(h: &WinHandle) -> Option<u64> {
        let mut buf = [0u8; 8];
        let n = h.ioctl(IOCTL_DISK_GET_LENGTH_INFO, None, &mut buf).ok()?;
        parse_length_info(&buf[..n])
    }

    /// IOCTL_DISK_GET_DRIVE_GEOMETRY_EX works without read access (unlike
    /// IOCTL_DISK_GET_LENGTH_INFO), so it is the non-admin size source for
    /// sticks that have no drive letter (for example a previously written
    /// installer stick).
    fn query_geometry_size(h: &WinHandle) -> Option<u64> {
        let mut buf = [0u8; 64];
        let n = h.ioctl(IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, None, &mut buf).ok()?;
        parse_geometry_ex_size(&buf[..n])
    }

    pub fn list_usb_drives() -> Result<Vec<DriveInfo>, String> {
        let system_disk = system_disk();
        let system_letter: Option<char> = std::env::var("SystemDrive").ok().and_then(|s| s.chars().next());

        let mut letters_by_disk: BTreeMap<u32, Vec<char>> = BTreeMap::new();
        let mut volume_removable: BTreeMap<u32, bool> = BTreeMap::new();
        let mut volume_size: BTreeMap<u32, u64> = BTreeMap::new();

        // Every letter (including SystemDrive) is mapped to its disk so the
        // system disk can be excluded even when the extent lookup failed.
        for letter in 'A'..='Z' {
            let volume = format!("\\\\.\\{letter}:");
            let Some(disks) = volume_extents(&volume) else { continue };
            let root = format!("{letter}:\\");
            let wide = wide_null(&root);
            let dtype = unsafe { GetDriveTypeW(wide.as_ptr()) };
            for disk in disks {
                letters_by_disk.entry(disk).or_default().push(letter);
                if dtype == DRIVE_REMOVABLE_U32 {
                    volume_removable.insert(disk, true);
                } else {
                    volume_removable.entry(disk).or_insert(false);
                }
                if let Some(total) = volume_total_bytes(&root) {
                    let e = volume_size.entry(disk).or_insert(0);
                    *e = e.saturating_add(total);
                }
            }
        }

        let mut found = Vec::new();
        for disk in 0..32u32 {
            let path = format!("\\\\.\\PhysicalDrive{disk}");
            let mut desc: Option<DeviceDescriptor> = None;
            let mut size = 0u64;
            let mut info: Option<WinHandle> = WinHandle::open_query(&path).ok();
            if info.is_none() {
                info = WinHandle::open(&path, 0x8000_0000 /* GENERIC_READ */, 1 | 2, 0).ok();
            }
            if let Some(h) = &info {
                desc = query_descriptor(h);
                size = query_length(h).unwrap_or(0);
                if size == 0 {
                    size = query_geometry_size(h).unwrap_or(0);
                }
            }
            drop(info);

            let removable_volume = *volume_removable.get(&disk).unwrap_or(&false);
            let is_usb = match &desc {
                Some(d) => d.bus_type == BUS_TYPE_USB || d.bus_type == BUS_TYPE_SD,
                None => removable_volume,
            };
            if !is_usb {
                continue;
            }
            if is_system_disk(disk, system_disk, system_letter, &letters_by_disk) {
                continue;
            }
            if size == 0 {
                size = *volume_size.get(&disk).unwrap_or(&0);
            }
            if size == 0 {
                continue;
            }
            let d = desc.unwrap_or_default();
            let mut letters = letters_by_disk.get(&disk).cloned().unwrap_or_default();
            letters.retain(|c| Some(*c) != system_letter);
            found.push(DriveInfo {
                disk_number: disk,
                letters,
                vendor: d.vendor,
                product: d.product,
                size_bytes: size,
                bus: "USB".to_string(),
                removable: d.removable || removable_volume,
            });
        }
        found.sort_by_key(|d| d.disk_number);
        Ok(found)
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    pub fn list_usb_drives() -> Result<Vec<DriveInfo>, String> {
        Err("USB drive detection is only available on Windows.".to_string())
    }
}

pub use imp::list_usb_drives;

#[cfg(windows)]
pub fn is_admin() -> bool {
    crate::syswin::is_elevated()
}

#[cfg(not(windows))]
pub fn is_admin() -> bool {
    false
}

#[cfg(windows)]
pub fn restart_as_admin(args: &[String]) -> Result<(), String> {
    crate::syswin::restart_as_admin(args)
}

#[cfg(not(windows))]
pub fn restart_as_admin(_args: &[String]) -> Result<(), String> {
    Err("Only available on Windows.".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn descriptor_bytes(bus: u32, removable: bool, vendor: &str, product: &str) -> Vec<u8> {
        let mut buf = vec![0u8; 64];
        let size = buf.len() as u32;
        buf[4..8].copy_from_slice(&size.to_le_bytes());
        buf[10] = u8::from(removable);
        let vendor_off = 36u32;
        let product_off = 44u32;
        buf[12..16].copy_from_slice(&vendor_off.to_le_bytes());
        buf[16..20].copy_from_slice(&product_off.to_le_bytes());
        buf[28..32].copy_from_slice(&bus.to_le_bytes());
        buf[36..36 + vendor.len()].copy_from_slice(vendor.as_bytes());
        buf[44..44 + product.len()].copy_from_slice(product.as_bytes());
        buf
    }

    #[test]
    fn parses_a_storage_device_descriptor() {
        let buf = descriptor_bytes(7, true, "SanDisk", "Ultra USB 3.0");
        let d = parse_device_descriptor(&buf).unwrap();
        assert_eq!(d.bus_type, 7);
        assert!(d.removable);
        assert_eq!(d.vendor, "SanDisk");
        assert_eq!(d.product, "Ultra USB 3.0");
    }

    #[test]
    fn rejects_short_descriptors() {
        assert!(parse_device_descriptor(&[0u8; 20]).is_none());
        let mut buf = descriptor_bytes(7, false, "A", "B");
        buf[4..8].copy_from_slice(&8u32.to_le_bytes());
        assert!(parse_device_descriptor(&buf).is_none());
    }

    #[test]
    fn parses_disk_extents() {
        let mut buf = vec![0u8; 8 + 24 * 2];
        buf[0..4].copy_from_slice(&2u32.to_le_bytes());
        buf[8..12].copy_from_slice(&3u32.to_le_bytes());
        buf[8 + 24..8 + 28].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(parse_disk_extents(&buf), vec![3, 1]);
        assert!(parse_disk_extents(&buf[..4]).is_empty());
    }

    #[test]
    fn parses_real_volume_disk_extents_bytes() {
        // Captured from IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS on \\.\E:
        // (one extent on disk 2, starting at 1 MiB, length 0x1DD079000).
        let raw: [u8; 32] = [
            0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x90, 0x07, 0xdd, 0x01, 0x00, 0x00, 0x00,
        ];
        assert_eq!(parse_disk_extents(&raw), vec![2]);
    }

    #[test]
    fn parses_length_info() {
        let mut buf = [0u8; 8];
        buf.copy_from_slice(&(64_000_000_000i64).to_le_bytes());
        assert_eq!(parse_length_info(&buf), Some(64_000_000_000));
        let neg = (-1i64).to_le_bytes();
        assert_eq!(parse_length_info(&neg), None);
    }

    #[test]
    fn parses_geometry_ex_size() {
        // Real IOCTL_DISK_GET_DRIVE_GEOMETRY_EX reply for the SanDisk Cruzer
        // Force 8 GB stick (56 bytes, queried without read access):
        // MediaType 0x3cd, bytes/sector 512 at offset 20, DiskSize
        // 8,004,304,896 at offset 24.
        let raw: [u8; 56] = [
            0xcd, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0b, 0x00, 0x00, 0x00, 0xff, 0x00, 0x00, 0x00,
            0x3f, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x18, 0xdd, 0x01, 0x00, 0x00, 0x00,
            0x18, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x40, 0x41, 0x42, 0x43, 0x44, 0x45, 0x46, 0x47,
            0x48, 0x49, 0x4a, 0x4b, 0x4c, 0x4d, 0x4e, 0x4f,
        ];
        assert_eq!(parse_geometry_ex_size(&raw), Some(8_004_304_896));
        assert_eq!(parse_geometry_ex_size(&raw[..24]), None);
        let mut zeroed = raw;
        zeroed[24..32].copy_from_slice(&0i64.to_le_bytes());
        assert_eq!(parse_geometry_ex_size(&zeroed), None);
    }

    #[test]
    fn drive_text_matches_the_drive_card() {
        let d = DriveInfo {
            disk_number: 2,
            letters: vec!['E'],
            vendor: "SanDisk".into(),
            product: "Ultra".into(),
            size_bytes: 64_000_000_000,
            bus: "USB".into(),
            removable: true,
        };
        assert_eq!(d.model(), "SanDisk Ultra");
        assert_eq!(d.details(), "USB · E:");
        assert_eq!(d.device_path(), "\\\\.\\PhysicalDrive2");
        assert_eq!(d.volume_paths(), vec!["\\\\.\\E:"]);
        assert_eq!(crate::util::format_bytes(d.size_bytes), "64 GB");

        let plain = DriveInfo { vendor: String::new(), product: String::new(), ..d.clone() };
        assert_eq!(plain.model(), "USB drive");
        let no_letter = DriveInfo { letters: vec![], ..d };
        assert_eq!(no_letter.details(), "USB · No drive letter");
    }

    #[test]
    fn system_disk_is_excluded_by_letter_even_without_the_extent_lookup() {
        let mut letters = BTreeMap::new();
        letters.insert(1u32, vec!['C', 'D']);
        letters.insert(2u32, vec!['E']);
        // The SystemDrive letter on disk 1 is enough when system_disk() is None.
        assert!(is_system_disk(1, None, Some('C'), &letters));
        assert!(!is_system_disk(2, None, Some('C'), &letters));
        // The extent lookup on its own also excludes.
        assert!(is_system_disk(2, Some(2), None, &letters));
        assert!(!is_system_disk(2, Some(1), None, &BTreeMap::new()));
        // No SystemDrive information at all: nothing is excluded on this rule alone.
        assert!(!is_system_disk(2, None, None, &letters));
    }

    #[test]
    fn same_stick_compares_more_than_the_disk_number() {
        let d = DriveInfo {
            disk_number: 2,
            letters: vec!['E'],
            vendor: "SanDisk".into(),
            product: "Ultra".into(),
            size_bytes: 64_000_000_000,
            bus: "USB".into(),
            removable: true,
        };
        assert!(d.same_stick(&d));
        let other = DriveInfo { size_bytes: 32_000_000_000, ..d.clone() };
        assert!(!d.same_stick(&other));
        let other = DriveInfo { product: "Cruzer".into(), ..d.clone() };
        assert!(!d.same_stick(&other));
        let other = DriveInfo { disk_number: 3, ..d.clone() };
        assert!(!d.same_stick(&other));
        // Drive letters may differ between two reads of the same stick.
        let other = DriveInfo { letters: vec!['F'], ..d.clone() };
        assert!(d.same_stick(&other));
    }
}

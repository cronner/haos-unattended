//! Validation of the installer USB image (`haos-installer-x86_64-usb.img`).
//!
//! Before the tool offers to write a file it proves that the file is the
//! unattended installer image and not something else (the ISO, a raw Home
//! Assistant OS image, a random download):
//!
//! 1. the file starts with a GPT (`EFI PART` at LBA 1),
//! 2. the GPT has an EFI system partition named `HAOSINSTALL`,
//! 3. the FAT boot sector of that partition carries the label `HAOSINSTALL`,
//! 4. the file is at least as large as that partition says it ends.
//!
//! What the tool writes to the stick is this image unchanged, so the same
//! checks that `scripts/make-media.sh` builds are the checks the user sees.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// GPT partition type GUID for an EFI system partition, in on-disk byte order
/// (first three fields little-endian): C12A7328-F81F-11D2-BA4B-00A0C93EC93B.
pub const ESP_TYPE_GUID: [u8; 16] = [
    0x28, 0x73, 0x2a, 0xc1, 0x1f, 0xf8, 0xd2, 0x11, 0xba, 0x4b, 0x00, 0xa0, 0xc9, 0x3e, 0xc9, 0x3b,
];

/// 11-byte FAT volume label (space padded, no NUL) written by make-media.sh.
pub const FAT_LABEL: [u8; 11] = *b"HAOSINSTALL";

/// GPT partition name, UTF-16LE.
pub const PARTITION_NAME: &str = "HAOSINSTALL";

/// The ISO 9660 volume descriptor identifier ("CD001").
const ISO_MAGIC_OFFSET: u64 = 32769;

const SECTOR: u64 = 512;
const MIN_IMAGE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbImageInfo {
    /// Size of the whole image file in bytes.
    pub size: u64,
    /// First sector of the EFI system partition that carries the installer.
    pub esp_start_lba: u64,
    /// Sectors in that partition.
    pub esp_sectors: u64,
    /// True when the partition is FAT32 (the USB image); false for FAT16.
    pub fat32: bool,
}

impl UsbImageInfo {
    pub fn esp_offset(&self) -> u64 {
        self.esp_start_lba * SECTOR
    }
}

/// Returns true when the file looks like an ISO 9660 image.
pub fn looks_like_iso(f: &mut File) -> bool {
    let mut magic = [0u8; 5];
    if f.seek(SeekFrom::Start(ISO_MAGIC_OFFSET)).is_err() {
        return false;
    }
    f.read_exact(&mut magic).is_ok() && &magic == b"CD001"
}

fn read_at(f: &mut File, offset: u64, len: usize) -> Result<Vec<u8>, String> {
    f.seek(SeekFrom::Start(offset))
        .map_err(|e| format!("cannot read the image: {e}"))?;
    let mut buf = vec![0u8; len];
    let mut got = 0;
    while got < len {
        match f.read(&mut buf[got..]) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(e) => return Err(format!("cannot read the image: {e}")),
        }
    }
    buf.truncate(got);
    Ok(buf)
}

fn le_u16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

fn le_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn le_u64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        b[off], b[off + 1], b[off + 2], b[off + 3], b[off + 4], b[off + 5], b[off + 6], b[off + 7],
    ])
}

fn decode_utf16_name(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&u| u != 0)
        .collect();
    String::from_utf16_lossy(&units)
}

/// Checks the GPT and FAT structures of an installer USB image.
pub fn inspect_usb_image(path: &Path) -> Result<UsbImageInfo, String> {
    let mut f = File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let size = f
        .metadata()
        .map_err(|e| format!("cannot read the file size: {e}"))?
        .len();

    if looks_like_iso(&mut f) {
        return Err(
            "This is an ISO file. Choose haos-installer-x86_64-usb.img, not the .iso. The ISO is for a virtual machine; the USB image is for a stick."
                .to_string(),
        );
    }
    if size < MIN_IMAGE_BYTES {
        return Err(format!(
            "This file is too small to be the installer USB image ({}).",
            crate::util::format_mib(size)
        ));
    }

    // --- GPT header at LBA 1 ---
    let hdr = read_at(&mut f, SECTOR, 92)?;
    if hdr.len() < 92 || &hdr[0..8] != b"EFI PART" {
        return Err(
            "This file is not a Home Assistant OS installer USB image (no GPT partition table)."
                .to_string(),
        );
    }
    let entry_lba = le_u64(&hdr, 72);
    let entry_count = le_u32(&hdr, 80) as usize;
    let entry_size = le_u32(&hdr, 84) as usize;
    if entry_lba == 0 || entry_count == 0 || entry_count > 4096 || !(128..=4096).contains(&entry_size)
    {
        return Err("This file has an invalid GPT partition table.".to_string());
    }
    let table_len = entry_count * entry_size;
    let table = read_at(&mut f, entry_lba * SECTOR, table_len)?;
    if table.len() < table_len {
        return Err("This file is truncated: the GPT partition table is incomplete.".to_string());
    }

    let mut esp: Option<(u64, u64, String)> = None;
    for i in 0..entry_count {
        let e = &table[i * entry_size..i * entry_size + entry_size];
        let type_guid = &e[0..16];
        if type_guid.iter().all(|&b| b == 0) {
            continue;
        }
        if type_guid == ESP_TYPE_GUID {
            let start = le_u64(e, 32);
            let end = le_u64(e, 40);
            let name = decode_utf16_name(&e[56..128.min(entry_size)]);
            if name == PARTITION_NAME {
                esp = Some((start, end, name));
                break;
            }
            if esp.is_none() {
                esp = Some((start, end, name));
            }
        }
    }
    let Some((start, end, name)) = esp else {
        return Err(
            "This file is not a Home Assistant OS installer USB image (no EFI system partition)."
                .to_string(),
        );
    };
    if name != PARTITION_NAME || start == 0 || end < start {
        return Err(
            "This file has an EFI system partition, but it is not the unattended installer (partition name is not HAOSINSTALL)."
                .to_string(),
        );
    }
    let esp_sectors = end - start + 1;

    // --- FAT boot sector of that partition ---
    let boot = read_at(&mut f, start * SECTOR, 512)?;
    if boot.len() < 512 {
        return Err("This file is truncated: the EFI system partition is incomplete.".to_string());
    }
    let jump_ok = boot[0] == 0xEB || boot[0] == 0xE9;
    let bytes_per_sector = le_u16(&boot, 0x0B);
    let root_entries = le_u16(&boot, 0x11);
    let fat_size16 = le_u16(&boot, 0x16);
    let fat_size32 = le_u32(&boot, 0x24);
    if !jump_ok || bytes_per_sector != 512 || boot[510] != 0x55 || boot[511] != 0xAA {
        return Err(
            "This file is not the unattended installer: the EFI system partition has no FAT filesystem."
                .to_string(),
        );
    }
    let fat32 = fat_size16 == 0 && fat_size32 != 0 && root_entries == 0;
    let label_off = if fat32 { 0x47 } else { 0x2B };
    if boot[label_off..label_off + 11] != FAT_LABEL {
        return Err(
            "This file is not the unattended installer: the FAT label of the EFI system partition is not HAOSINSTALL."
                .to_string(),
        );
    }

    let needed = (start + esp_sectors) * SECTOR;
    if size < needed {
        return Err("This file is truncated: it is smaller than its own partition table says.".to_string());
    }

    Ok(UsbImageInfo { size, esp_start_lba: start, esp_sectors, fat32 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::sync::atomic::{AtomicU32, Ordering};

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    fn temp_path(tag: &str) -> std::path::PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!("haos-img-test-{}-{tag}-{n}.img", std::process::id()))
    }

    struct Builder {
        gpt: bool,
        type_guid: [u8; 16],
        name: &'static str,
        label: [u8; 11],
        fat32: bool,
        fat_jump: bool,
        start: u64,
        sectors: u64,
        iso_magic: bool,
        truncate: bool,
    }

    impl Default for Builder {
        fn default() -> Self {
            Builder {
                gpt: true,
                type_guid: ESP_TYPE_GUID,
                name: "HAOSINSTALL",
                label: FAT_LABEL,
                fat32: true,
                fat_jump: true,
                start: 2048,
                sectors: 32768,
                iso_magic: false,
                truncate: false,
            }
        }
    }

    impl Builder {
        fn write(&self, path: &Path) -> u64 {
            let total = (self.start + self.sectors + 2048) * SECTOR;
            let mut f = OpenOptions::new().create(true).truncate(true).read(true).write(true).open(path).unwrap();
            f.set_len(total).unwrap();

            // GPT header at LBA 1 (skipped for the "no GPT" case).
            if self.gpt {
                let mut hdr = vec![0u8; 92];
                hdr[0..8].copy_from_slice(b"EFI PART");
                hdr[72..80].copy_from_slice(&2u64.to_le_bytes()); // entries at LBA 2
                hdr[80..84].copy_from_slice(&128u32.to_le_bytes());
                hdr[84..88].copy_from_slice(&128u32.to_le_bytes());
                f.seek(SeekFrom::Start(SECTOR)).unwrap();
                f.write_all(&hdr).unwrap();
            }

            // One partition entry.
            let mut e = vec![0u8; 128];
            e[0..16].copy_from_slice(&self.type_guid);
            e[32..40].copy_from_slice(&self.start.to_le_bytes());
            e[40..48].copy_from_slice(&(self.start + self.sectors - 1).to_le_bytes());
            for (i, u) in self.name.encode_utf16().enumerate() {
                e[56 + i * 2..58 + i * 2].copy_from_slice(&u.to_le_bytes());
            }
            f.seek(SeekFrom::Start(2 * SECTOR)).unwrap();
            f.write_all(&e).unwrap();

            // FAT boot sector of the partition.
            let mut boot = vec![0u8; 512];
            if self.fat_jump {
                boot[0] = 0xEB;
                boot[1] = 0x58;
                boot[2] = 0x90;
            }
            boot[0x0B..0x0D].copy_from_slice(&512u16.to_le_bytes());
            boot[0x0D] = 1; // sectors per cluster
            boot[0x0E..0x10].copy_from_slice(&1u16.to_le_bytes());
            boot[0x10] = if self.fat32 { 2 } else { 2 };
            if self.fat32 {
                boot[0x24..0x28].copy_from_slice(&64u32.to_le_bytes());
                boot[0x43..0x47].copy_from_slice(&0x4841_4f53u32.to_le_bytes());
                boot[0x47..0x52].copy_from_slice(&self.label);
            } else {
                boot[0x11..0x13].copy_from_slice(&512u16.to_le_bytes());
                boot[0x16..0x18].copy_from_slice(&32u16.to_le_bytes());
                boot[0x27..0x2B].copy_from_slice(&0x4841_4f53u32.to_le_bytes());
                boot[0x2B..0x36].copy_from_slice(&self.label);
            }
            boot[510] = 0x55;
            boot[511] = 0xAA;
            f.seek(SeekFrom::Start(self.start * SECTOR)).unwrap();
            f.write_all(&boot).unwrap();

            if self.iso_magic {
                f.seek(SeekFrom::Start(ISO_MAGIC_OFFSET)).unwrap();
                f.write_all(b"CD001").unwrap();
            }
            let len = if self.truncate { total - 2 * 1024 * 1024 } else { total };
            f.set_len(len).unwrap();
            len
        }
    }

    #[test]
    fn accepts_the_usb_image_layout() {
        let p = temp_path("ok");
        Builder::default().write(&p);
        let info = inspect_usb_image(&p).unwrap();
        assert_eq!(info.esp_start_lba, 2048);
        assert_eq!(info.esp_sectors, 32768);
        assert!(info.fat32);
        assert_eq!(info.esp_offset(), 2048 * 512);
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn accepts_a_fat16_esp_in_a_gpt_disk() {
        let p = temp_path("fat16");
        Builder { fat32: false, ..Default::default() }.write(&p);
        assert!(inspect_usb_image(&p).is_ok());
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn rejects_the_iso_with_a_helpful_message() {
        let p = temp_path("iso");
        Builder { iso_magic: true, ..Default::default() }.write(&p);
        let err = inspect_usb_image(&p).unwrap_err();
        assert!(err.contains("ISO"), "{err}");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn rejects_files_without_a_gpt() {
        let p = temp_path("nogpt");
        let mut b = Builder::default();
        b.gpt = false;
        b.write(&p);
        let err = inspect_usb_image(&p).unwrap_err();
        assert!(err.contains("no GPT"), "{err}");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn rejects_a_wrong_partition_name() {
        let p = temp_path("name");
        Builder { name: "EFI", ..Default::default() }.write(&p);
        let err = inspect_usb_image(&p).unwrap_err();
        assert!(err.contains("HAOSINSTALL"), "{err}");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn rejects_a_wrong_partition_type() {
        let p = temp_path("type");
        let mut guid = ESP_TYPE_GUID;
        guid[0] ^= 0xff;
        Builder { type_guid: guid, ..Default::default() }.write(&p);
        let err = inspect_usb_image(&p).unwrap_err();
        assert!(err.contains("no EFI system partition"), "{err}");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn rejects_a_wrong_fat_label() {
        let p = temp_path("label");
        let mut label = *b"HAOSINSTALL";
        label[0] = b'X';
        Builder { label, ..Default::default() }.write(&p);
        let err = inspect_usb_image(&p).unwrap_err();
        assert!(err.contains("FAT label"), "{err}");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn rejects_a_non_fat_partition() {
        let p = temp_path("nofat");
        Builder { fat_jump: false, ..Default::default() }.write(&p);
        let err = inspect_usb_image(&p).unwrap_err();
        assert!(err.contains("no FAT filesystem"), "{err}");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn rejects_a_truncated_file() {
        let p = temp_path("trunc");
        Builder { truncate: true, ..Default::default() }.write(&p);
        let err = inspect_usb_image(&p).unwrap_err();
        assert!(err.contains("truncated"), "{err}");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn esp_guid_matches_the_uuid_string() {
        // C12A7328-F81F-11D2-BA4B-00A0C93EC93B, mixed endian.
        assert_eq!(
            ESP_TYPE_GUID,
            [0x28, 0x73, 0x2a, 0xc1, 0x1f, 0xf8, 0xd2, 0x11, 0xba, 0x4b, 0x00, 0xa0, 0xc9, 0x3e, 0xc9, 0x3b]
        );
    }
}

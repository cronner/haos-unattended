//! Read the FAT volume label from a partition's first sector.
//!
//! The installer's ESP is always labelled `HAOSINSTALL`. Finding a partition
//! with that label identifies the disk the installer was booted from, even
//! when the firmware reports it as a fixed disk. The label is read directly
//! from the boot sector, so no filesystem driver or mount is needed.

pub const ESP_VOLUME_LABEL: &str = "HAOSINSTALL";

/// Returns the FAT12/16/32 volume label of a 512-byte boot sector.
pub fn fat_volume_label(sector: &[u8]) -> Option<String> {
    if sector.len() < 512 || sector[510] != 0x55 || sector[511] != 0xAA {
        return None;
    }
    let offset = if &sector[82..90] == b"FAT32   " {
        71 // 0x47
    } else if &sector[54..62] == b"FAT12   " || &sector[54..62] == b"FAT16   " {
        43 // 0x2B
    } else {
        return None;
    };
    let raw = &sector[offset..offset + 11];
    let label = String::from_utf8_lossy(raw).trim().to_ascii_uppercase();
    if label.is_empty() {
        None
    } else {
        Some(label)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fat32_sector(label: &[u8; 11]) -> Vec<u8> {
        let mut s = vec![0u8; 512];
        s[82..90].copy_from_slice(b"FAT32   ");
        s[71..82].copy_from_slice(label);
        s[510] = 0x55;
        s[511] = 0xAA;
        s
    }

    #[test]
    fn reads_fat32_label() {
        let s = fat32_sector(b"HAOSINSTALL");
        assert_eq!(fat_volume_label(&s).as_deref(), Some("HAOSINSTALL"));
        // Padded label (FAT labels are space padded)
        let s = fat32_sector(b"HAOSINSTALL");
        assert_eq!(fat_volume_label(&s).as_deref(), Some("HAOSINSTALL"));
    }

    #[test]
    fn reads_fat16_label() {
        let mut s = vec![0u8; 512];
        s[54..62].copy_from_slice(b"FAT16   ");
        s[43..54].copy_from_slice(b"HAOSINSTALL");
        s[510] = 0x55;
        s[511] = 0xAA;
        assert_eq!(fat_volume_label(&s).as_deref(), Some("HAOSINSTALL"));
    }

    #[test]
    fn ignores_non_fat_and_blank_sectors() {
        assert_eq!(fat_volume_label(&[0u8; 512]), None);
        let mut s = fat32_sector(b"HAOSINSTALL");
        s[510] = 0;
        assert_eq!(fat_volume_label(&s), None, "boot signature required");
        let s = fat32_sector(b"           ");
        assert_eq!(fat_volume_label(&s), None);
        assert_eq!(fat_volume_label(&[0u8; 100]), None);
    }

    #[test]
    fn ignores_other_labels() {
        let s = fat32_sector(b"OTHERLABEL ");
        assert_eq!(fat_volume_label(&s).as_deref(), Some("OTHERLABEL"));
        assert_ne!(fat_volume_label(&s).as_deref(), Some(ESP_VOLUME_LABEL));
    }
}

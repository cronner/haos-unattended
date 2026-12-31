//! Minimal GPT (GUID partition table) reader.
//!
//! Used for four things:
//!  * list the existing partitions of candidate disks,
//!  * refuse a disk that already carries Home Assistant OS,
//!  * check that a `.img.xz` really is a HAOS image before erasing a disk,
//!  * compare the expected HAOS partitions with the partitions the kernel
//!    sees after `BLKRRPART`.

/// One non-empty GPT partition entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Partition {
    /// 1-based partition number as the kernel numbers them (empty slots skipped).
    pub number: u32,
    /// GPT partition name (UTF-16LE on disk).
    pub name: String,
    pub type_guid: String,
    pub unique_guid: String,
    pub first_lba: u64,
    pub last_lba: u64,
}

impl Partition {
    pub fn size_bytes(&self) -> u64 {
        if self.last_lba >= self.first_lba {
            (self.last_lba - self.first_lba + 1) * 512
        } else {
            0
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gpt {
    pub disk_guid: String,
    pub first_usable_lba: u64,
    pub last_usable_lba: u64,
    pub partitions: Vec<Partition>,
}

/// CRC-32 (IEEE 802.3, reflected, as used by GPT).
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Formats a 16-byte on-disk GUID (mixed endianness) as `8-4-4-4-12` lowercase hex.
pub fn guid_string(b: &[u8]) -> String {
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[3], b[2], b[1], b[0], b[5], b[4], b[7], b[6], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

/// Linux `PARTUUID` of a GPT partition is its unique GUID in plain hex form.
pub fn gpt_partuuid(b: &[u8]) -> String {
    guid_string(b).replace('-', "")
}

fn le_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn le_u64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        b[off],
        b[off + 1],
        b[off + 2],
        b[off + 3],
        b[off + 4],
        b[off + 5],
        b[off + 6],
        b[off + 7],
    ])
}

fn decode_name(raw: &[u8]) -> String {
    let units: Vec<u16> = raw
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&u| u != 0)
        .collect();
    String::from_utf16_lossy(&units)
}

/// Parses the primary GPT from a buffer that starts at LBA 0 of the disk
/// (at least the first 1 MiB, which covers the header and the entry array).
pub fn parse_primary_gpt(buf: &[u8]) -> Result<Gpt, String> {
    if buf.len() < 512 + 92 {
        return Err("disk is too small to hold a GPT header".to_string());
    }
    let hdr = &buf[512..1024.min(buf.len())];
    if &hdr[0..8] != b"EFI PART" {
        return Err("no GPT signature (disk is unpartitioned or uses MBR)".to_string());
    }
    let revision = le_u32(hdr, 8);
    if revision != 0x0001_0000 {
        return Err(format!("unsupported GPT revision {revision:#010x}"));
    }
    let header_size = le_u32(hdr, 12) as usize;
    if !(92..=512).contains(&header_size) || hdr.len() < header_size {
        return Err(format!("invalid GPT header size {header_size}"));
    }
    let stored_crc = le_u32(hdr, 16);
    let mut header = hdr[..header_size].to_vec();
    header[16..20].fill(0);
    let calc_crc = crc32(&header);
    if calc_crc != stored_crc {
        return Err(format!(
            "GPT header CRC mismatch (stored {stored_crc:#010x}, computed {calc_crc:#010x})"
        ));
    }
    let my_lba = le_u64(hdr, 24);
    if my_lba != 1 {
        return Err(format!("GPT primary header claims LBA {my_lba}, expected 1"));
    }
    let first_usable_lba = le_u64(hdr, 40);
    let last_usable_lba = le_u64(hdr, 48);
    let disk_guid = guid_string(&hdr[56..72]);
    let entry_lba = le_u64(hdr, 72);
    let num_entries = le_u32(hdr, 80);
    let entry_size = le_u32(hdr, 84) as usize;
    let entries_crc = le_u32(hdr, 88);
    if num_entries == 0 || num_entries > 4096 {
        return Err(format!("invalid GPT partition entry count {num_entries}"));
    }
    if entry_size < 128 || entry_size > 4096 || entry_size % 8 != 0 {
        return Err(format!("invalid GPT partition entry size {entry_size}"));
    }
    let start = (entry_lba as usize)
        .checked_mul(512)
        .ok_or_else(|| "GPT entry array offset overflows".to_string())?;
    let len = (num_entries as usize)
        .checked_mul(entry_size)
        .ok_or_else(|| "GPT entry array size overflows".to_string())?;
    let end = start
        .checked_add(len)
        .ok_or_else(|| "GPT entry array size overflows".to_string())?;
    if buf.len() < end {
        return Err("GPT partition entry array lies outside the readable data".to_string());
    }
    let entries = &buf[start..end];
    let calc = crc32(entries);
    if calc != entries_crc {
        return Err(format!(
            "GPT partition entry array CRC mismatch (stored {entries_crc:#010x}, computed {calc:#010x})"
        ));
    }
    let mut partitions = Vec::new();
    for (i, e) in entries.chunks_exact(entry_size).enumerate() {
        if e[0..16].iter().all(|&b| b == 0) {
            continue;
        }
        let first_lba = le_u64(e, 32);
        let last_lba = le_u64(e, 40);
        if last_lba < first_lba {
            return Err(format!("GPT entry {} has an invalid extent", i + 1));
        }
        partitions.push(Partition {
            number: partitions.len() as u32 + 1,
            name: decode_name(&e[56..128.min(entry_size)]),
            type_guid: guid_string(&e[0..16]),
            unique_guid: guid_string(&e[16..32]),
            first_lba,
            last_lba,
        });
    }
    if partitions.is_empty() {
        return Err("GPT has no partitions".to_string());
    }
    Ok(Gpt {
        disk_guid,
        first_usable_lba,
        last_usable_lba,
        partitions,
    })
}

/// True when the partition list carries the two marker partitions of a Home
/// Assistant OS disk image.
pub fn is_haos_image(partitions: &[Partition]) -> bool {
    partitions.iter().any(|p| p.name.eq_ignore_ascii_case("hassos-boot"))
        && partitions.iter().any(|p| p.name.eq_ignore_ascii_case("hassos-data"))
}

/// True when a disk already carries a Home Assistant installation (the same
/// labels the original haos-installer.sh checked with lsblk).
pub fn has_existing_haos(partitions: &[Partition]) -> bool {
    partitions.iter().any(|p| {
        p.name.eq_ignore_ascii_case("hassos-boot") || p.name.eq_ignore_ascii_case("hassos-data")
    })
}

pub fn partition_names(partitions: &[Partition]) -> String {
    partitions
        .iter()
        .map(|p| p.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
pub(crate) fn build_test_gpt(parts: &[(u64, u64, &str)]) -> Vec<u8> {
    let mut buf = vec![0u8; 1024 * 1024];
    let num_entries: u32 = 128;
    let entry_size: u32 = 128;
    {
        let h = &mut buf[512..512 + 92];
        h[0..8].copy_from_slice(b"EFI PART");
        h[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
        h[12..16].copy_from_slice(&92u32.to_le_bytes());
        h[24..32].copy_from_slice(&1u64.to_le_bytes());
        h[32..40].copy_from_slice(&(1u64 + 1024 * 1024 / 512).to_le_bytes());
        h[40..48].copy_from_slice(&34u64.to_le_bytes());
        h[48..56].copy_from_slice(&(2048u64 + 1024 * 1024 / 512).to_le_bytes());
        h[56..72].copy_from_slice(&[
            0x33, 0x22, 0x11, 0x00, 0x55, 0x44, 0x77, 0x66, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff,
        ]);
        h[72..80].copy_from_slice(&2u64.to_le_bytes());
        h[80..84].copy_from_slice(&num_entries.to_le_bytes());
        h[84..88].copy_from_slice(&entry_size.to_le_bytes());
    }
    for (i, (first, last, name)) in parts.iter().enumerate() {
        let e = &mut buf[1024 + i * 128..1024 + (i + 1) * 128];
        e[0..16].copy_from_slice(&[0x11 + i as u8; 16]);
        e[16..32].copy_from_slice(&[0x80 + i as u8; 16]);
        e[32..40].copy_from_slice(&first.to_le_bytes());
        e[40..48].copy_from_slice(&last.to_le_bytes());
        for (j, cu) in name.encode_utf16().enumerate().take(36) {
            e[56 + j * 2..58 + j * 2].copy_from_slice(&cu.to_le_bytes());
        }
    }
    let entries_len = (num_entries * entry_size) as usize;
    let entries_crc = crc32(&buf[1024..1024 + entries_len]);
    buf[512 + 88..512 + 92].copy_from_slice(&entries_crc.to_le_bytes());
    let header_crc = crc32(&buf[512..512 + 92]);
    buf[512 + 16..512 + 20].copy_from_slice(&header_crc.to_le_bytes());
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_valid_gpt() {
        let buf = build_test_gpt(&[(2048, 4095, "hassos-boot"), (4096, 6000, "hassos-data")]);
        let g = parse_primary_gpt(&buf).unwrap();
        assert_eq!(g.partitions.len(), 2);
        assert_eq!(g.partitions[0].name, "hassos-boot");
        assert_eq!(g.partitions[0].number, 1);
        assert_eq!(g.partitions[0].first_lba, 2048);
        assert_eq!(g.partitions[0].size_bytes(), 2048 * 512);
        assert_eq!(g.partitions[1].name, "hassos-data");
        assert_eq!(g.partitions[1].number, 2);
        assert_eq!(g.disk_guid, "00112233-4455-6677-8899-aabbccddeeff");
        assert!(is_haos_image(&g.partitions));
        assert!(has_existing_haos(&g.partitions));
    }

    #[test]
    fn empty_slots_do_not_shift_partition_numbers() {
        // Build entries with a hole: entry 0 present, entry 1 empty, entry 2 present.
        let mut buf = vec![0u8; 1024 * 128];
        // Reuse the test builder then move the second entry to slot 3.
        let base = build_test_gpt(&[(2048, 4095, "hassos-boot"), (4096, 6000, "hassos-data")]);
        let n = base.len().min(buf.len());
        buf[..n].copy_from_slice(&base[..n]);
        let second: Vec<u8> = buf[1024 + 128..1024 + 256].to_vec();
        buf[1024 + 128..1024 + 256].fill(0);
        buf[1024 + 3 * 128..1024 + 4 * 128].copy_from_slice(&second);
        let num_entries: u32 = 128;
        let entries_crc = crc32(&buf[1024..1024 + (num_entries * 128) as usize]);
        buf[512 + 88..512 + 92].copy_from_slice(&entries_crc.to_le_bytes());
        buf[512 + 16..512 + 20].fill(0);
        let header_crc = crc32(&buf[512..512 + 92]);
        buf[512 + 16..512 + 20].copy_from_slice(&header_crc.to_le_bytes());
        let g = parse_primary_gpt(&buf).unwrap();
        assert_eq!(g.partitions.len(), 2);
        assert_eq!(g.partitions[1].name, "hassos-data");
        assert_eq!(g.partitions[1].number, 2);
    }

    #[test]
    fn rejects_missing_signature_and_corruption() {
        assert!(parse_primary_gpt(&vec![0u8; 4096]).is_err());
        assert!(parse_primary_gpt(&[0u8; 100]).is_err());

        let mut buf = build_test_gpt(&[(2048, 4095, "hassos-boot"), (4096, 6000, "hassos-data")]);
        buf[512 + 40] ^= 0xFF; // corrupt header
        assert!(parse_primary_gpt(&buf).unwrap_err().contains("header CRC"));
        let mut buf = build_test_gpt(&[(2048, 4095, "hassos-boot"), (4096, 6000, "hassos-data")]);
        buf[1024 + 60] ^= 0xFF; // corrupt a partition name
        assert!(parse_primary_gpt(&buf).unwrap_err().contains("entry array CRC"));
    }

    #[test]
    fn truncation_is_an_error() {
        let buf = build_test_gpt(&[(2048, 4095, "hassos-boot")]);
        assert!(parse_primary_gpt(&buf[..2000]).is_err());
    }

    #[test]
    fn recognises_haos_and_non_haos_layouts() {
        let other = build_test_gpt(&[(2048, 4095, "EFI System"), (4096, 6000, "root")]);
        let g = parse_primary_gpt(&other).unwrap();
        assert!(!is_haos_image(&g.partitions));
        assert!(!has_existing_haos(&g.partitions));

        let only_boot = build_test_gpt(&[(2048, 4095, "hassos-boot")]);
        let g = parse_primary_gpt(&only_boot).unwrap();
        assert!(!is_haos_image(&g.partitions));
        assert!(has_existing_haos(&g.partitions));
    }

    #[test]
    fn guid_formatting_matches_linux_partuuid_relation() {
        let b: [u8; 16] = [0x33, 0x22, 0x11, 0x00, 0x55, 0x44, 0x77, 0x66, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff];
        assert_eq!(guid_string(&b), "00112233-4455-6677-8899-aabbccddeeff");
        assert_eq!(gpt_partuuid(&b), "00112233445566778899aabbccddeeff");
    }

    #[test]
    fn crc32_matches_known_vector() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }
}

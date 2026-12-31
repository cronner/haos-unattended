//! Offline bundle on the installer USB stick.
//!
//! The tool can put the current Home Assistant OS image on the same stick as
//! the installer. It adds a second GPT partition named `HAOSOFFLINE` after the
//! EFI system partition and writes a 512-byte header block followed by the raw
//! `haos_generic-x86-64-<version>.img.xz` file into it. The Linux installer
//! finds that partition when it boots from the stick, copies the payload to
//! RAM and installs from it, so the PC needs no network.
//!
//! ```text
//! offset  size  field
//! 0       8     magic "HAOSOFF1"
//! 8       8     u64 little-endian payload length in bytes (.img.xz)
//! 16      32    SHA256 of the payload
//! 48      32    version as ASCII text (for example "18.4"), zero padded
//! 80      16    reserved, zeros
//! 96      416   zeros (padding to a sector boundary)
//! 512     ...   the .img.xz payload
//! ```
//!
//! Nothing is mounted: the partition is written as raw bytes at its LBA
//! offset, like the installer image itself. The same format is parsed by
//! `installer/src/offline.rs`.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::util::format_bytes;

pub const PART_NAME: &str = "HAOSOFFLINE";
pub const HEADER_LEN: usize = 96;
/// Size of the header block at the start of the partition: the 96-byte header
/// plus zero padding, so the payload starts at a sector boundary.
pub const PAYLOAD_OFFSET: usize = 512;
pub const MAGIC: [u8; 8] = *b"HAOSOFF1";
pub const SECTOR: u64 = 512;
/// One MiB in sectors: partition start and size are aligned to this.
pub const ALIGN_SECTORS: u64 = 2048;
const MAX_VERSION_LEN: usize = 32;
/// Sanity limits for the payload length (bytes).
const MIN_PAYLOAD: u64 = 1024 * 1024;
const MAX_PAYLOAD: u64 = 8 * 1024 * 1024 * 1024;

/// GPT type GUID "Linux filesystem data" (0FC63DAF-8483-4772-8E79-3D69D8477DE4).
pub const PART_TYPE_GUID: [u8; 16] = [
    0xAF, 0x3D, 0xC6, 0x0F, 0x83, 0x84, 0x72, 0x47, 0x8E, 0x79, 0x3D, 0x69, 0xD8, 0x47, 0x7D, 0xE4,
];
/// GPT unique GUID of the offline partition (fixed, so every stick is alike).
pub const PART_UNIQUE_GUID: [u8; 16] = [
    0x53, 0x4F, 0x41, 0x48, 0x46, 0x4F, 0x4C, 0x46, 0x49, 0x4E, 0x45, 0x00, 0x00, 0x00, 0x00, 0x01,
];
/// GPT type GUID of an EFI system partition (C12A7328-F81F-11D2-BA4B-00A0C93EC93B);
/// used by the tests to build a source partition table.
#[cfg(test)]
const ESP_TYPE_GUID: [u8; 16] = [
    0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B,
];

// ---------------------------------------------------------------------------
// Header
// ---------------------------------------------------------------------------

/// The 96-byte header that starts the offline partition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfflineHeader {
    pub version: String,
    pub payload_len: u64,
    pub sha256: [u8; 32],
}

/// Same rule as the installer: dot-separated decimal numbers, at least two
/// parts, no letters (`18.4` yes, `18.5.rc1` no).
pub fn is_valid_version(v: &str) -> bool {
    if v.is_empty() || v.len() > MAX_VERSION_LEN {
        return false;
    }
    let parts: Vec<&str> = v.split('.').collect();
    parts.len() >= 2
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 5 && p.bytes().all(|b| b.is_ascii_digit()))
}

pub fn encode_header(h: &OfflineHeader) -> Result<[u8; HEADER_LEN], String> {
    if !is_valid_version(&h.version) {
        return Err(format!("Invalid Home Assistant OS version: {:?}", h.version));
    }
    if !(MIN_PAYLOAD..=MAX_PAYLOAD).contains(&h.payload_len) {
        return Err(format!("Invalid Home Assistant OS image size: {} bytes.", h.payload_len));
    }
    let mut out = [0u8; HEADER_LEN];
    out[0..8].copy_from_slice(&MAGIC);
    out[8..16].copy_from_slice(&h.payload_len.to_le_bytes());
    out[16..48].copy_from_slice(&h.sha256);
    out[48..48 + h.version.len()].copy_from_slice(h.version.as_bytes());
    Ok(out)
}

/// The 512-byte block at the start of the offline partition: the 96-byte
/// header followed by zero padding.
pub fn encode_header_block(h: &OfflineHeader) -> Result<[u8; PAYLOAD_OFFSET], String> {
    let mut out = [0u8; PAYLOAD_OFFSET];
    out[..HEADER_LEN].copy_from_slice(&encode_header(h)?);
    Ok(out)
}

pub fn parse_header(buf: &[u8]) -> Result<OfflineHeader, String> {
    if buf.len() < HEADER_LEN {
        return Err("The offline header is shorter than 96 bytes.".to_string());
    }
    if buf[0..8] != MAGIC {
        return Err("The offline partition has no HAOSOFF1 header.".to_string());
    }
    let payload_len = le_u64(buf, 8);
    let mut sha256 = [0u8; 32];
    sha256.copy_from_slice(&buf[16..48]);
    let raw_version = &buf[48..80];
    let end = raw_version.iter().position(|&b| b == 0).unwrap_or(raw_version.len());
    let version = std::str::from_utf8(&raw_version[..end])
        .map_err(|_| "The offline header has a version that is not text.".to_string())?
        .to_string();
    if !is_valid_version(&version) {
        return Err(format!("The offline header has an invalid version {version:?}."));
    }
    if !(MIN_PAYLOAD..=MAX_PAYLOAD).contains(&payload_len) {
        return Err(format!("The offline header has an impossible payload length ({payload_len} bytes)."));
    }
    Ok(OfflineHeader { version, payload_len, sha256 })
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

fn le_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn le_u64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        b[off], b[off + 1], b[off + 2], b[off + 3], b[off + 4], b[off + 5], b[off + 6], b[off + 7],
    ])
}

fn put_le32(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn put_le64(b: &mut [u8], off: usize, v: u64) {
    b[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

/// CRC-32 (IEEE 802.3, reflected) as used by GPT.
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

fn align_up(v: u64, align: u64) -> u64 {
    v.div_ceil(align) * align
}

// ---------------------------------------------------------------------------
// GPT entries and headers
// ---------------------------------------------------------------------------

/// One 128-byte GPT partition entry. `name` is cut to the GPT limit of 36
/// UTF-16 code units.
pub fn make_partition_entry(
    type_guid: &[u8; 16],
    unique_guid: &[u8; 16],
    first_lba: u64,
    last_lba: u64,
    name: &str,
) -> [u8; 128] {
    let mut e = [0u8; 128];
    e[0..16].copy_from_slice(type_guid);
    e[16..32].copy_from_slice(unique_guid);
    e[32..40].copy_from_slice(&first_lba.to_le_bytes());
    e[40..48].copy_from_slice(&last_lba.to_le_bytes());
    for (i, u) in name.encode_utf16().take(36).enumerate() {
        e[56 + i * 2..58 + i * 2].copy_from_slice(&u.to_le_bytes());
    }
    e
}

/// The parts of the installer image's primary GPT this module needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceGpt {
    pub disk_guid: [u8; 16],
    pub first_usable_lba: u64,
    pub entry_count: u32,
    pub entry_size: u32,
    pub entries: Vec<u8>,
}

/// Fields of a GPT header, used to check what was written to the stick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GptHeaderFields {
    pub current_lba: u64,
    pub backup_lba: u64,
    pub first_usable_lba: u64,
    pub last_usable_lba: u64,
    pub disk_guid: [u8; 16],
    pub entry_lba: u64,
    pub entry_count: u32,
    pub entry_size: u32,
    pub entries_crc: u32,
}

/// Parses and checksums a GPT header (512 bytes, at least the 92-byte header).
pub fn parse_gpt_header(hdr: &[u8]) -> Result<GptHeaderFields, String> {
    if hdr.len() < 92 || hdr[0..8] != *b"EFI PART" {
        return Err("The partition table on the stick has no GPT header.".to_string());
    }
    let size = le_u32(hdr, 12) as usize;
    if !(92..=hdr.len()).contains(&size) {
        return Err("The partition table on the stick has an invalid GPT header size.".to_string());
    }
    let stored = le_u32(hdr, 16);
    let mut copy = hdr[..size].to_vec();
    copy[16..20].fill(0);
    if crc32(&copy) != stored {
        return Err("The GPT header checksum on the stick is wrong.".to_string());
    }
    let mut disk_guid = [0u8; 16];
    disk_guid.copy_from_slice(&hdr[56..72]);
    Ok(GptHeaderFields {
        current_lba: le_u64(hdr, 24),
        backup_lba: le_u64(hdr, 32),
        first_usable_lba: le_u64(hdr, 40),
        last_usable_lba: le_u64(hdr, 48),
        disk_guid,
        entry_lba: le_u64(hdr, 72),
        entry_count: le_u32(hdr, 80),
        entry_size: le_u32(hdr, 84),
        entries_crc: le_u32(hdr, 88),
    })
}

fn build_gpt_header(
    current_lba: u64,
    backup_lba: u64,
    first_usable_lba: u64,
    last_usable_lba: u64,
    disk_guid: &[u8; 16],
    entry_lba: u64,
    entry_count: u32,
    entry_size: u32,
    entries_crc: u32,
) -> [u8; 512] {
    let mut h = [0u8; 512];
    h[0..8].copy_from_slice(b"EFI PART");
    put_le32(&mut h, 8, 0x0001_0000);
    put_le32(&mut h, 12, 92);
    put_le64(&mut h, 24, current_lba);
    put_le64(&mut h, 32, backup_lba);
    put_le64(&mut h, 40, first_usable_lba);
    put_le64(&mut h, 48, last_usable_lba);
    h[56..72].copy_from_slice(disk_guid);
    put_le64(&mut h, 72, entry_lba);
    put_le32(&mut h, 80, entry_count);
    put_le32(&mut h, 84, entry_size);
    put_le32(&mut h, 88, entries_crc);
    let crc = crc32(&h[..92]);
    put_le32(&mut h, 16, crc);
    h
}

fn find_nonempty(entries: &[u8], entry_count: u32, entry_size: u32) -> Result<Vec<(u64, u64)>, String> {
    let esz = entry_size as usize;
    if esz < 128 || entries.len() < entry_count as usize * esz {
        return Err("The partition table of the installer image is incomplete.".to_string());
    }
    let mut out = Vec::new();
    for i in 0..entry_count as usize {
        let e = &entries[i * esz..i * esz + esz];
        if e[0..16].iter().all(|&b| b == 0) {
            continue;
        }
        let start = le_u64(e, 32);
        let end = le_u64(e, 40);
        if start == 0 || end < start {
            return Err("The partition table of the installer image has an invalid entry.".to_string());
        }
        out.push((start, end));
    }
    Ok(out)
}

/// Finds a partition entry by its name; returns `(first_lba, last_lba)`.
pub fn find_partition_entry(entries: &[u8], entry_count: u32, entry_size: u32, name: &str) -> Option<(u64, u64)> {
    let esz = entry_size as usize;
    if esz < 128 || entries.len() < entry_count as usize * esz {
        return None;
    }
    for i in 0..entry_count as usize {
        let e = &entries[i * esz..i * esz + esz];
        if e[0..16].iter().all(|&b| b == 0) {
            continue;
        }
        let units: Vec<u16> = e[56..128].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        let len = units.iter().position(|&u| u == 0).unwrap_or(units.len());
        if String::from_utf16_lossy(&units[..len]) == name {
            return Some((le_u64(e, 32), le_u64(e, 40)));
        }
    }
    None
}

/// Reads the primary GPT of an installer USB image file.
pub fn read_source_gpt(path: &Path) -> Result<SourceGpt, String> {
    let mut f = File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let mut hdr = [0u8; 512];
    f.seek(SeekFrom::Start(512)).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    f.read_exact(&mut hdr).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let fields = parse_gpt_header(&hdr).map_err(|e| format!("{}: {e}", path.display()))?;
    if fields.entry_size != 128 || !(2..=128).contains(&fields.entry_count) || fields.entry_lba == 0 {
        return Err(format!("{} has a partition table this tool cannot extend.", path.display()));
    }
    let len = fields.entry_count as usize * fields.entry_size as usize;
    let mut entries = vec![0u8; len];
    f.seek(SeekFrom::Start(fields.entry_lba * SECTOR))
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    f.read_exact(&mut entries).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if crc32(&entries) != fields.entries_crc {
        return Err(format!("{} has a damaged partition table (entries checksum).", path.display()));
    }
    Ok(SourceGpt {
        disk_guid: fields.disk_guid,
        first_usable_lba: fields.first_usable_lba,
        entry_count: fields.entry_count,
        entry_size: fields.entry_size,
        entries,
    })
}

/// Builds a primary GPT (512-byte header + entries) for a source image file;
/// used by tests to make a minimal installer image.
pub fn encode_primary_gpt(source: &SourceGpt, backup_lba: u64) -> Vec<u8> {
    let entries_crc = crc32(&source.entries);
    let hdr = build_gpt_header(
        1,
        backup_lba,
        source.first_usable_lba,
        0,
        &source.disk_guid,
        2,
        source.entry_count,
        source.entry_size,
        entries_crc,
    );
    let mut out = Vec::with_capacity(512 + source.entries.len());
    out.extend_from_slice(&hdr);
    out.extend_from_slice(&source.entries);
    out
}

// ---------------------------------------------------------------------------
// Layout of the offline partition
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfflinePlan {
    pub first_lba: u64,
    pub last_lba: u64,
    pub part_offset: u64,
    pub payload_len: u64,
    pub disk_sectors: u64,
    /// 96-byte header + payload.
    pub total_blob: u64,
}

/// Places `HAOSOFFLINE` after the last used sector of the installer image.
/// The partition is rounded up to whole MiB and room is kept for the backup
/// GPT at the end of the stick.
pub fn plan(source: &SourceGpt, disk_bytes: u64, payload_len: u64) -> Result<OfflinePlan, String> {
    if !(MIN_PAYLOAD..=MAX_PAYLOAD).contains(&payload_len) {
        return Err(format!("The Home Assistant OS image has an unusable size ({} bytes).", payload_len));
    }
    let used = find_nonempty(&source.entries, source.entry_count, source.entry_size)?;
    let max_end = used.iter().map(|&(_, end)| end).max().unwrap_or(0);
    if max_end == 0 {
        return Err("The installer image has no partitions.".to_string());
    }
    let first_lba = align_up(max_end + 1, ALIGN_SECTORS).max(align_up(source.first_usable_lba, ALIGN_SECTORS));
    let blob = PAYLOAD_OFFSET as u64 + payload_len;
    let part_sectors = align_up(blob, ALIGN_SECTORS * SECTOR) / SECTOR;
    let last_lba = first_lba + part_sectors - 1;
    let disk_sectors = disk_bytes / SECTOR;
    // 32 sectors for the backup entries + 1 for the backup header at the end.
    let needed_sectors = last_lba + 1 + 33;
    if disk_sectors < needed_sectors || last_lba > disk_sectors.saturating_sub(34) {
        let needed = needed_sectors * SECTOR;
        return Err(format!(
            "The USB stick is too small for the offline installer: it needs at least {} and has {}. Use a larger stick, or choose the installer without Home Assistant OS on the stick.",
            format_bytes(needed),
            format_bytes(disk_bytes)
        ));
    }
    Ok(OfflinePlan {
        first_lba,
        last_lba,
        part_offset: first_lba * SECTOR,
        payload_len,
        disk_sectors,
        total_blob: blob,
    })
}

/// Reads the GPT of `image_path` and plans the offline partition for a stick
/// of `disk_bytes`. Used by the Write screen to warn before erasing.
pub fn plan_for_image(image_path: &Path, disk_bytes: u64, payload_len: u64) -> Result<OfflinePlan, String> {
    let src = read_source_gpt(image_path)?;
    plan(&src, disk_bytes, payload_len)
}

/// Everything that is written to the stick for the offline bundle.
#[derive(Debug, Clone)]
pub struct GptBytes {
    /// Primary GPT header (LBA 1) followed by the partition entries (LBA 2..).
    /// Written at byte offset 512.
    pub primary: Vec<u8>,
    pub backup_entries: Vec<u8>,
    pub backup_entries_offset: u64,
    pub backup_header: [u8; 512],
    pub backup_header_offset: u64,
    /// 512-byte header block (96-byte header + zeros); the payload follows it.
    pub header_block: [u8; PAYLOAD_OFFSET],
    pub payload_sha256: [u8; 32],
}

/// Builds the new primary and backup GPT plus the offline header.
pub fn build_gpt(source: &SourceGpt, plan: &OfflinePlan, header: &OfflineHeader) -> Result<GptBytes, String> {
    let header_block = encode_header_block(header)?;
    if header.payload_len != plan.payload_len {
        return Err("Internal error: the offline plan does not match the header.".to_string());
    }
    let esz = source.entry_size as usize;
    let len = source.entry_count as usize * esz;
    if esz < 128 || source.entries.len() != len {
        return Err("The partition table of the installer image has an unexpected size.".to_string());
    }
    let _ = find_nonempty(&source.entries, source.entry_count, source.entry_size)?;
    let mut entries = source.entries.clone();
    let slot = (0..source.entry_count as usize)
        .find(|&i| entries[i * esz..i * esz + 16].iter().all(|&b| b == 0))
        .ok_or("The partition table of the installer image has no free entry for the offline partition.")?;
    let new_entry = make_partition_entry(
        &PART_TYPE_GUID,
        &PART_UNIQUE_GUID,
        plan.first_lba,
        plan.last_lba,
        PART_NAME,
    );
    entries[slot * esz..slot * esz + 128].copy_from_slice(&new_entry);
    let entries_crc = crc32(&entries);

    let last_usable = plan.disk_sectors - 34;
    let backup_lba = plan.disk_sectors - 1;
    let backup_entry_lba = backup_lba - 32;
    let primary_hdr = build_gpt_header(
        1,
        backup_lba,
        source.first_usable_lba,
        last_usable,
        &source.disk_guid,
        2,
        source.entry_count,
        source.entry_size,
        entries_crc,
    );
    let backup_hdr = build_gpt_header(
        backup_lba,
        1,
        source.first_usable_lba,
        last_usable,
        &source.disk_guid,
        backup_entry_lba,
        source.entry_count,
        source.entry_size,
        entries_crc,
    );
    let mut primary = Vec::with_capacity(512 + entries.len());
    primary.extend_from_slice(&primary_hdr);
    primary.extend_from_slice(&entries);
    Ok(GptBytes {
        primary,
        backup_entries: entries,
        backup_entries_offset: backup_entry_lba * SECTOR,
        backup_header: backup_hdr,
        backup_header_offset: backup_lba * SECTOR,
        header_block,
        payload_sha256: header.sha256,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn source_with_esp(esp_start: u64, esp_end: u64) -> SourceGpt {
        let mut entries = vec![0u8; 128 * 128];
        let e = make_partition_entry(&ESP_TYPE_GUID, &[0x11; 16], esp_start, esp_end, "HAOSINSTALL");
        entries[..128].copy_from_slice(&e);
        SourceGpt {
            disk_guid: [0x42; 16],
            first_usable_lba: 34,
            entry_count: 128,
            entry_size: 128,
            entries,
        }
    }

    fn sha_of(data: &[u8]) -> [u8; 32] {
        crate::util::sha256_of_bytes(data)
    }

    #[test]
    fn crc32_matches_the_standard_vector() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn header_round_trips_and_rejects_bad_input() {
        let h = OfflineHeader { version: "18.4".to_string(), payload_len: 538_830_908, sha256: sha_of(b"x") };
        let bytes = encode_header(&h).unwrap();
        assert_eq!(&bytes[0..8], b"HAOSOFF1");
        assert_eq!(bytes[8..16], 538_830_908u64.to_le_bytes());
        assert!(bytes[80..96].iter().all(|&b| b == 0));
        assert_eq!(parse_header(&bytes).unwrap(), h);

        let mut bad = bytes;
        bad[0] = b'X';
        assert!(parse_header(&bad).unwrap_err().contains("HAOSOFF1"));
        let bad_ver = OfflineHeader { version: "18.5.rc1".to_string(), ..h.clone() };
        assert!(encode_header(&bad_ver).unwrap_err().contains("version"));
        let empty = OfflineHeader { payload_len: 0, ..h.clone() };
        assert!(encode_header(&empty).is_err());
    }

    #[test]
    fn header_layout_matches_the_installer() {
        // The same golden layout is asserted in installer/src/offline.rs.
        let h = OfflineHeader { version: "18.4".to_string(), payload_len: 538_830_908, sha256: [0xAB; 32] };
        let mut expect = [0u8; HEADER_LEN];
        expect[0..8].copy_from_slice(b"HAOSOFF1");
        expect[8..16].copy_from_slice(&[0x3c, 0xe8, 0x1d, 0x20, 0, 0, 0, 0]);
        expect[16..48].fill(0xAB);
        expect[48..52].copy_from_slice(b"18.4");
        let block = encode_header_block(&h).unwrap();
        assert_eq!(&block[..HEADER_LEN], &expect[..]);
        assert!(block[HEADER_LEN..].iter().all(|&b| b == 0));
        assert_eq!(block.len(), 512);
        assert_eq!(parse_header(&block).unwrap(), h);
    }

    #[test]
    fn plans_the_partition_after_the_efi_system_partition() {
        let src = source_with_esp(2048, 133_119);
        let payload = 538_830_908u64;
        let plan = plan(&src, 8 * 1024 * 1024 * 1024, payload).unwrap();
        assert_eq!(plan.first_lba, 133_120);
        let blob = PAYLOAD_OFFSET as u64 + payload;
        let expect_sectors = blob.div_ceil(2048 * SECTOR) * 2048;
        assert_eq!(plan.last_lba, 133_120 + expect_sectors - 1);
        assert_eq!(plan.part_offset, 133_120 * 512);
        assert_eq!(plan.total_blob, blob);
    }

    #[test]
    fn refuses_a_stick_that_is_too_small() {
        let src = source_with_esp(2048, 133_119);
        let err = plan(&src, 500 * 1024 * 1024, 538_830_908).unwrap_err();
        assert!(err.contains("too small"), "{err}");
        assert!(err.contains("needs at least"), "{err}");
    }

    #[test]
    fn builds_primary_and_backup_gpt_with_the_offline_entry() {
        let src = source_with_esp(2048, 133_119);
        let payload = 2_500_000u64;
        let disk_bytes = 512 * 1024 * 1024u64;
        let plan = plan(&src, disk_bytes, payload).unwrap();
        let header = OfflineHeader { version: "18.4".to_string(), payload_len: payload, sha256: sha_of(b"payload") };
        let gpt = build_gpt(&src, &plan, &header).unwrap();

        // Primary header at offset 0 of `primary` (LBA 1 on the stick).
        let ph = parse_gpt_header(&gpt.primary[..512]).unwrap();
        assert_eq!(ph.current_lba, 1);
        assert_eq!(ph.backup_lba, plan.disk_sectors - 1);
        assert_eq!(ph.first_usable_lba, 34);
        assert_eq!(ph.last_usable_lba, plan.disk_sectors - 34);
        assert_eq!(ph.entry_lba, 2);
        assert_eq!(ph.entry_count, 128);
        assert_eq!(ph.entry_size, 128);
        assert_eq!(ph.disk_guid, src.disk_guid);
        let entries = &gpt.primary[512..];
        assert_eq!(crc32(entries), ph.entries_crc);
        // The ESP entry is kept, the offline entry is added next to it.
        assert_eq!(find_partition_entry(entries, 128, 128, "HAOSINSTALL"), Some((2048, 133_119)));
        assert_eq!(find_partition_entry(entries, 128, 128, "HAOSOFFLINE"), Some((plan.first_lba, plan.last_lba)));

        // Backup header and entries describe the same table.
        let bh = parse_gpt_header(&gpt.backup_header).unwrap();
        assert_eq!(bh.current_lba, plan.disk_sectors - 1);
        assert_eq!(bh.backup_lba, 1);
        assert_eq!(bh.entry_lba, plan.disk_sectors - 33);
        assert_eq!(bh.last_usable_lba, plan.disk_sectors - 34);
        assert_eq!(bh.entries_crc, ph.entries_crc);
        assert_eq!(crc32(&gpt.backup_entries), bh.entries_crc);
        assert_eq!(gpt.backup_entries, entries);
        assert_eq!(gpt.backup_entries_offset, (plan.disk_sectors - 33) * 512);
        assert_eq!(gpt.backup_header_offset, (plan.disk_sectors - 1) * 512);
        assert_eq!(gpt.backup_entries_offset + 16384, gpt.backup_header_offset);
        // The offline header block is encoded with the payload SHA256.
        let block = encode_header_block(&header).unwrap();
        assert_eq!(gpt.header_block, block);
        assert_eq!(&gpt.header_block[..HEADER_LEN], encode_header(&header).unwrap());
        assert_eq!(gpt.payload_sha256, header.sha256);
    }

    #[test]
    fn refuses_an_image_with_a_full_partition_table() {
        let mut src = source_with_esp(2048, 133_119);
        for i in 0..128 {
            let e = make_partition_entry(&[1; 16], &[2; 16], 2048 + i as u64 * 8, 2055 + i as u64 * 8, "FULL");
            src.entries[i * 128..i * 128 + 128].copy_from_slice(&e);
        }
        let plan = plan(&src, 8 * 1024 * 1024 * 1024, 2_000_000).unwrap();
        let header = OfflineHeader { version: "18.4".to_string(), payload_len: 2_000_000, sha256: sha_of(b"x") };
        assert!(build_gpt(&src, &plan, &header).unwrap_err().contains("no free entry"));
    }

    #[test]
    fn reads_the_gpt_of_an_image_file() {
        let src = source_with_esp(2048, 133_119);
        let gpt = encode_primary_gpt(&src, 36863);
        let path = std::env::temp_dir().join(format!("haos-offline-gpt-{}.img", std::process::id()));
        let mut img = vec![0u8; 512];
        img.extend_from_slice(&gpt);
        std::fs::write(&path, &img).unwrap();
        let back = read_source_gpt(&path).unwrap();
        assert_eq!(back, src);
        // A damaged entry table is refused.
        img[512 + 512 + 32] ^= 0xff;
        std::fs::write(&path, &img).unwrap();
        assert!(read_source_gpt(&path).unwrap_err().contains("partition table"));
        let _ = std::fs::remove_file(&path);
    }
}

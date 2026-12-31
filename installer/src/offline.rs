//! Offline bundle on the installer USB stick.
//!
//! The Windows creator tool can put the Home Assistant OS image on the same
//! stick as the installer. It adds a GPT partition named `HAOSOFFLINE` after
//! the EFI system partition. The partition starts with a 512-byte block that
//! holds a 96-byte header (the rest is zeros); the raw
//! `haos_generic-x86-64-<version>.img.xz` file starts at offset 512:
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
//! When the installer boots from such a stick without `--image`, it copies
//! the payload to RAM (`/tmp`), checks the SHA256 against the header and then
//! uses the image exactly like a local `--image` file. No network is needed.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::console::Logger;
use crate::diskio;
use crate::download::{self, hex32};
use crate::gpt;
use crate::release;
use crate::sysblock;

pub const PARTITION_NAME: &str = "HAOSOFFLINE";
pub const HEADER_LEN: usize = 96;
/// The payload starts here (after the 512-byte header block).
pub const PAYLOAD_OFFSET: u64 = 512;
const MAGIC: &[u8; 8] = b"HAOSOFF1";
/// Sanity limits for the payload length (bytes).
const MIN_PAYLOAD: u64 = 1024 * 1024;
const MAX_PAYLOAD: u64 = 8 * 1024 * 1024 * 1024;
/// Extra RAM needed beside the image file (same headroom as the download path).
const RAM_HEADROOM: u64 = 256 * diskio::MIB;

/// The parsed 96-byte header of an offline partition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfflineHeader {
    pub version: String,
    pub payload_len: u64,
    pub sha256: [u8; 32],
}

/// Parses and validates the header of an offline partition.
pub fn parse_header(buf: &[u8]) -> Result<OfflineHeader, String> {
    if buf.len() < HEADER_LEN {
        return Err("the offline header is shorter than 96 bytes".to_string());
    }
    if &buf[0..8] != MAGIC {
        return Err("the offline partition has no HAOSOFF1 header".to_string());
    }
    let payload_len = u64::from_le_bytes(buf[8..16].try_into().unwrap());
    let mut sha256 = [0u8; 32];
    sha256.copy_from_slice(&buf[16..48]);
    let raw_version = &buf[48..80];
    let end = raw_version.iter().position(|&b| b == 0).unwrap_or(raw_version.len());
    let version = std::str::from_utf8(&raw_version[..end])
        .map_err(|_| "the offline header has a version that is not text".to_string())?
        .to_string();
    if !release::is_valid_version(&version) {
        return Err(format!("the offline header has an invalid version {version:?}"));
    }
    if !(MIN_PAYLOAD..=MAX_PAYLOAD).contains(&payload_len) {
        return Err(format!(
            "the offline header has an impossible payload length ({payload_len} bytes)"
        ));
    }
    if sha256.iter().all(|&b| b == 0) {
        return Err("the offline header has an empty SHA256".to_string());
    }
    Ok(OfflineHeader { version, payload_len, sha256 })
}

/// Picks the `HAOSOFFLINE` partition from a partition list.
pub fn select_partition(parts: &[gpt::Partition]) -> Option<&gpt::Partition> {
    parts
        .iter()
        .find(|p| p.name == PARTITION_NAME && p.last_lba >= p.first_lba && p.size_bytes() > HEADER_LEN as u64)
}

/// Copies the payload that follows the header in `part_dev` to `dest` and
/// checks its SHA256 against the header. The file is removed on any error.
pub fn extract_payload(part_dev: &str, header: &OfflineHeader, dest: &Path) -> Result<(), String> {
    let res = extract_payload_inner(part_dev, header, dest);
    if res.is_err() {
        let _ = std::fs::remove_file(dest);
    }
    res
}

fn extract_payload_inner(part_dev: &str, header: &OfflineHeader, dest: &Path) -> Result<(), String> {
    let mut f = File::open(part_dev).map_err(|e| format!("cannot open {part_dev}: {e}"))?;
    f.seek(SeekFrom::Start(PAYLOAD_OFFSET))
        .map_err(|e| format!("cannot seek {part_dev}: {e}"))?;
    let _ = std::fs::remove_file(dest);
    let mut out = File::create(dest).map_err(|e| format!("cannot create {}: {e}", dest.display()))?;
    let mut hasher = Sha256::new();
    let mut left = header.payload_len;
    let mut buf = vec![0u8; 256 * 1024];
    while left > 0 {
        let want = (left as usize).min(buf.len());
        let n = loop {
            match f.read(&mut buf[..want]) {
                Ok(0) => break 0,
                Ok(n) => break n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(format!("cannot read {part_dev}: {e}")),
            }
        };
        if n == 0 {
            return Err(format!(
                "the offline partition on the stick ends early: the header says {} bytes, the data ends after {}",
                header.payload_len,
                header.payload_len - left
            ));
        }
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n])
            .map_err(|e| format!("cannot write {}: {e}", dest.display()))?;
        left -= n as u64;
    }
    out.flush().map_err(|e| format!("cannot write {}: {e}", dest.display()))?;
    drop(out);
    let actual: [u8; 32] = download::finalize32(hasher);
    if actual != header.sha256 {
        return Err(format!(
            "the offline image on the stick is damaged: the header says SHA256 {}, the data is {}",
            hex32(&header.sha256),
            hex32(&actual)
        ));
    }
    Ok(())
}

/// An offline image found on the boot stick and copied to RAM.
#[derive(Debug, Clone)]
pub struct OfflineImage {
    pub version: String,
    pub path: PathBuf,
    pub sha256: [u8; 32],
}

/// Looks for a `HAOSOFFLINE` partition on the boot disk. Returns `Ok(None)`
/// when the stick carries no offline bundle; returns an error when the
/// partition exists but cannot be used, so a damaged bundle never silently
/// falls back to the network.
pub fn find_on_boot_disk(disk: &str, log: &Logger) -> Result<Option<OfflineImage>, String> {
    let disk_dev = format!("/dev/{disk}");
    let parts = match sysblock::read_gpt_partitions(&disk_dev) {
        Ok(p) => p,
        Err(e) => {
            log.info(&format!(
                "offline check: cannot read the partition table of {disk_dev} ({e}); the online path is used"
            ));
            return Ok(None);
        }
    };
    let Some(part) = select_partition(&parts) else {
        log.info("offline check: the boot stick has no HAOSOFFLINE partition; the online path is used");
        return Ok(None);
    };
    let part_name = sysblock::part_name_for(disk, part.number);
    let part_dev = format!("/dev/{part_name}");
    log.info(&format!(
        "offline partition found on the boot stick: {part_dev} ({} MiB)",
        part.size_bytes() / diskio::MIB
    ));
    let mut hf = File::open(&part_dev)
        .map_err(|e| format!("the offline partition {part_dev} cannot be opened: {e}"))?;
    let mut buf = [0u8; HEADER_LEN];
    hf.read_exact(&mut buf)
        .map_err(|e| format!("the offline partition on the stick is not valid: {e}"))?;
    drop(hf);
    let header = parse_header(&buf)
        .map_err(|e| format!("the offline partition on the stick is not valid: {e}"))?;
    if header.payload_len + PAYLOAD_OFFSET > part.size_bytes() {
        return Err(format!(
            "the offline partition on the stick is too small: the header says {} MiB, the partition has {} MiB",
            header.payload_len / diskio::MIB,
            part.size_bytes() / diskio::MIB
        ));
    }
    let free = diskio::free_memory_bytes()
        .ok_or_else(|| "cannot read MemAvailable from /proc/meminfo".to_string())?;
    let need = header.payload_len.saturating_add(RAM_HEADROOM);
    if free < need {
        return Err(format!(
            "not enough free RAM to stage the offline image from the stick: need {} MiB ({} MiB image + 256 MiB headroom), MemAvailable is {} MiB. The disk was not touched.",
            need / diskio::MIB,
            header.payload_len / diskio::MIB,
            free / diskio::MIB
        ));
    }
    let dest = PathBuf::from("/tmp").join(release::image_filename(&header.version));
    log.info(&format!(
        "offline image on the stick: Home Assistant OS {} ({} MiB); copying it to RAM ({})",
        header.version,
        header.payload_len / diskio::MIB,
        dest.display()
    ));
    extract_payload(&part_dev, &header, &dest)?;
    log.info(&format!(
        "offline image copied from the stick; sha256(.img.xz)={} matches the stick header",
        hex32(&header.sha256)
    ));
    Ok(Some(OfflineImage { version: header.version, path: dest, sha256: header.sha256 }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header_bytes(version: &str, payload_len: u64, sha: [u8; 32], magic: &[u8; 8]) -> Vec<u8> {
        let mut out = vec![0u8; HEADER_LEN];
        out[0..8].copy_from_slice(magic);
        out[8..16].copy_from_slice(&payload_len.to_le_bytes());
        out[16..48].copy_from_slice(&sha);
        out[48..48 + version.len()].copy_from_slice(version.as_bytes());
        out
    }

    /// A partition image: 96-byte header, 416 zero bytes, then the payload.
    fn partition_bytes(hdr: &[u8], payload: &[u8]) -> Vec<u8> {
        let mut disk = vec![0u8; PAYLOAD_OFFSET as usize];
        disk[..HEADER_LEN].copy_from_slice(hdr);
        disk.extend_from_slice(payload);
        disk
    }

    fn sha_of(data: &[u8]) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(data);
        download::finalize32(h)
    }

    fn temp_file(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("haos-offline-test-{}-{tag}", std::process::id()))
    }

    #[test]
    fn parses_a_valid_header() {
        let sha = sha_of(b"payload");
        let buf = header_bytes("18.4", 3_000_000, sha, MAGIC);
        let h = parse_header(&buf).unwrap();
        assert_eq!(h.version, "18.4");
        assert_eq!(h.payload_len, 3_000_000);
        assert_eq!(h.sha256, sha);
    }

    #[test]
    fn header_layout_matches_the_windows_tool() {
        // The same golden layout is asserted in windows/src/offline.rs.
        let mut expect = [0u8; HEADER_LEN];
        expect[0..8].copy_from_slice(b"HAOSOFF1");
        expect[8..16].copy_from_slice(&[0x3c, 0xe8, 0x1d, 0x20, 0, 0, 0, 0]);
        expect[16..48].fill(0xAB);
        expect[48..52].copy_from_slice(b"18.4");
        let h = parse_header(&expect).unwrap();
        assert_eq!(h.version, "18.4");
        assert_eq!(h.payload_len, 538_830_908);
        assert_eq!(h.sha256, [0xAB; 32]);
        assert_eq!(PAYLOAD_OFFSET, 512);
    }

    #[test]
    fn rejects_bad_headers() {
        let sha = sha_of(b"payload");
        assert!(parse_header(&[0u8; 95]).is_err());
        let bad_magic = header_bytes("18.4", 3_000_000, sha, b"HAOSOFF2");
        assert!(parse_header(&bad_magic).unwrap_err().contains("HAOSOFF1"));
        let bad_ver = header_bytes("18.4.rc1", 3_000_000, sha, MAGIC);
        assert!(parse_header(&bad_ver).unwrap_err().contains("invalid version"));
        let no_ver = header_bytes("", 3_000_000, sha, MAGIC);
        assert!(parse_header(&no_ver).is_err());
        let too_small = header_bytes("18.4", 100, sha, MAGIC);
        assert!(parse_header(&too_small).unwrap_err().contains("payload length"));
        let zero_sha = header_bytes("18.4", 3_000_000, [0u8; 32], MAGIC);
        assert!(parse_header(&zero_sha).unwrap_err().contains("SHA256"));
    }

    #[test]
    fn picks_the_offline_partition_by_name() {
        let part = |number: u32, name: &str, first: u64, last: u64| gpt::Partition {
            number,
            name: name.to_string(),
            type_guid: String::new(),
            unique_guid: String::new(),
            first_lba: first,
            last_lba: last,
        };
        let parts = vec![
            part(1, "HAOSINSTALL", 2048, 133_119),
            part(2, "HAOSOFFLINE", 133_120, 133_120 + 2048 - 1),
        ];
        let found = select_partition(&parts).unwrap();
        assert_eq!(found.number, 2);
        assert_eq!(found.name, "HAOSOFFLINE");
        let esp_only = vec![part(1, "HAOSINSTALL", 2048, 133_119)];
        assert!(select_partition(&esp_only).is_none());
    }

    #[test]
    fn extracts_and_verifies_the_payload() {
        let payload: Vec<u8> = (0..1_300_000u32).map(|i| (i % 251) as u8).collect();
        let sha = sha_of(&payload);
        let hdr = header_bytes("18.4", payload.len() as u64, sha, MAGIC);
        let part = temp_file("part-ok");
        std::fs::write(&part, partition_bytes(&hdr, &payload)).unwrap();
        let header = parse_header(&hdr).unwrap();
        let dest = temp_file("out-ok");
        extract_payload(part.to_str().unwrap(), &header, &dest).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), payload);
        let _ = std::fs::remove_file(&part);
        let _ = std::fs::remove_file(&dest);
    }

    #[test]
    fn rejects_a_damaged_payload_and_removes_the_output() {
        let payload = vec![7u8; 1_200_000];
        let hdr = header_bytes("18.4", payload.len() as u64, sha_of(&payload), MAGIC);
        let part = temp_file("part-bad");
        let mut disk = partition_bytes(&hdr, &payload);
        disk[PAYLOAD_OFFSET as usize + 1234] ^= 0xff;
        std::fs::write(&part, &disk).unwrap();
        let header = parse_header(&hdr).unwrap();
        let dest = temp_file("out-bad");
        let err = extract_payload(part.to_str().unwrap(), &header, &dest).unwrap_err();
        assert!(err.contains("damaged"), "{err}");
        assert!(!dest.exists());
        let _ = std::fs::remove_file(&part);
    }

    #[test]
    fn rejects_a_short_partition() {
        let payload = vec![1u8; 1_200_000];
        let hdr = header_bytes("18.4", payload.len() as u64, sha_of(&payload), MAGIC);
        let part = temp_file("part-short");
        std::fs::write(&part, partition_bytes(&hdr, &payload[..1000])).unwrap();
        let header = parse_header(&hdr).unwrap();
        let dest = temp_file("out-short");
        let err = extract_payload(part.to_str().unwrap(), &header, &dest).unwrap_err();
        assert!(err.contains("ends early"), "{err}");
        assert!(!dest.exists());
        let _ = std::fs::remove_file(&part);
    }
}

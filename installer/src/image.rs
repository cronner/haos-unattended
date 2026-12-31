//! Image handling: filename classification, pre-write verification, bounded
//! streaming write with on-the-fly SHA256, and read-back hashing.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::mpsc::sync_channel;
use std::time::Instant;

use sha2::{Digest, Sha256};
use xz2::read::XzDecoder;

use crate::console::Logger;
use crate::diskio::MIB;
use crate::download::{file_sha256, finalize32, hex32};
use crate::gpt::{self, Partition};
use crate::release;

/// First MiB of the decompressed image: GPT header + entry array.
const HEAD_LEN: usize = 1024 * 1024;
/// Buffer size for the streaming write pipeline (2 MiB, within the 1-4 MiB
/// range). Three buffers may be in flight at most (bounded memory).
const STREAM_CHUNK: usize = 2 * MIB as usize;
const STREAM_QUEUE: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageInfo {
    /// SHA256 of the decompressed disk image.
    pub image_sha256: [u8; 32],
    /// Size of the decompressed disk image in bytes.
    pub image_size: u64,
    /// SHA256 of the `.img.xz` file as delivered.
    pub xz_sha256: [u8; 32],
    /// Size of the `.img.xz` file.
    pub xz_size: u64,
    /// Partitions found in the image's primary GPT.
    pub partitions: Vec<Partition>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WriteStats {
    pub bytes_written: u64,
    pub sha256: [u8; 32],
    pub seconds: f64,
}

/// Checks the file name of a local image. Only a `haos_generic-x86-64-
/// <version>.img.xz` file may be written: an image for another board would
/// produce a disk that boots nothing, and that must fail before any erase.
/// Returns the version.
pub fn verify_image_name(path: &Path) -> Result<String, String> {
    // A path that ends in a separator names a directory, not an image file.
    // `file_name()` drops the trailing separator, so check it explicitly.
    let raw = path.as_os_str().to_string_lossy();
    if raw.ends_with('/') || (cfg!(windows) && raw.ends_with('\\')) {
        return Err(format!("{raw}: not a file name"));
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| format!("{}: not a file name", path.display()))?;
    let lower = name.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("haos_")
        .ok_or_else(|| format!("image name {name:?} must start with \"haos_\""))?;
    let stem = rest
        .strip_suffix(".img.xz")
        .ok_or_else(|| format!("image name {name:?} must end with \".img.xz\""))?;
    // The board name itself contains dashes, so try every '-' as the board /
    // version separator. Upstream writes generic-x86-64; a renamed file may
    // say generic-x86_64 (same board).
    for (i, _) in stem.char_indices().filter(|(_, c)| *c == '-') {
        let board = &stem[..i];
        let version = &stem[i + 1..];
        if release::is_valid_version(version) && board.replace('_', "-") == release::HAOS_BOARD {
            let orig_version = name[name.len() - ".img.xz".len() - version.len()..name.len() - ".img.xz".len()].to_string();
            return Ok(orig_version);
        }
    }
    Err(format!(
        "image name {name:?} is not a haos_{}-<version>.img.xz image",
        release::HAOS_BOARD
    ))
}

/// Fully decodes the `.img.xz` before anything is written: validates the xz
/// stream checksums, computes both SHA256 values, and reads the GPT from the
/// decompressed image to confirm it is a Home Assistant OS disk image.
pub fn inspect_xz(path: &Path, log: &Logger) -> Result<ImageInfo, String> {
    let (xz_size, xz_sha256) =
        file_sha256(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if xz_size == 0 {
        return Err(format!("image {} is empty", path.display()));
    }
    let file = File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let mut dec = XzDecoder::new(BufReader::with_capacity(MIB as usize, file));
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; MIB as usize];
    let mut head: Vec<u8> = Vec::with_capacity(HEAD_LEN);
    let mut image_size = 0u64;
    let mut last_report = Instant::now();
    let started = Instant::now();
    log.info(&format!(
        "verifying image before writing: {} ({} MiB compressed); decoding xz stream and checking its checksums...",
        path.display(),
        xz_size / MIB
    ));
    loop {
        let n = dec.read(&mut buf).map_err(|e| {
            format!(
                "xz integrity check FAILED for {}: {e}; the image is corrupt or incomplete",
                path.display()
            )
        })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        image_size += n as u64;
        if head.len() < HEAD_LEN {
            let take = (HEAD_LEN - head.len()).min(n);
            head.extend_from_slice(&buf[..take]);
        }
        if last_report.elapsed().as_secs() >= 5 {
            last_report = Instant::now();
            log.info(&format!(
                "verifying image: decoded {} MiB so far...",
                image_size / MIB
            ));
        }
    }
    if image_size < HEAD_LEN as u64 {
        return Err(format!(
            "decompressed image is only {image_size} bytes; not a disk image"
        ));
    }
    let image_sha256 = finalize32(hasher);
    let gpt = gpt::parse_primary_gpt(&head)
        .map_err(|e| format!("image does not contain a valid GPT partition table: {e}"))?;
    if !gpt::is_haos_image(&gpt.partitions) {
        return Err(format!(
            "image is not Home Assistant OS (hassos-boot/hassos-data partitions missing; found: {})",
            gpt::partition_names(&gpt.partitions)
        ));
    }
    log.info(&format!(
        "image verified: {} MiB raw in {:.1} s, xz checksums OK; sha256(xz)={} sha256(raw)={}",
        image_size / MIB,
        started.elapsed().as_secs_f64(),
        hex32(&xz_sha256),
        hex32(&image_sha256)
    ));
    log.info(&format!(
        "image partition layout ({} partitions): {}",
        gpt.partitions.len(),
        gpt.partitions
            .iter()
            .map(|p| format!("#{} {} ({:.2} GB)", p.number, p.name, p.size_bytes() as f64 / 1e9))
            .collect::<Vec<_>>()
            .join(", ")
    ));
    Ok(ImageInfo {
        image_sha256,
        image_size,
        xz_sha256,
        xz_size,
        partitions: gpt.partitions,
    })
}

/// Streams the `.img.xz` through a bounded pipeline (decompressor thread ->
/// 3-slot channel of 2 MiB buffers -> writer) onto `target`, computes the
/// SHA256 of the decompressed stream, compares it with the pre-write hash,
/// and fsyncs the target.
pub fn stream_write(
    image_path: &Path,
    target: &mut File,
    expected_sha: &[u8; 32],
    expected_size: u64,
    log: &Logger,
) -> Result<WriteStats, String> {
    let (tx, rx) = sync_channel::<Result<Vec<u8>, String>>(STREAM_QUEUE);
    let path = image_path.to_path_buf();
    let producer = std::thread::spawn(move || {
        let file = match File::open(&path) {
            Ok(f) => f,
            Err(e) => {
                let _ = tx.send(Err(format!("cannot open {}: {e}", path.display())));
                return;
            }
        };
        let mut dec = XzDecoder::new(BufReader::with_capacity(256 * 1024, file));
        loop {
            let mut buf = vec![0u8; STREAM_CHUNK];
            let mut n = 0usize;
            let mut eof = false;
            let mut failed = false;
            while n < STREAM_CHUNK {
                match dec.read(&mut buf[n..]) {
                    Ok(0) => {
                        eof = true;
                        break;
                    }
                    Ok(k) => n += k,
                    Err(e) => {
                        let _ = tx.send(Err(format!("xz decompression failed during write: {e}")));
                        failed = true;
                        eof = true;
                        break;
                    }
                }
            }
            if failed {
                break;
            }
            if n > 0 {
                buf.truncate(n);
                if tx.send(Ok(buf)).is_err() {
                    break; // writer stopped (write error)
                }
            }
            if eof {
                break;
            }
        }
    });

    let started = Instant::now();
    let mut hasher = Sha256::new();
    let mut written = 0u64;
    let mut last_report = Instant::now();
    let mut result: Result<(), String> = Ok(());
    while let Ok(item) = rx.recv() {
        match item {
            Ok(chunk) => {
                if let Err(e) = target.write_all(&chunk) {
                    result = Err(format!(
                        "write to target failed after {} MiB: {e}",
                        written / MIB
                    ));
                    break;
                }
                hasher.update(&chunk);
                written += chunk.len() as u64;
                if last_report.elapsed().as_secs() >= 3 {
                    last_report = Instant::now();
                    log.info(&format!(
                        "writing: {} / {} MiB ({}%)",
                        written / MIB,
                        expected_size / MIB,
                        (written.min(expected_size) * 100) / expected_size.max(1)
                    ));
                }
            }
            Err(e) => {
                result = Err(e);
                break;
            }
        }
    }
    drop(rx);
    let joined = producer.join();
    if result.is_ok() && joined.is_err() {
        result = Err("decompressor thread panicked".to_string());
    }
    result?;

    let sha256 = finalize32(hasher);
    if written != expected_size {
        return Err(format!(
            "decompressed stream size mismatch: wrote {written} bytes, expected {expected_size}"
        ));
    }
    if sha256 != *expected_sha {
        return Err(format!(
            "decompressed stream SHA256 mismatch during write: wrote {} but the verified image is {}",
            hex32(&sha256),
            hex32(expected_sha)
        ));
    }
    target
        .sync_all()
        .map_err(|e| format!("fsync of the target failed: {e}"))?;
    Ok(WriteStats {
        bytes_written: written,
        sha256,
        seconds: started.elapsed().as_secs_f64(),
    })
}

/// Reads `size` bytes from the start of the target and returns their SHA256.
pub fn read_back_hash(target: &mut File, size: u64, log: &Logger) -> Result<[u8; 32], String> {
    target
        .seek(SeekFrom::Start(0))
        .map_err(|e| format!("seek on target: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; STREAM_CHUNK];
    let mut done = 0u64;
    let mut last_report = Instant::now();
    let mut reader = BufReader::with_capacity(MIB as usize, target);
    while done < size {
        let want = ((size - done) as usize).min(buf.len());
        let n = reader
            .read(&mut buf[..want])
            .map_err(|e| format!("read-back failed after {done} bytes: {e}"))?;
        if n == 0 {
            return Err(format!(
                "read-back hit the end of the target after {done} of {size} bytes"
            ));
        }
        hasher.update(&buf[..n]);
        done += n as u64;
        if last_report.elapsed().as_secs() >= 5 {
            last_report = Instant::now();
            log.info(&format!(
                "read-back: {} / {} MiB ({}%)",
                done / MIB,
                size / MIB,
                (done * 100) / size.max(1)
            ));
        }
    }
    Ok(finalize32(hasher))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpt::build_test_gpt;
    use xz2::write::XzEncoder;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir()
            .join(format!("haos-image-test-{}", std::process::id()))
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn classifies_image_names() {
        assert_eq!(
            verify_image_name(Path::new("/x/haos_generic-x86-64-18.4.img.xz")).unwrap(),
            "18.4"
        );
        assert_eq!(
            verify_image_name(Path::new("haos_generic-x86_64-18.4.1.img.xz")).unwrap(),
            "18.4.1"
        );
        assert_eq!(
            verify_image_name(Path::new("HAOS_GENERIC-X86-64-18.4.IMG.XZ")).unwrap(),
            "18.4"
        );
        assert!(verify_image_name(Path::new("haos_rpi4-64-18.4.img.xz")).is_err());
        assert!(verify_image_name(Path::new("haos_generic-aarch64-18.4.img.xz")).is_err());
        assert!(verify_image_name(Path::new("haos_generic-x86-64-18.4.rc1.img.xz")).is_err());
        assert!(verify_image_name(Path::new("haos_generic-x86-64-18.4.img")).is_err());
        assert!(verify_image_name(Path::new("haos_generic-x86-64.img.xz")).is_err());
        assert!(verify_image_name(Path::new("random.img.xz")).is_err());
        assert!(verify_image_name(Path::new("haos_generic-x86-64-18.4-beta.img.xz")).is_err());
        assert!(verify_image_name(Path::new("haos_generic-x86-64-18.4.img.xz/")).is_err());
    }

    fn write_xz(path: &Path, raw: &[u8]) {
        let f = File::create(path).unwrap();
        let mut enc = XzEncoder::new(f, 1);
        enc.write_all(raw).unwrap();
        enc.finish().unwrap();
    }

    #[test]
    fn inspects_rejects_and_streams_a_test_image() {
        let dir = temp_dir("inspect");
        let raw = build_test_gpt(&[(2048, 4095, "hassos-boot"), (4096, 6000, "hassos-data")]);
        // build_test_gpt returns 1 MiB; make the "disk image" 3 MiB with a tail.
        let mut image = raw.clone();
        image.extend((0..2 * 1024 * 1024u32).map(|i| (i % 253) as u8));
        let xz_path = dir.join("haos_generic-x86-64-99.0.img.xz");
        write_xz(&xz_path, &image);

        let log = Logger::new(None);
        let info = inspect_xz(&xz_path, &log).unwrap();
        assert_eq!(info.image_size, image.len() as u64);
        assert_eq!(info.partitions.len(), 2);
        assert_eq!(info.partitions[0].name, "hassos-boot");
        let mut h = Sha256::new();
        h.update(&image);
        assert_eq!(info.image_sha256, finalize32(h));

        // Stream-write into a regular file that stands in for a disk.
        let target_path = dir.join("target.bin");
        let mut target = File::options().read(true).write(true).create(true).truncate(true).open(&target_path).unwrap();
        let stats = stream_write(&xz_path, &mut target, &info.image_sha256, info.image_size, &log).unwrap();
        assert_eq!(stats.bytes_written, image.len() as u64);
        assert_eq!(stats.sha256, info.image_sha256);
        assert_eq!(std::fs::read(&target_path).unwrap(), image);
        let back = read_back_hash(&mut target, info.image_size, &log).unwrap();
        assert_eq!(back, info.image_sha256);

        // A wrong expected hash must be detected before fsync matters.
        let mut bad = [0u8; 32];
        let mut target2 = File::options().read(true).write(true).create(true).truncate(true).open(dir.join("target2.bin")).unwrap();
        let err = stream_write(&xz_path, &mut target2, &bad, info.image_size, &log).unwrap_err();
        assert!(err.contains("SHA256 mismatch"), "{err}");
        bad[0] = 1;
        let err = stream_write(&xz_path, &mut target2, &bad, info.image_size + 1, &log).unwrap_err();
        assert!(err.contains("size mismatch"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupted_and_truncated_xz_are_rejected() {
        let dir = temp_dir("corrupt");
        let raw = build_test_gpt(&[(2048, 4095, "hassos-boot"), (4096, 6000, "hassos-data")]);
        let good = dir.join("good.img.xz");
        write_xz(&good, &raw);

        // Flip one byte near the end: the xz checksum must fail.
        let mut bytes = std::fs::read(&good).unwrap();
        let n = bytes.len();
        bytes[n - 20] ^= 0xFF;
        let bad = dir.join("bad.img.xz");
        std::fs::write(&bad, &bytes).unwrap();
        let log = Logger::new(None);
        assert!(inspect_xz(&bad, &log).is_err());

        // Truncate: must fail too.
        let bytes = std::fs::read(&good).unwrap();
        let trunc = dir.join("trunc.img.xz");
        std::fs::write(&trunc, &bytes[..bytes.len() / 2]).unwrap();
        assert!(inspect_xz(&trunc, &log).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_valid_xz_that_is_not_a_haos_image() {
        let dir = temp_dir("not-haos");
        let mut raw = vec![0u8; 2 * 1024 * 1024];
        // Valid GPT but unrelated partition names.
        let gpt = build_test_gpt(&[(2048, 4095, "EFI System"), (4096, 6000, "root")]);
        raw[..gpt.len()].copy_from_slice(&gpt);
        let p = dir.join("other.img.xz");
        write_xz(&p, &raw);
        let log = Logger::new(None);
        let err = inspect_xz(&p, &log).unwrap_err();
        assert!(err.contains("not Home Assistant OS"), "{err}");

        // Valid xz but zeroes (no GPT at all).
        let p2 = dir.join("zeros.img.xz");
        write_xz(&p2, &vec![0u8; 2 * 1024 * 1024]);
        assert!(inspect_xz(&p2, &log).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

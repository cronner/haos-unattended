//! Streaming write of the installer image to a raw disk, with read-back
//! verification.
//!
//! The image is written in 4 MiB chunks and hashed while it is written. The
//! last chunk is padded with zeros to a 4 KiB boundary so the write is valid
//! for any sector size. After a flush the first `image_size` bytes are read
//! back through an unbuffered handle (the Windows cache is bypassed, so the
//! data really comes from the stick) and hashed again. A mismatch fails the
//! write with a clear message.

use sha2::{Digest, Sha256};
use std::alloc::Layout;
use std::io::Read;
use std::path::PathBuf;

use crate::util::sha256_hex;

pub const WRITE_CHUNK: usize = 4 * 1024 * 1024;
pub const READ_CHUNK: usize = 4 * 1024 * 1024;
/// Alignment for unbuffered reads and for the padded end of the write.
pub const SECTOR_ALIGN: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Writing,
    Verifying,
    OfflineWriting,
    OfflineVerifying,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub stage: Stage,
    pub done: u64,
    pub total: u64,
}

/// A 4 KiB aligned buffer, required by FILE_FLAG_NO_BUFFERING.
pub struct AlignedBuf {
    ptr: *mut u8,
    len: usize,
}

unsafe impl Send for AlignedBuf {}

impl AlignedBuf {
    pub fn new(len: usize) -> AlignedBuf {
        let layout = Layout::from_size_align(len, SECTOR_ALIGN).expect("valid buffer layout");
        let ptr = unsafe { std::alloc::alloc_zeroed(layout) };
        if ptr.is_null() {
            std::alloc::handle_alloc_error(layout);
        }
        AlignedBuf { ptr, len }
    }
}

impl std::ops::Deref for AlignedBuf {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
}

impl std::ops::DerefMut for AlignedBuf {
    fn deref_mut(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) }
    }
}

impl Drop for AlignedBuf {
    fn drop(&mut self) {
        unsafe {
            let layout = Layout::from_size_align(self.len, SECTOR_ALIGN).expect("valid layout");
            std::alloc::dealloc(self.ptr, layout);
        }
    }
}

/// Where the bytes go. `PhysicalDisk` writes a raw USB disk; `MemTarget` and
/// `FileTarget` use the same code path without touching a real disk.
pub trait Target {
    fn write_chunk(&mut self, data: &[u8]) -> Result<(), String>;
    /// Flush the data to the medium and close the write handle.
    fn finish_write(&mut self) -> Result<(), String>;
    /// Open the medium for unbuffered reading from offset 0.
    fn begin_read(&mut self) -> Result<(), String>;
    /// One read call; returns the number of bytes read.
    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize, String>;
}

fn read_image_exact(image: &mut dyn Read, buf: &mut [u8]) -> std::io::Result<()> {
    let mut filled = 0;
    while filled < buf.len() {
        match image.read(&mut buf[filled..]) {
            Ok(0) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "the image file ended before its reported size",
                ))
            }
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Writes `image_size` bytes of `image` to `target`, then reads them back and
/// compares SHA256. Returns the SHA256 of the image (and of the read-back).
pub fn flash(
    image: &mut dyn Read,
    image_size: u64,
    target: &mut dyn Target,
    progress: &mut dyn FnMut(Progress),
) -> Result<[u8; 32], String> {
    if image_size == 0 {
        return Err("The image file is empty.".to_string());
    }
    let mut buf = AlignedBuf::new(WRITE_CHUNK.max(READ_CHUNK));

    // --- write ---
    let mut hasher = Sha256::new();
    let mut done: u64 = 0;
    progress(Progress { stage: Stage::Writing, done: 0, total: image_size });
    while done < image_size {
        let want = ((image_size - done) as usize).min(WRITE_CHUNK);
        read_image_exact(image, &mut buf[..want])
            .map_err(|e| format!("cannot read the image: {e}"))?;
        hasher.update(&buf[..want]);
        let padded = want.next_multiple_of(SECTOR_ALIGN);
        if padded > want {
            buf[want..padded].fill(0);
        }
        target.write_chunk(&buf[..padded])?;
        done += want as u64;
        progress(Progress { stage: Stage::Writing, done, total: image_size });
    }
    let expected: [u8; 32] = hasher.finalize().into();
    target.finish_write()?;

    // --- read back and verify ---
    target.begin_read()?;
    progress(Progress { stage: Stage::Verifying, done: 0, total: image_size });
    let mut vhasher = Sha256::new();
    let mut checked: u64 = 0;
    while checked < image_size {
        let remaining = (image_size - checked) as usize;
        let want = remaining.min(READ_CHUNK).next_multiple_of(SECTOR_ALIGN);
        let got = target.read_chunk(&mut buf[..want])?;
        if got < remaining.min(want) {
            return Err(format!(
                "Read-back verification failed: the drive returned {} of {} bytes at {}.",
                got,
                want,
                crate::util::format_mib(checked)
            ));
        }
        let useful = remaining.min(got);
        vhasher.update(&buf[..useful]);
        checked += useful as u64;
        progress(Progress { stage: Stage::Verifying, done: checked, total: image_size });
    }
    let actual: [u8; 32] = vhasher.finalize().into();
    if actual != expected {
        return Err(format!(
            "Read-back verification failed: the stick returned different data than was written (wrote {}, read back {}). The stick may be faulty. Try another one.",
            sha256_hex(&expected),
            sha256_hex(&actual)
        ));
    }
    progress(Progress { stage: Stage::Done, done: image_size, total: image_size });
    Ok(expected)
}

/// Raw random-access disk access for the offline partition write. The real
/// stick is `PhysicalDisk`; tests use a temporary file (`FileDisk`).
pub trait RawDisk {
    /// Writes `data` at a byte offset and leaves the medium at the end of it.
    fn write_at(&mut self, offset: u64, data: &[u8]) -> Result<(), String>;
    /// Flushes all written data to the medium.
    fn flush(&mut self) -> Result<(), String>;
    /// Buffered read of small structures (GPT headers and entries).
    fn read_exact_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), String>;
    /// Unbuffered read of the payload; offset and `buf.len()` must be 4 KiB aligned.
    fn read_aligned_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), String>;
}

#[cfg(windows)]
fn read_full(handle: &crate::syswin::WinHandle, buf: &mut [u8]) -> std::io::Result<()> {
    let mut got = 0;
    while got < buf.len() {
        let n = handle.read_some(&mut buf[got..])?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "the device returned fewer bytes than expected",
            ));
        }
        got += n;
    }
    Ok(())
}

/// Writes the new GPT (primary and backup), the 96-byte offline header and the
/// Home Assistant OS payload to the stick, then reads everything back and
/// checks it. The payload is read back through an unbuffered handle and hashed
/// together with the header; the result is the SHA256 of header + payload.
pub fn write_offline(
    disk: &mut dyn RawDisk,
    gpt: &crate::offline::GptBytes,
    plan: &crate::offline::OfflinePlan,
    payload: &mut dyn Read,
    progress: &mut dyn FnMut(Progress),
) -> Result<[u8; 32], String> {
    use crate::offline::{crc32, find_partition_entry, parse_gpt_header, PART_NAME, PAYLOAD_OFFSET, SECTOR};
    let total = plan.total_blob;
    if gpt.header_block.len() != PAYLOAD_OFFSET || gpt.primary.len() < 512 || plan.payload_len == 0 {
        return Err("Internal error: incomplete offline plan.".to_string());
    }
    progress(Progress { stage: Stage::OfflineWriting, done: 0, total });

    // --- partition tables: every write starts and ends on a sector boundary ---
    // Primary GPT: keep the existing protective MBR sector, then the new
    // header (LBA 1) and entry array (LBA 2..), padded to a 4 KiB boundary.
    let mut mbr = [0u8; 512];
    disk.read_exact_at(0, &mut mbr)?;
    let prim_len = (512 + gpt.primary.len()).next_multiple_of(SECTOR_ALIGN);
    let mut prim = vec![0u8; prim_len];
    prim[..512].copy_from_slice(&mbr);
    prim[512..512 + gpt.primary.len()].copy_from_slice(&gpt.primary);
    disk.write_at(0, &prim)?;
    // Backup GPT: entry array followed directly by the backup header (33 sectors).
    let mut backup = Vec::with_capacity(gpt.backup_entries.len() + 512);
    backup.extend_from_slice(&gpt.backup_entries);
    backup.extend_from_slice(&gpt.backup_header);
    if backup.len() % SECTOR as usize != 0 || gpt.backup_entries_offset % SECTOR != 0 {
        return Err("Internal error: the backup partition table is not sector aligned.".to_string());
    }
    disk.write_at(gpt.backup_entries_offset, &backup)?;

    // --- header block + payload in 4 MiB chunks, hashed while written ---
    // The first chunk carries the 512-byte header block, so the payload starts
    // at a sector boundary; every chunk is zero-padded to a 4 KiB boundary.
    let mut buf = AlignedBuf::new(WRITE_CHUNK);
    let mut payload_hasher = Sha256::new();
    let mut blob_hasher = Sha256::new();
    blob_hasher.update(gpt.header_block);
    let mut write_pos = plan.part_offset;
    let first_want = (plan.payload_len as usize).min(WRITE_CHUNK - PAYLOAD_OFFSET);
    buf[..PAYLOAD_OFFSET].copy_from_slice(&gpt.header_block);
    read_image_exact(payload, &mut buf[PAYLOAD_OFFSET..PAYLOAD_OFFSET + first_want])
        .map_err(|e| format!("cannot read the Home Assistant OS image: {e}"))?;
    payload_hasher.update(&buf[PAYLOAD_OFFSET..PAYLOAD_OFFSET + first_want]);
    blob_hasher.update(&buf[PAYLOAD_OFFSET..PAYLOAD_OFFSET + first_want]);
    let used = PAYLOAD_OFFSET + first_want;
    let padded = used.next_multiple_of(SECTOR_ALIGN);
    if padded > used {
        buf[used..padded].fill(0);
    }
    disk.write_at(write_pos, &buf[..padded])?;
    write_pos += padded as u64;
    let mut payload_done = first_want as u64;
    progress(Progress {
        stage: Stage::OfflineWriting,
        done: PAYLOAD_OFFSET as u64 + payload_done,
        total,
    });
    while payload_done < plan.payload_len {
        let want = ((plan.payload_len - payload_done) as usize).min(WRITE_CHUNK);
        read_image_exact(payload, &mut buf[..want])
            .map_err(|e| format!("cannot read the Home Assistant OS image: {e}"))?;
        payload_hasher.update(&buf[..want]);
        blob_hasher.update(&buf[..want]);
        let padded = want.next_multiple_of(SECTOR_ALIGN);
        if padded > want {
            buf[want..padded].fill(0);
        }
        disk.write_at(write_pos, &buf[..padded])?;
        write_pos += padded as u64;
        payload_done += want as u64;
        progress(Progress {
            stage: Stage::OfflineWriting,
            done: PAYLOAD_OFFSET as u64 + payload_done,
            total,
        });
    }
    let payload_sha: [u8; 32] = payload_hasher.finalize().into();
    if payload_sha != gpt.payload_sha256 {
        return Err(format!(
            "The Home Assistant OS image does not match its SHA256 (expected {}, got {}). Download it again.",
            sha256_hex(&gpt.payload_sha256),
            sha256_hex(&payload_sha)
        ));
    }
    let expected: [u8; 32] = blob_hasher.finalize().into();
    disk.flush()?;

    // --- read back and verify the partition tables ---
    progress(Progress { stage: Stage::OfflineVerifying, done: 0, total });
    let mut prim = vec![0u8; gpt.primary.len()];
    disk.read_exact_at(512, &mut prim)?;
    if prim != gpt.primary {
        return Err("Read-back verification of the partition table failed: the stick returned different GPT data than was written.".to_string());
    }
    let ph = parse_gpt_header(&prim[..512])
        .map_err(|e| format!("Read-back verification of the partition table failed: {e}"))?;
    let entries = &prim[512..];
    if ph.current_lba != 1
        || ph.backup_lba != plan.disk_sectors - 1
        || ph.last_usable_lba != plan.disk_sectors - 34
        || crc32(entries) != ph.entries_crc
        || find_partition_entry(entries, ph.entry_count, ph.entry_size, PART_NAME)
            != Some((plan.first_lba, plan.last_lba))
    {
        return Err("Read-back verification of the partition table failed: the offline partition entry is not correct.".to_string());
    }
    let mut bh = [0u8; 512];
    disk.read_exact_at(gpt.backup_header_offset, &mut bh)?;
    let mut be = vec![0u8; gpt.backup_entries.len()];
    disk.read_exact_at(gpt.backup_entries_offset, &mut be)?;
    if bh != gpt.backup_header || be != gpt.backup_entries {
        return Err("Read-back verification of the backup partition table failed: the stick returned different data than was written.".to_string());
    }
    let bf = parse_gpt_header(&bh)
        .map_err(|e| format!("Read-back verification of the backup partition table failed: {e}"))?;
    if bf.current_lba != plan.disk_sectors - 1
        || bf.backup_lba != 1
        || bf.entry_lba != plan.disk_sectors - 33
        || crc32(&be) != bf.entries_crc
    {
        return Err("Read-back verification of the backup partition table failed: the backup header is not correct.".to_string());
    }

    // --- read back the header + payload through the unbuffered handle ---
    let mut vbuf = AlignedBuf::new(READ_CHUNK.max(SECTOR_ALIGN));
    let mut vhasher = Sha256::new();
    let mut checked: u64 = 0;
    while checked < total {
        let remaining = (total - checked) as usize;
        let want = remaining.min(READ_CHUNK).next_multiple_of(SECTOR_ALIGN);
        disk.read_aligned_at(plan.part_offset + checked, &mut vbuf[..want])?;
        let useful = remaining.min(want);
        vhasher.update(&vbuf[..useful]);
        checked += useful as u64;
        progress(Progress { stage: Stage::OfflineVerifying, done: checked, total });
    }
    let actual: [u8; 32] = vhasher.finalize().into();
    if actual != expected {
        return Err(format!(
            "Read-back verification of the offline image failed: the stick returned different data than was written (wrote {}, read back {}). The stick may be faulty. Try another one.",
            sha256_hex(&expected),
            sha256_hex(&actual)
        ));
    }
    progress(Progress { stage: Stage::Done, done: total, total });
    Ok(actual)
}

/// A regular file that behaves like a target. Used by `--self-test` to run
/// the complete write + verify path without touching a disk.
#[cfg(windows)]
pub struct FileTarget {
    path: PathBuf,
    write: Option<crate::syswin::WinHandle>,
    read: Option<crate::syswin::WinHandle>,
}

#[cfg(windows)]
impl FileTarget {
    pub fn create(path: PathBuf) -> Result<Self, String> {
        let s = path.to_string_lossy().to_string();
        let h = crate::syswin::WinHandle::create_always(&s)
            .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
        Ok(FileTarget { path, write: Some(h), read: None })
    }
}

#[cfg(windows)]
impl Target for FileTarget {
    fn write_chunk(&mut self, data: &[u8]) -> Result<(), String> {
        let h = self.write.as_ref().ok_or("internal error: no write handle")?;
        h.write_all(data).map_err(|e| format!("write failed: {e}"))
    }
    fn finish_write(&mut self) -> Result<(), String> {
        let h = self.write.take().ok_or("internal error: no write handle")?;
        h.flush().map_err(|e| format!("flush failed: {e}"))?;
        Ok(())
    }
    fn begin_read(&mut self) -> Result<(), String> {
        let s = self.path.to_string_lossy().to_string();
        let h = crate::syswin::WinHandle::open_unbuffered_read(&s)
            .map_err(|e| format!("cannot reopen the file for reading: {e}"))?;
        self.read = Some(h);
        Ok(())
    }
    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize, String> {
        let h = self.read.as_ref().ok_or("internal error: no read handle")?;
        h.read_some(buf).map_err(|e| format!("read failed: {e}"))
    }
}

/// A raw physical disk with all its mounted volumes locked and dismounted.
#[cfg(windows)]
pub struct PhysicalDisk {
    path: String,
    _locks: Vec<crate::syswin::WinHandle>,
    write: Option<crate::syswin::WinHandle>,
    read: Option<crate::syswin::WinHandle>,
}

#[cfg(windows)]
impl PhysicalDisk {
    /// Locks every volume on the disk and opens the disk for writing.
    pub fn open(drive: &crate::drives::DriveInfo, image_size: u64) -> Result<Self, String> {
        use crate::syswin::*;

        if image_size > drive.size_bytes {
            return Err(format!(
                "The image ({} bytes) is larger than the USB stick ({}).",
                image_size,
                crate::util::format_bytes(drive.size_bytes)
            ));
        }

        let mut locks = Vec::new();
        for volume in drive.volume_paths() {
            let handle = WinHandle::open_update(&volume)
                .map_err(|e| format!("Cannot open {volume}: {e}. Close programs that use the stick and try again."))?;
            // The volume may be busy for a moment after a program closes.
            let mut locked = false;
            let mut last_err = None;
            for attempt in 0..10 {
                match handle.ioctl(FSCTL_LOCK_VOLUME, None, &mut []) {
                    Ok(_) => {
                        locked = true;
                        break;
                    }
                    Err(e) => {
                        last_err = Some(e);
                        if attempt < 9 {
                            std::thread::sleep(std::time::Duration::from_millis(150));
                        }
                    }
                }
            }
            if !locked {
                let e = last_err.unwrap_or_else(|| std::io::Error::other("volume is busy"));
                return Err(format!(
                    "Could not lock {volume}: {e}. Close File Explorer and any program that uses the stick, then try again."
                ));
            }
            handle
                .ioctl(FSCTL_DISMOUNT_VOLUME, None, &mut [])
                .map_err(|e| format!("Could not dismount {volume}: {e}"))?;
            locks.push(handle);
        }

        let path = drive.device_path();
        let write = WinHandle::open_update(&path).map_err(|e| {
            format!(
                "Cannot open {} for writing: {e}. Writing to a USB stick needs administrator rights.",
                drive.device_path()
            )
        })?;
        write.seek_start(0).map_err(|e| format!("cannot seek the disk: {e}"))?;
        Ok(PhysicalDisk { path, _locks: locks, write: Some(write), read: None })
    }

    /// Opens a new write handle on the same locked disk, after `flash` closed
    /// the first one. The volume locks stay held, so the offline partition can
    /// be written in the same session without touching volume letters again.
    pub fn reopen_write(&mut self) -> Result<(), String> {
        let h = crate::syswin::WinHandle::open_update(&self.path)
            .map_err(|e| format!("Cannot open {} for writing: {e}", self.path))?;
        h.seek_start(0).map_err(|e| format!("cannot seek the disk: {e}"))?;
        self.write = Some(h);
        Ok(())
    }
}

#[cfg(windows)]
impl Target for PhysicalDisk {
    fn write_chunk(&mut self, data: &[u8]) -> Result<(), String> {
        let h = self.write.as_ref().ok_or("internal error: no write handle")?;
        h.write_all(data).map_err(|e| format!("write to the USB stick failed: {e}"))
    }
    fn finish_write(&mut self) -> Result<(), String> {
        let h = self.write.take().ok_or("internal error: no write handle")?;
        h.flush().map_err(|e| format!("flushing the USB stick failed: {e}"))?;
        Ok(())
    }
    fn begin_read(&mut self) -> Result<(), String> {
        let h = crate::syswin::WinHandle::open_unbuffered_read(&self.path)
            .map_err(|e| format!("cannot reopen the USB stick for verification: {e}"))?;
        self.read = Some(h);
        Ok(())
    }
    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize, String> {
        let h = self.read.as_ref().ok_or("internal error: no read handle")?;
        h.read_some(buf).map_err(|e| format!("reading back the USB stick failed: {e}"))
    }
}

#[cfg(windows)]
impl RawDisk for PhysicalDisk {
    fn write_at(&mut self, offset: u64, data: &[u8]) -> Result<(), String> {
        let h = self.write.as_ref().ok_or("internal error: no write handle")?;
        h.seek_start(offset as i64).map_err(|e| format!("cannot seek the USB stick: {e}"))?;
        h.write_all(data).map_err(|e| format!("write to the USB stick failed: {e}"))
    }
    fn flush(&mut self) -> Result<(), String> {
        let h = self.write.as_ref().ok_or("internal error: no write handle")?;
        h.flush().map_err(|e| format!("flushing the USB stick failed: {e}"))
    }
    fn read_exact_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), String> {
        let h = crate::syswin::WinHandle::open_buffered_read(&self.path)
            .map_err(|e| format!("cannot reopen the USB stick for checking: {e}"))?;
        h.seek_start(offset as i64).map_err(|e| format!("cannot seek the USB stick: {e}"))?;
        read_full(&h, buf).map_err(|e| format!("reading back the USB stick failed: {e}"))
    }
    fn read_aligned_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), String> {
        if self.read.is_none() {
            let h = crate::syswin::WinHandle::open_unbuffered_read(&self.path)
                .map_err(|e| format!("cannot reopen the USB stick for verification: {e}"))?;
            self.read = Some(h);
        }
        let h = self.read.as_ref().unwrap();
        h.seek_start(offset as i64).map_err(|e| format!("cannot seek the USB stick: {e}"))?;
        read_full(h, buf).map_err(|e| format!("reading back the USB stick failed: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    struct MemTarget {
        data: Vec<u8>,
        pos: usize,
        corrupt_at: Option<usize>,
        written: Vec<usize>,
        events: Vec<&'static str>,
    }

    impl MemTarget {
        fn new() -> Self {
            MemTarget { data: Vec::new(), pos: 0, corrupt_at: None, written: Vec::new(), events: Vec::new() }
        }
    }

    impl Target for MemTarget {
        fn write_chunk(&mut self, data: &[u8]) -> Result<(), String> {
            self.written.push(data.len());
            self.data.extend_from_slice(data);
            Ok(())
        }
        fn finish_write(&mut self) -> Result<(), String> {
            self.events.push("finish_write");
            Ok(())
        }
        fn begin_read(&mut self) -> Result<(), String> {
            self.events.push("begin_read");
            self.pos = 0;
            Ok(())
        }
        fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize, String> {
            let remaining = self.data.len().saturating_sub(self.pos);
            let n = remaining.min(buf.len());
            buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
            if let Some(at) = self.corrupt_at {
                let start = self.pos;
                if at >= start && at < start + n {
                    buf[at - start] ^= 0xff;
                }
            }
            self.pos += n;
            Ok(n)
        }
    }

    fn pattern(len: usize) -> Vec<u8> {
        let mut x: u32 = 0x1234_5678;
        let mut v = Vec::with_capacity(len);
        for _ in 0..len {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            v.push(x as u8);
        }
        v
    }

    #[test]
    fn writes_pads_verifies_and_reports_progress() {
        let img = pattern(10_000);
        let mut target = MemTarget::new();
        let mut events = Vec::new();
        let hash = flash(&mut Cursor::new(img.clone()), img.len() as u64, &mut target, &mut |p| {
            events.push(p)
        })
        .unwrap();

        // Written length is padded to 4 KiB; the image hash is of the image.
        assert_eq!(target.written, vec![12_288]);
        assert_eq!(target.data.len(), 12_288);
        assert!(target.data[..10_000] == img[..]);
        assert!(target.data[10_000..].iter().all(|&b| b == 0));
        assert_eq!(hash, crate::util::sha256_of_bytes(&img));
        assert_eq!(target.events, vec!["finish_write", "begin_read"]);

        // Stages in order: Writing ... Verifying ... Done.
        let stages: Vec<Stage> = events.iter().map(|p| p.stage).collect();
        let first_verify = stages.iter().position(|s| *s == Stage::Verifying).unwrap();
        let first_done = stages.iter().position(|s| *s == Stage::Done).unwrap();
        assert!(stages[..first_verify].iter().all(|s| *s == Stage::Writing));
        assert!(stages[first_verify..first_done].iter().all(|s| *s == Stage::Verifying));
        assert_eq!(*stages.last().unwrap(), Stage::Done);
        assert_eq!(events[first_verify].done, 0);
        assert_eq!(events[first_done].done, 10_000);
        assert!(events.iter().all(|p| p.total == 10_000));
    }

    #[test]
    fn uses_several_chunks_for_a_large_image() {
        // 9 MiB of zeros: three 4 MiB write chunks.
        let img = vec![0u8; 9 * 1024 * 1024];
        let mut target = MemTarget::new();
        flash(&mut Cursor::new(img.clone()), img.len() as u64, &mut target, &mut |_| {}).unwrap();
        assert_eq!(target.written, vec![4 * 1024 * 1024, 4 * 1024 * 1024, 1024 * 1024]);
    }

    #[test]
    fn fails_on_a_read_back_mismatch() {
        let img = pattern(20_000);
        let mut target = MemTarget::new();
        target.corrupt_at = Some(17_000);
        let err = flash(&mut Cursor::new(img.clone()), img.len() as u64, &mut target, &mut |_| {}).unwrap_err();
        assert!(err.contains("Read-back verification failed"), "{err}");
        assert!(err.contains("faulty"), "{err}");
    }

    #[test]
    fn fails_on_a_short_image() {
        let img = pattern(5000);
        let mut target = MemTarget::new();
        let err = flash(&mut Cursor::new(img), 9000, &mut target, &mut |_| {}).unwrap_err();
        assert!(err.contains("ended before"), "{err}");
    }

    #[test]
    fn fails_on_an_early_read_back() {
        let img = pattern(10_000);
        let target = MemTarget::new();
        // Truncate what can be read back.
        struct Short(MemTarget);
        impl Target for Short {
            fn write_chunk(&mut self, d: &[u8]) -> Result<(), String> {
                self.0.write_chunk(d)
            }
            fn finish_write(&mut self) -> Result<(), String> {
                self.0.data.truncate(4_096);
                self.0.finish_write()
            }
            fn begin_read(&mut self) -> Result<(), String> {
                self.0.begin_read()
            }
            fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize, String> {
                self.0.read_chunk(buf)
            }
        }
        let mut t = Short(target);
        let err = flash(&mut Cursor::new(img), 10_000, &mut t, &mut |_| {}).unwrap_err();
        assert!(err.contains("Read-back verification failed"), "{err}");
    }

    /// A temporary file that behaves like a raw disk for `write_offline`.
    #[cfg(windows)]
    struct FileDisk {
        path: String,
        write: crate::syswin::WinHandle,
        read_buf: Option<crate::syswin::WinHandle>,
        read_unbuf: Option<crate::syswin::WinHandle>,
    }

    #[cfg(windows)]
    impl FileDisk {
        fn create(path: &std::path::Path, size: u64) -> Result<Self, String> {
            let s = path.to_string_lossy().to_string();
            let h = crate::syswin::WinHandle::create_always(&s)
                .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
            let zeros = vec![0u8; 1024 * 1024];
            let mut left = size;
            while left > 0 {
                let n = left.min(zeros.len() as u64) as usize;
                h.write_all(&zeros[..n]).map_err(|e| format!("cannot size {}: {e}", path.display()))?;
                left -= n as u64;
            }
            h.flush().map_err(|e| format!("cannot size {}: {e}", path.display()))?;
            Ok(FileDisk { path: s, write: h, read_buf: None, read_unbuf: None })
        }
    }

    #[cfg(windows)]
    impl RawDisk for FileDisk {
        fn write_at(&mut self, offset: u64, data: &[u8]) -> Result<(), String> {
            self.write.seek_start(offset as i64).map_err(|e| format!("seek failed: {e}"))?;
            self.write.write_all(data).map_err(|e| format!("write failed: {e}"))
        }
        fn flush(&mut self) -> Result<(), String> {
            self.write.flush().map_err(|e| format!("flush failed: {e}"))
        }
        fn read_exact_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), String> {
            if self.read_buf.is_none() {
                self.read_buf = Some(
                    crate::syswin::WinHandle::open_buffered_read(&self.path)
                        .map_err(|e| format!("reopen failed: {e}"))?,
                );
            }
            let h = self.read_buf.as_ref().unwrap();
            h.seek_start(offset as i64).map_err(|e| format!("seek failed: {e}"))?;
            read_full(h, buf).map_err(|e| format!("read failed: {e}"))
        }
        fn read_aligned_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), String> {
            if self.read_unbuf.is_none() {
                self.read_unbuf = Some(
                    crate::syswin::WinHandle::open_unbuffered_read(&self.path)
                        .map_err(|e| format!("reopen failed: {e}"))?,
                );
            }
            let h = self.read_unbuf.as_ref().unwrap();
            h.seek_start(offset as i64).map_err(|e| format!("seek failed: {e}"))?;
            read_full(h, buf).map_err(|e| format!("read failed: {e}"))
        }
    }

    #[cfg(windows)]
    fn test_source_gpt() -> crate::offline::SourceGpt {
        let esp_guid = [
            0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B,
        ];
        let mut entries = vec![0u8; 128 * 128];
        let e = crate::offline::make_partition_entry(&esp_guid, &[0x11; 16], 2048, 133_119, "HAOSINSTALL");
        entries[..128].copy_from_slice(&e);
        crate::offline::SourceGpt {
            disk_guid: [0x42; 16],
            first_usable_lba: 34,
            entry_count: 128,
            entry_size: 128,
            entries,
        }
    }

    #[cfg(windows)]
    #[test]
    fn offline_write_places_gpt_and_payload_and_verifies() {
        let src = test_source_gpt();
        let payload = pattern(1_300_000);
        let disk_bytes = 80u64 * 1024 * 1024;
        let plan = crate::offline::plan(&src, disk_bytes, payload.len() as u64).unwrap();
        let header = crate::offline::OfflineHeader {
            version: "18.4".to_string(),
            payload_len: payload.len() as u64,
            sha256: crate::util::sha256_of_bytes(&payload),
        };
        let gpt = crate::offline::build_gpt(&src, &plan, &header).unwrap();
        let path = std::env::temp_dir().join(format!("haos-writer-offline-{}.bin", std::process::id()));
        let mut disk = FileDisk::create(&path, disk_bytes).unwrap();
        let mut events = Vec::new();
        let got = write_offline(&mut disk, &gpt, &plan, &mut Cursor::new(payload.clone()), &mut |p| events.push(p))
            .unwrap();
        let mut blob = gpt.header_block.to_vec();
        blob.extend_from_slice(&payload);
        assert_eq!(got, crate::util::sha256_of_bytes(&blob));

        let file = std::fs::read(&path).unwrap();
        assert_eq!(&file[512..512 + gpt.primary.len()], &gpt.primary[..]);
        assert_eq!(&file[..512], &[0u8; 512][..]);
        let off = plan.part_offset as usize;
        assert_eq!(&file[off..off + 512], &gpt.header_block[..]);
        assert_eq!(&file[off + 96..off + 512], &[0u8; 416][..]);
        assert_eq!(&file[off + 512..off + 512 + payload.len()], &payload[..]);
        // The last chunk is zero-padded to a 4 KiB boundary.
        let end = off + 512 + payload.len();
        let padded_end = end.next_multiple_of(4096);
        assert!(file[end..padded_end].iter().all(|&b| b == 0));
        assert_eq!(
            &file[gpt.backup_entries_offset as usize..gpt.backup_entries_offset as usize + gpt.backup_entries.len()],
            &gpt.backup_entries[..]
        );
        let boff = gpt.backup_header_offset as usize;
        assert_eq!(&file[boff..boff + 512], &gpt.backup_header[..]);

        let stages: Vec<Stage> = events.iter().map(|p| p.stage).collect();
        let first_ow = stages.iter().position(|s| *s == Stage::OfflineWriting).unwrap();
        let first_ov = stages.iter().position(|s| *s == Stage::OfflineVerifying).unwrap();
        assert!(first_ow < first_ov);
        assert_eq!(*stages.last().unwrap(), Stage::Done);
        assert!(events.iter().all(|p| p.total == plan.total_blob));
        assert_eq!(events[first_ow].done, 0);
        assert_eq!(events[first_ov].done, 0);
        assert_eq!(events.last().unwrap().done, plan.total_blob);
        let _ = std::fs::remove_file(&path);
    }

    #[cfg(windows)]
    #[test]
    fn offline_write_detects_a_read_back_mismatch() {
        struct Corrupt(FileDisk);
        impl RawDisk for Corrupt {
            fn write_at(&mut self, o: u64, d: &[u8]) -> Result<(), String> {
                self.0.write_at(o, d)
            }
            fn flush(&mut self) -> Result<(), String> {
                self.0.flush()
            }
            fn read_exact_at(&mut self, o: u64, b: &mut [u8]) -> Result<(), String> {
                self.0.read_exact_at(o, b)
            }
            fn read_aligned_at(&mut self, o: u64, b: &mut [u8]) -> Result<(), String> {
                self.0.read_aligned_at(o, b)?;
                b[200] ^= 0xff;
                Ok(())
            }
        }
        let src = test_source_gpt();
        let payload = pattern(1_100_000);
        let disk_bytes = 80u64 * 1024 * 1024;
        let plan = crate::offline::plan(&src, disk_bytes, payload.len() as u64).unwrap();
        let header = crate::offline::OfflineHeader {
            version: "18.4".to_string(),
            payload_len: payload.len() as u64,
            sha256: crate::util::sha256_of_bytes(&payload),
        };
        let gpt = crate::offline::build_gpt(&src, &plan, &header).unwrap();
        let path = std::env::temp_dir().join(format!("haos-writer-offline-bad-{}.bin", std::process::id()));
        let mut disk = Corrupt(FileDisk::create(&path, disk_bytes).unwrap());
        let err = write_offline(&mut disk, &gpt, &plan, &mut Cursor::new(payload), &mut |_| {}).unwrap_err();
        assert!(err.contains("Read-back verification of the offline image failed"), "{err}");
        assert!(err.contains("faulty"), "{err}");
        let _ = std::fs::remove_file(&path);
    }

    #[cfg(windows)]
    #[test]
    fn offline_write_refuses_a_payload_with_the_wrong_hash() {
        let src = test_source_gpt();
        let payload = pattern(1_050_000);
        let disk_bytes = 80u64 * 1024 * 1024;
        let plan = crate::offline::plan(&src, disk_bytes, payload.len() as u64).unwrap();
        let header = crate::offline::OfflineHeader {
            version: "18.4".to_string(),
            payload_len: payload.len() as u64,
            sha256: [0xAA; 32],
        };
        let gpt = crate::offline::build_gpt(&src, &plan, &header).unwrap();
        let path = std::env::temp_dir().join(format!("haos-writer-offline-sha-{}.bin", std::process::id()));
        let mut disk = FileDisk::create(&path, disk_bytes).unwrap();
        let err = write_offline(&mut disk, &gpt, &plan, &mut Cursor::new(payload), &mut |_| {}).unwrap_err();
        assert!(err.contains("does not match its SHA256"), "{err}");
        let _ = std::fs::remove_file(&path);
    }

    #[cfg(windows)]
    #[test]
    fn file_target_round_trips_through_win32_with_unbuffered_read() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("haos-writer-test-{}.bin", std::process::id()));
        let img = pattern(5 * 1024 * 1024 + 1234);
        let mut target = FileTarget::create(path.clone()).unwrap();
        let hash = flash(&mut Cursor::new(img.clone()), img.len() as u64, &mut target, &mut |_| {}).unwrap();
        assert_eq!(hash, crate::util::sha256_of_bytes(&img));
        // The file on disk starts with the image and is padded to 4 KiB.
        let len = std::fs::metadata(&path).unwrap().len();
        assert_eq!(len, (5 * 1024 * 1024 + 1234u64).next_multiple_of(4096));
        let _ = std::fs::remove_file(&path);
    }
}

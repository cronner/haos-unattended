//! Linux block-device and system operations.
//!
//! Every function that touches the machine is Linux-only; on other hosts the
//! stubs return an error, so the rest of the crate (and its tests) build and
//! run everywhere. No function in this file touches a disk during tests.

use std::fs::File;

pub const MIB: u64 = 1024 * 1024;

/// Bytes wiped at the start and at the end of the target before writing.
/// The original installer zeroed both ends so that old GPT/OS signatures
/// cannot confuse HAOS's partition resize on first boot.
pub const WIPE_BYTES: u64 = 16 * MIB;

pub fn is_root() -> bool {
    #[cfg(target_os = "linux")]
    {
        unsafe { libc::geteuid() == 0 }
    }
    #[cfg(not(target_os = "linux"))]
    {
        true
    }
}

/// `MemAvailable` from /proc/meminfo in bytes.
pub fn free_memory_bytes() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let text = std::fs::read_to_string("/proc/meminfo").ok()?;
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("MemAvailable:") {
                let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
                return Some(kb * 1024);
            }
        }
        None
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

fn write_proc(path: &str, value: &str) {
    let _ = std::fs::write(path, value);
}

/// Quiets kernel messages on the console while the installer reports progress.
pub fn quiet_kernel_console() {
    write_proc("/proc/sys/kernel/printk", "1 4 1 7\n");
}

pub fn restore_kernel_console() {
    write_proc("/proc/sys/kernel/printk", "7 4 1 7\n");
}

/// Zeroes the first and last 16 MiB of the target and flushes it.
#[cfg(target_os = "linux")]
pub fn wipe_disk_edges(device: &str, disk_size: u64) -> Result<(), String> {
    use std::io::{Seek, SeekFrom, Write};
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .open(device)
        .map_err(|e| format!("cannot open {device} for writing: {e}"))?;
    let zeros = vec![0u8; MIB as usize];
    let mut zero_range = |offset: u64, len: u64| -> Result<(), String> {
        f.seek(SeekFrom::Start(offset))
            .map_err(|e| format!("seek on {device}: {e}"))?;
        let mut left = len;
        while left > 0 {
            let n = left.min(MIB) as usize;
            f.write_all(&zeros[..n])
                .map_err(|e| format!("zeroing {device} at offset {offset}: {e}"))?;
            left -= n as u64;
        }
        Ok(())
    };
    zero_range(0, disk_size.min(WIPE_BYTES))?;
    if disk_size > 2 * WIPE_BYTES {
        zero_range(disk_size - WIPE_BYTES, WIPE_BYTES)?;
    }
    f.sync_all().map_err(|e| format!("fsync after wiping {device}: {e}"))?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub fn wipe_disk_edges(_device: &str, _disk_size: u64) -> Result<(), String> {
    Err("writing block devices is only supported on Linux".to_string())
}

/// Asks the kernel to re-read the partition table (`BLKRRPART`).
#[cfg(target_os = "linux")]
pub fn blkrrpart(file: &File) -> Result<(), String> {
    use std::os::unix::io::AsRawFd;
    const BLKRRPART: libc::c_ulong = 0x125F;
    let mut last = String::new();
    for attempt in 1..=5 {
        let r = unsafe { libc::ioctl(file.as_raw_fd(), BLKRRPART as _, 0) };
        if r == 0 {
            return Ok(());
        }
        let err = std::io::Error::last_os_error();
        last = format!("{err}");
        if err.raw_os_error() != Some(libc::EBUSY) {
            break;
        }
        // A partition may still be held briefly; retry.
        std::thread::sleep(std::time::Duration::from_millis(300 * attempt as u64));
    }
    Err(format!("BLKRRPART failed: {last}"))
}

#[cfg(not(target_os = "linux"))]
pub fn blkrrpart(_file: &File) -> Result<(), String> {
    Err("BLKRRPART is only supported on Linux".to_string())
}

/// Drops cached pages of the target so the read-back really reads the disk.
#[cfg(target_os = "linux")]
pub fn drop_caches(file: &File) {
    use std::os::unix::io::AsRawFd;
    unsafe {
        libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED);
    }
    write_proc("/proc/sys/vm/drop_caches", "3\n");
}

#[cfg(not(target_os = "linux"))]
pub fn drop_caches(_file: &File) {}

#[cfg(target_os = "linux")]
fn reboot_cmd(cmd: libc::c_long) -> Result<(), String> {
    unsafe {
        libc::sync();
        let r = libc::syscall(
            libc::SYS_reboot,
            libc::LINUX_REBOOT_MAGIC1 as libc::c_long,
            libc::LINUX_REBOOT_MAGIC2 as libc::c_long,
            cmd,
            0 as libc::c_long,
        );
        if r == 0 {
            Ok(())
        } else {
            Err(format!(
                "reboot syscall failed: {}",
                std::io::Error::last_os_error()
            ))
        }
    }
}

/// Syncs and reboots the machine. Does not return on success.
#[cfg(target_os = "linux")]
pub fn reboot_system() -> Result<(), String> {
    reboot_cmd(libc::LINUX_REBOOT_CMD_RESTART as libc::c_long)
}

#[cfg(not(target_os = "linux"))]
pub fn reboot_system() -> Result<(), String> {
    Err("reboot is only supported on Linux".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wipe_edges_rejects_non_linux_without_touching_anything() {
        // On Unix hosts this test is compiled for Linux too, where it must
        // never touch a real device: it names a path that does not exist.
        let r = wipe_disk_edges("/definitely/not/a/device", 100 * MIB);
        assert!(r.is_err());
    }

    #[test]
    fn constants_are_sane() {
        assert_eq!(WIPE_BYTES, 16 * 1024 * 1024);
    }
}

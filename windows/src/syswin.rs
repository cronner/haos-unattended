//! Thin wrappers over the Win32 calls used to list and write USB disks.

#![cfg(windows)]

use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;

use windows_sys::Win32::Foundation::{
    CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, GetFileSizeEx, ReadFile, SetFilePointerEx, WriteFile,
    CREATE_ALWAYS, FILE_BEGIN, FILE_FLAG_NO_BUFFERING, FILE_SHARE_READ, FILE_SHARE_WRITE,
    OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::UI::Shell::{IsUserAnAdmin, ShellExecuteW};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

// IOCTL / FSCTL codes (winioctl.h) and STORAGE_BUS_TYPE values.
pub const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
pub const IOCTL_DISK_GET_LENGTH_INFO: u32 = 0x0007_405C;
pub const IOCTL_DISK_GET_DRIVE_GEOMETRY_EX: u32 = 0x0007_00A0;
pub const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;
pub const FSCTL_LOCK_VOLUME: u32 = 0x0009_0018;
pub const FSCTL_DISMOUNT_VOLUME: u32 = 0x0009_0020;
pub const STORAGE_DEVICE_PROPERTY: u32 = 0;
pub const BUS_TYPE_USB: u32 = 7;
pub const BUS_TYPE_SD: u32 = 12;
pub const DRIVE_REMOVABLE_U32: u32 = 2;

pub fn wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

/// A Win32 file or device handle. Closing it releases locks held on a volume.
pub struct WinHandle {
    handle: HANDLE,
}

// A handle value can be used from the writer thread.
unsafe impl Send for WinHandle {}

impl WinHandle {
    pub fn open(path: &str, access: u32, share: u32, flags: u32) -> io::Result<Self> {
        Self::open_ex(path, access, share, OPEN_EXISTING, flags)
    }

    pub fn open_ex(path: &str, access: u32, share: u32, disposition: u32, flags: u32) -> io::Result<Self> {
        let wide = wide_null(path);
        let h = unsafe {
            CreateFileW(
                wide.as_ptr(),
                access,
                share,
                std::ptr::null(),
                disposition,
                flags,
                std::ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(WinHandle { handle: h })
    }

    /// Open without read/write access: enough for property and extent queries.
    pub fn open_query(path: &str) -> io::Result<Self> {
        Self::open(path, 0, FILE_SHARE_READ | FILE_SHARE_WRITE, 0)
    }

    /// Open with read and write access (needs administrator rights for a disk).
    pub fn open_update(path: &str) -> io::Result<Self> {
        Self::open(path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, 0)
    }

    /// Open an existing file or disk for buffered reading.
    pub fn open_buffered_read(path: &str) -> io::Result<Self> {
        Self::open(path, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, 0)
    }

    /// Open an existing file for unbuffered reading.
    pub fn open_unbuffered_read(path: &str) -> io::Result<Self> {
        Self::open(path, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, FILE_FLAG_NO_BUFFERING)
    }

    /// Create or truncate a regular file for writing.
    pub fn create_always(path: &str) -> io::Result<Self> {
        Self::open_ex(path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, CREATE_ALWAYS, 0)
    }

    pub fn ioctl(&self, code: u32, input: Option<&[u8]>, out: &mut [u8]) -> io::Result<usize> {
        let mut returned: u32 = 0;
        let (in_ptr, in_len) = match input {
            Some(b) => (b.as_ptr() as *const core::ffi::c_void, b.len() as u32),
            None => (std::ptr::null(), 0),
        };
        let out_ptr = if out.is_empty() { std::ptr::null_mut() } else { out.as_mut_ptr() as *mut core::ffi::c_void };
        let ok = unsafe {
            DeviceIoControl(
                self.handle,
                code,
                in_ptr,
                in_len,
                out_ptr,
                out.len() as u32,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(returned as usize)
        }
    }

    pub fn write_all(&self, mut buf: &[u8]) -> io::Result<()> {
        while !buf.is_empty() {
            let mut written: u32 = 0;
            let ok = unsafe {
                WriteFile(self.handle, buf.as_ptr(), buf.len() as u32, &mut written, std::ptr::null_mut())
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            if written == 0 {
                return Err(io::Error::new(io::ErrorKind::WriteZero, "WriteFile wrote 0 bytes"));
            }
            buf = &buf[written as usize..];
        }
        Ok(())
    }

    pub fn read_some(&self, buf: &mut [u8]) -> io::Result<usize> {
        let mut got: u32 = 0;
        let ok = unsafe {
            ReadFile(self.handle, buf.as_mut_ptr(), buf.len() as u32, &mut got, std::ptr::null_mut())
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(got as usize)
    }

    pub fn seek_start(&self, offset: i64) -> io::Result<()> {
        let ok = unsafe { SetFilePointerEx(self.handle, offset, std::ptr::null_mut(), FILE_BEGIN) };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    pub fn flush(&self) -> io::Result<()> {
        let ok = unsafe { FlushFileBuffers(self.handle) };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    pub fn size(&self) -> io::Result<u64> {
        let mut size: i64 = 0;
        let ok = unsafe { GetFileSizeEx(self.handle, &mut size) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(size.max(0) as u64)
    }
}

impl Drop for WinHandle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.handle);
        }
    }
}

/// True when the process runs elevated (administrator).
pub fn is_elevated() -> bool {
    // shell32!IsUserAnAdmin is the simplest supported check for this.
    unsafe { IsUserAnAdmin() != 0 }
}

/// Starts this executable again through a UAC prompt ("Run as administrator"),
/// with `args` on the command line so the new process can pick up the image
/// and the USB stick that were already chosen.
pub fn restart_as_admin(args: &[String]) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot find this program: {e}"))?;
    let exe_w = wide_null(&exe.to_string_lossy());
    let verb_w = wide_null("runas");
    let params: Vec<String> = args.iter().map(|a| crate::util::quote_arg(a)).collect();
    let params_w = wide_null(&params.join(" "));
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb_w.as_ptr(),
            exe_w.as_ptr(),
            params_w.as_ptr(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if (result as isize) > 32 {
        Ok(())
    } else {
        Err("Windows refused to start the program as administrator.".to_string())
    }
}

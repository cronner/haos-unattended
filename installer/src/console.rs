//! Console + log-file output.
//!
//! Every line goes to stdout (which BusyBox init connects to /dev/console),
//! to /dev/tty0 and /dev/ttyS0 when they are different devices (so the text
//! is visible on both the monitor and a serial console), and to a log file in
//! RAM. Nothing here is buffered: a crash still leaves the log up to the last
//! line on screen.

use std::cell::RefCell;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::timeutil;

pub struct Logger {
    log_path: Option<PathBuf>,
    file: RefCell<Option<File>>,
    mirrors: Vec<File>,
}

impl Logger {
    pub fn new(log_path: Option<&Path>) -> Logger {
        let mut file = None;
        if let Some(p) = log_path {
            if let Some(parent) = p.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            file = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(p)
                .ok();
        }
        #[allow(unused_mut)]
        let mut mirrors = Vec::new();
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::MetadataExt;
            let stdout_id = std::fs::metadata("/proc/self/fd/1")
                .ok()
                .map(|m| (m.dev(), m.ino()));
            for p in ["/dev/tty0", "/dev/ttyS0"] {
                let target = match std::fs::metadata(p) {
                    Ok(m) => (m.dev(), m.ino()),
                    Err(_) => continue,
                };
                if Some(target) == stdout_id {
                    continue;
                }
                if let Ok(f) = OpenOptions::new().write(true).open(p) {
                    mirrors.push(f);
                }
            }
        }
        Logger {
            log_path: log_path.map(|p| p.to_path_buf()),
            file: RefCell::new(file),
            mirrors,
        }
    }

    fn emit(&self, line: &str) {
        let mut out = String::with_capacity(line.len() + 1);
        out.push_str(line);
        out.push('\n');
        let _ = std::io::stdout().write_all(out.as_bytes());
        let _ = std::io::stdout().flush();
        for m in &self.mirrors {
            let mut f = m;
            let _ = f.write_all(out.as_bytes());
            let _ = f.flush();
        }
        if let Some(f) = self.file.borrow_mut().as_mut() {
            let _ = f.write_all(out.as_bytes());
            let _ = f.flush();
        }
    }

    /// A line without a timestamp prefix (banners, verbatim output).
    pub fn raw(&self, msg: &str) {
        self.emit(msg);
    }

    fn stamped(&self, level: &str, msg: &str) {
        let ts = timeutil::format_hms(timeutil::unix_now());
        if level.is_empty() {
            self.emit(&format!("[{ts}] {msg}"));
        } else {
            self.emit(&format!("[{ts}] {level}: {msg}"));
        }
    }

    pub fn info(&self, msg: &str) {
        self.stamped("", msg);
    }

    pub fn warn(&self, msg: &str) {
        self.stamped("WARNING", msg);
    }

    pub fn error(&self, msg: &str) {
        self.stamped("ERROR", msg);
    }

    pub fn path(&self) -> Option<&Path> {
        self.log_path.as_deref()
    }

    /// Reads back the log file (used for the failure summary).
    pub fn log_text(&self) -> String {
        match &self.log_path {
            Some(p) => std::fs::read_to_string(p).unwrap_or_default(),
            None => String::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_to_log_file_and_reads_it_back() {
        let dir = std::env::temp_dir().join(format!("haos-logger-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("logs").join("install.log");
        let log = Logger::new(Some(&path));
        log.raw("banner");
        log.info("hello");
        log.warn("careful");
        log.error("broken");
        let text = log.log_text();
        assert!(text.contains("banner\n"));
        assert!(text.contains("hello"));
        assert!(text.contains("WARNING: careful"));
        assert!(text.contains("ERROR: broken"));
        assert_eq!(text.lines().count(), 4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn works_without_a_log_file() {
        let log = Logger::new(None);
        log.info("no file");
        assert_eq!(log.log_text(), "");
    }
}

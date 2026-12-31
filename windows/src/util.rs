//! Small formatting and hashing helpers shared by the app and the tests.

use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

/// Decimal size in the style of the Home Assistant Installer's drive cards
/// ("64 GB", "31.5 GB"). Drive capacities are sold in decimal units.
pub fn format_bytes(n: u64) -> String {
    const UNITS: [(f64, &str); 4] = [(1e12, "TB"), (1e9, "GB"), (1e6, "MB"), (1e3, "KB")];
    for (factor, unit) in UNITS {
        if n as f64 >= factor {
            let v = n as f64 / factor;
            if v >= 100.0 || (v - v.round()).abs() < 0.05 {
                return format!("{:.0} {unit}", v.round());
            }
            return format!("{v:.1} {unit}");
        }
    }
    format!("{n} bytes")
}

/// Binary size for files and progress ("66.0 MiB").
pub fn format_mib(n: u64) -> String {
    format!("{:.1} MiB", n as f64 / (1024.0 * 1024.0))
}

pub fn sha256_hex(bytes: &[u8; 32]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(64);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

pub fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn parse_sha256_hex(s: &str) -> Option<[u8; 32]> {
    let s = s.trim();
    if !is_hex64(s) {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// SHA256 of a byte slice.
pub fn sha256_of_bytes(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

/// SHA256 of a file, read in 1 MiB chunks.
pub fn sha256_file(path: &Path) -> io::Result<[u8; 32]> {
    let mut f = File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().into())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SumEntry {
    pub sha256: String,
    pub name: String,
}

/// Parses `sha256sum` output: `<64 hex><space><space or *><name>` per line.
/// A UTF-8 BOM and CRLF line endings (a file saved on Windows) are accepted.
pub fn parse_sha256sums(text: &str) -> Vec<SumEntry> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.splitn(2, char::is_whitespace);
        let Some(hash) = parts.next() else { continue };
        let Some(rest) = parts.next() else { continue };
        let name = rest.trim_start().trim_start_matches('*').trim().to_string();
        if is_hex64(hash) && !name.is_empty() {
            out.push(SumEntry { sha256: hash.to_ascii_lowercase(), name });
        }
    }
    out
}

/// Finds the checksum for `file_name` (compared by base name, either slash).
pub fn find_sha256(sums: &[SumEntry], file_name: &str) -> Option<String> {
    for entry in sums {
        let base = entry.name.rsplit(['/', '\\']).next().unwrap_or(&entry.name);
        if base.eq_ignore_ascii_case(file_name) && is_hex64(&entry.sha256) {
            return Some(entry.sha256.to_ascii_lowercase());
        }
    }
    None
}

/// Quotes one command line argument for `ShellExecuteW` (the Microsoft C
/// runtime rules: backslashes before a quote and at the end are doubled).
pub fn quote_arg(s: &str) -> String {
    if !s.is_empty() && !s.contains([' ', '\t', '\n', '"']) {
        return s.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0usize;
    for c in s.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.extend(std::iter::repeat('\\').take(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            c => {
                out.extend(std::iter::repeat('\\').take(backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    out.extend(std::iter::repeat('\\').take(backslashes * 2));
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_arguments_for_a_restart() {
        assert_eq!(quote_arg("--disk"), "--disk");
        assert_eq!(quote_arg("3"), "3");
        assert_eq!(quote_arg("cronner/haos-unattended"), "cronner/haos-unattended");
        assert_eq!(quote_arg(r"C:\Users\me\haos-installer-x86_64-usb.img"), r"C:\Users\me\haos-installer-x86_64-usb.img".to_string());
        assert_eq!(quote_arg(r"C:\My Files\usb.img"), r#""C:\My Files\usb.img""#);
        assert_eq!(quote_arg(r"C:\dir with space\"), r#""C:\dir with space\\""#);
        assert_eq!(quote_arg("say \"hi\""), r#""say \"hi\"""#);
    }

    #[test]
    fn formats_drive_sizes_in_decimal_units() {
        assert_eq!(format_bytes(64_000_000_000), "64 GB");
        assert_eq!(format_bytes(31_500_000_000), "31.5 GB");
        assert_eq!(format_bytes(256_000_000_000), "256 GB");
        assert_eq!(format_bytes(8_000_000_000_000), "8 TB");
        assert_eq!(format_bytes(512), "512 bytes");
    }

    #[test]
    fn formats_image_progress_in_mib() {
        assert_eq!(format_mib(66 * 1024 * 1024), "66.0 MiB");
        assert_eq!(format_mib(1024 * 1024 + 512 * 1024), "1.5 MiB");
    }

    #[test]
    fn hex_round_trip() {
        let mut b = [0u8; 32];
        for (i, v) in b.iter_mut().enumerate() {
            *v = i as u8;
        }
        let s = sha256_hex(&b);
        assert_eq!(s.len(), 64);
        assert_eq!(parse_sha256_hex(&s), Some(b));
        assert_eq!(parse_sha256_hex("zz"), None);
        assert!(is_hex64(&s));
    }

    #[test]
    fn parses_sha256sums_with_windows_line_endings_and_bom() {
        let a = "a".repeat(64);
        let b = "B".repeat(64);
        let text = format!("\u{feff}{a}  haos-installer-x86_64-usb.img\r\n{b} *dist/other.iso\r\n# comment\r\nnot a line\r\n");
        let sums = parse_sha256sums(&text);
        assert_eq!(sums.len(), 2);
        assert_eq!(sums[0].name, "haos-installer-x86_64-usb.img");
        assert_eq!(sums[1].name, "dist/other.iso");
        assert_eq!(sums[1].sha256, "b".repeat(64));
        assert_eq!(find_sha256(&sums, "HAOS-INSTALLER-X86_64-USB.IMG"), Some(a));
        assert_eq!(find_sha256(&sums, "other.iso"), Some("b".repeat(64)));
        assert_eq!(find_sha256(&sums, "missing.img"), None);
    }
}

//! UEFI boot entries via `efibootmgr` (best effort, after a verified write).
//!
//! The logic mirrors the original haos-installer.sh: remove stale entries
//! that point at the target disk's partitions, create a `HAOS` entry for
//! `\EFI\BOOT\BOOTX64.EFI` on partition 1, and move it to the front of
//! `BootOrder` (falling back to `BootNext`). None of this can invalidate the
//! installed data; failures are only logged.

use crate::console::Logger;

/// Parses one `BootXXXX*` line from `efibootmgr` output and returns the
/// 4-digit boot number.
pub fn boot_number(line: &str) -> Option<String> {
    let rest = line.strip_prefix("Boot")?;
    if rest.len() < 4 {
        return None;
    }
    let num = &rest[..4];
    if !num.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let after = &rest[4..];
    if !(after.starts_with('*') || after.starts_with(' ')) {
        return None;
    }
    Some(num.to_ascii_uppercase())
}

/// Splits `efibootmgr` output into `(entries, boot_order)` where each entry
/// is `(bootnum, full line)`.
pub fn parse_efibootmgr_output(text: &str) -> (Vec<(String, String)>, Vec<String>) {
    let mut entries = Vec::new();
    let mut order = Vec::new();
    for line in text.lines() {
        let line = line.trim_end();
        if let Some(o) = line.strip_prefix("BootOrder:") {
            order = o
                .split(',')
                .map(|s| s.trim().to_ascii_uppercase())
                .filter(|s| s.len() == 4 && s.chars().all(|c| c.is_ascii_hexdigit()))
                .collect();
            continue;
        }
        if let Some(num) = boot_number(line) {
            entries.push((num, line.to_string()));
        }
    }
    (entries, order)
}

/// True when the entry line has the label `HAOS` (what `efibootmgr --create
/// --label HAOS` writes).
pub fn is_haos_entry(line: &str) -> bool {
    let mut parts = line.split_whitespace();
    let first = parts.next().unwrap_or("");
    if boot_number(first).is_none() {
        return false;
    }
    parts.next() == Some("HAOS")
}

/// New boot order with `bootnum` first, the rest in their existing order,
/// without duplicates.
pub fn new_boot_order(current: &[String], bootnum: &str) -> Vec<String> {
    let mut out = vec![bootnum.to_string()];
    for id in current {
        if !out.iter().any(|x| x.eq_ignore_ascii_case(id)) {
            out.push(id.clone());
        }
    }
    out
}

/// True when the (verbose) entry line refers to a GPT partition with the
/// given PARTUUID (dashes and letter case ignored).
pub fn entry_matches_partuuid(line: &str, partuuid_hex: &str) -> bool {
    let want: String = partuuid_hex
        .chars()
        .filter(|c| *c != '-')
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if want.len() < 32 {
        return false;
    }
    let norm_line: String = line
        .chars()
        .filter(|c| *c != '-')
        .map(|c| c.to_ascii_lowercase())
        .collect();
    norm_line.contains(&want)
}

#[cfg(not(target_os = "linux"))]
pub fn prefer_haos_boot(_target: &str, _partition_guids: &[String], _log: &Logger) {}

#[cfg(target_os = "linux")]
pub fn prefer_haos_boot(target: &str, partition_guids: &[String], log: &Logger) {
    use std::path::Path;
    use std::process::{Command, Stdio};

    const PATH: &str = "/usr/sbin:/usr/bin:/sbin:/bin";
    if !Path::new("/sys/firmware/efi").is_dir() {
        log.info("UEFI boot order: not booted in UEFI mode; nothing to change");
        return;
    }
    let run = |args: &[&str]| {
        Command::new("efibootmgr")
            .args(args)
            .env("PATH", PATH)
            .stdin(Stdio::null())
            .output()
    };

    // 1. Remove stale entries that point at partitions of the target disk.
    match run(&["-v"]) {
        Ok(o) if o.status.success() => {
            let text = String::from_utf8_lossy(&o.stdout);
            let (entries, _) = parse_efibootmgr_output(&text);
            for (num, line) in &entries {
                if partition_guids.iter().any(|g| entry_matches_partuuid(line, g)) {
                    let removed = run(&["-b", num, "-B"])
                        .map(|r| r.status.success())
                        .unwrap_or(false);
                    if removed {
                        log.info(&format!(
                            "UEFI boot entries: removed stale entry Boot{num} that pointed at the target disk"
                        ));
                    } else {
                        log.warn(&format!("UEFI boot entries: could not remove stale entry Boot{num}"));
                    }
                }
            }
        }
        Ok(o) => log.warn(&format!(
            "UEFI boot entries: efibootmgr -v failed: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        )),
        Err(e) => {
            log.warn(&format!(
                "UEFI boot entries: efibootmgr is not usable ({e}); boot entries left alone"
            ));
            return;
        }
    }

    // 2. Create the HAOS entry on partition 1 of the target.
    match run(&[
        "--create",
        "--disk",
        target,
        "--part",
        "1",
        "--label",
        "HAOS",
        "--loader",
        "\\EFI\\BOOT\\BOOTX64.EFI",
    ]) {
        Ok(o) if o.status.success() => log.info(&format!(
            "UEFI boot entries: created 'HAOS' on {target} partition 1"
        )),
        Ok(o) => log.warn(&format!(
            "UEFI boot entries: efibootmgr --create failed: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        )),
        Err(e) => {
            log.warn(&format!("UEFI boot entries: efibootmgr --create could not run: {e}"));
            return;
        }
    }

    // 3. Put HAOS first in BootOrder.
    let out = match run(&[]) {
        Ok(o) if o.status.success() => o,
        _ => {
            log.warn("UEFI boot order: cannot read efibootmgr output; left alone");
            return;
        }
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let (entries, order) = parse_efibootmgr_output(&text);
    let Some((bootnum, _)) = entries.iter().find(|(_, l)| is_haos_entry(l)) else {
        log.warn("UEFI boot order: no 'HAOS' entry found; left alone");
        return;
    };
    if order.first().map(|x| x == bootnum).unwrap_or(false) {
        log.info(&format!(
            "UEFI boot order: HAOS (Boot{bootnum}) is already first"
        ));
        return;
    }
    let new_order = new_boot_order(&order, bootnum).join(",");
    log.info(&format!(
        "UEFI boot order before: {}",
        if order.is_empty() {
            "<empty>".to_string()
        } else {
            order.join(",")
        }
    ));
    if let Ok(o) = run(&["-o", &new_order]) {
        if o.status.success() {
            log.info(&format!(
                "UEFI boot order: HAOS (Boot{bootnum}) placed first (BootOrder: {new_order})"
            ));
            return;
        }
    }
    if let Ok(o) = run(&["-n", bootnum]) {
        if o.status.success() {
            log.info(&format!(
                "UEFI boot order: -o was refused, BootNext set to HAOS (Boot{bootnum})"
            ));
            return;
        }
    }
    log.warn("UEFI boot order: could not be changed (efibootmgr -o and -n failed). Remove the installer medium before the reboot if the firmware would boot it again.");
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "BootCurrent: 0003
Timeout: 1 seconds
BootOrder: 0003,0001,0002
Boot0003* HAOS\tHD(1,GPT,00112233-4455-6677-8899-aabbccddeeff,0x800,0x100000)/File(\\EFI\\BOOT\\BOOTX64.EFI)
Boot0001* UEFI OS\tHD(1,GPT,ffeeddcc-bbaa-9988-7766-554433221100,0x800,0x100000)/File(\\EFI\\BOOT\\BOOTX64.EFI)
Boot0002* ubuntu\tHD(1,GPT,11111111-2222-3333-4444-555555555555,0x800,0x100000)/File(\\EFI\\ubuntu\\shimx64.efi)
";

    #[test]
    fn parses_entries_and_order() {
        let (entries, order) = parse_efibootmgr_output(SAMPLE);
        assert_eq!(order, vec!["0003", "0001", "0002"]);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].0, "0003");
        assert_eq!(entries[1].0, "0001");
        assert_eq!(entries[2].0, "0002");
        assert!(entries.iter().all(|(_, l)| !l.contains("BootOrder:") && !l.contains("Timeout:")));
    }

    #[test]
    fn ignores_non_boot_lines() {
        assert_eq!(boot_number("BootCurrent: 0003"), None);
        assert_eq!(boot_number("Timeout: 1 seconds"), None);
        assert_eq!(boot_number("BootOrder: 0003"), None);
        assert_eq!(boot_number("Boot00XY* foo"), None);
        assert_eq!(boot_number("Boot0005  foo"), Some("0005".into()));
        assert_eq!(boot_number("Boot000a* foo"), Some("000A".into()));
    }

    #[test]
    fn finds_haos_entries() {
        let (entries, _) = parse_efibootmgr_output(SAMPLE);
        assert!(is_haos_entry(&entries[0].1));
        assert!(!is_haos_entry(&entries[1].1));
        assert!(!is_haos_entry(&entries[2].1));
        assert!(!is_haos_entry("Boot0009* HAOS2\tHD(1,GPT,x)"), "label must be exactly HAOS");
    }

    #[test]
    fn builds_new_boot_order() {
        let cur: Vec<String> = vec!["0001", "0002", "0003"].into_iter().map(String::from).collect();
        assert_eq!(new_boot_order(&cur, "0003"), vec!["0003", "0001", "0002"]);
        // Already first (or repeated): no duplicates.
        let cur2: Vec<String> = vec!["0003", "0001", "0003", "0002"].into_iter().map(String::from).collect();
        assert_eq!(new_boot_order(&cur2, "0003"), vec!["0003", "0001", "0002"]);
        assert_eq!(new_boot_order(&[], "0007"), vec!["0007"]);
    }

    #[test]
    fn matches_entries_by_partuuid() {
        let (entries, _) = parse_efibootmgr_output(SAMPLE);
        assert!(entry_matches_partuuid(&entries[0].1, "00112233-4455-6677-8899-aabbccddeeff"));
        assert!(entry_matches_partuuid(&entries[0].1, "00112233445566778899aabbccddeeff"));
        assert!(!entry_matches_partuuid(&entries[0].1, "ffffffff-ffff-ffff-ffff-ffffffffffff"));
        assert!(entry_matches_partuuid(&entries[2].1, "11111111-2222-3333-4444-555555555555"));
        assert!(!entry_matches_partuuid("Boot0001* HAOS", ""), "short guids never match");
    }
}

//! haos-installer: unattended Home Assistant OS installer for x86-64.
//!
//! Started by BusyBox init as `/usr/bin/haos-installer` with no arguments.
//! Options can also come from the kernel command line so the QEMU tests can
//! steer the same binary without editing the initramfs.

// Several helpers are only called from the Linux code paths; on other hosts
// they are still compiled (and unit tested) but unused.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

mod cli;
mod console;
mod disk;
mod diskio;
mod download;
mod efi;
mod fat;
mod gpt;
mod image;
mod network;
mod offline;
mod pipeline;
mod release;
mod sysblock;
mod time_sync;
mod timeutil;
mod verify;

use std::time::Duration;

use console::Logger;
use pipeline::Outcome;

/// Exit code and marker line for machine-readable results in serial logs.
const MARKER_SUCCESS: &str = "HAOS-INSTALLER: RESULT=SUCCESS";
const MARKER_DRYRUN: &str = "HAOS-INSTALLER: RESULT=DRY-RUN-OK";

fn read_cmdline() -> String {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/cmdline").unwrap_or_default()
    }
    #[cfg(not(target_os = "linux"))]
    {
        String::new()
    }
}

fn default_log_path() -> Option<std::path::PathBuf> {
    #[cfg(target_os = "linux")]
    {
        // /tmp is a tmpfs mounted by rcS; /var/log is a symlink to /tmp/log.
        Some(std::path::PathBuf::from("/var/log/haos-install.log"))
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

fn dump_log(log: &Logger) {
    let text = log.log_text();
    if text.is_empty() {
        return;
    }
    log.raw("---------------- captured log ----------------");
    for line in text.lines() {
        log.raw(line);
    }
    log.raw("----------------------------------------------");
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let argv_opts = match cli::parse_args(argv) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("haos-installer: {e}\n\n{}", cli::USAGE);
            std::process::exit(2);
        }
    };
    if argv_opts.help {
        print!("{}", cli::USAGE);
        return;
    }
    if argv_opts.version {
        println!("haos-installer {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let cmdline = read_cmdline();
    let opts = cli::merge(argv_opts, cli::parse_cmdline_options(&cmdline));
    let log_path = default_log_path();
    let log = Logger::new(log_path.as_deref());

    log.raw(&format!(
        "haos-installer {} - unattended Home Assistant OS installer for x86-64",
        env!("CARGO_PKG_VERSION")
    ));
    if !cmdline.trim().is_empty() {
        log.info(&format!("kernel command line: {}", cmdline.trim()));
    }
    if let Some(t) = &opts.target {
        log.info(&format!("option: target {t}"));
    }
    if let Some(i) = &opts.image {
        log.info(&format!("option: offline image {i}"));
    }
    if opts.reinstall {
        log.info("option: --reinstall (a disk that already holds HAOS may be erased)");
    }
    if opts.dry_run {
        log.info("option: --dry-run (no disk will be written)");
    }
    if opts.no_reboot {
        log.info("option: --no-reboot (test mode: no reboot, non-zero exit on failure)");
    }
    diskio::quiet_kernel_console();

    match pipeline::run(&opts, &log) {
        Ok(Outcome::DryRun { .. }) => {
            log.raw(MARKER_DRYRUN);
            log.raw("Dry run finished: nothing was written to any disk.");
        }
        Ok(Outcome::Success { .. }) => {
            log.raw(MARKER_SUCCESS);
            if opts.no_reboot {
                log.info("--no-reboot: test mode, not rebooting");
                return;
            }
            let seconds = 10u64;
            log.info(&format!(
                "rebooting into Home Assistant OS in {seconds} seconds. Remove the installer medium if your firmware would boot it again."
            ));
            std::thread::sleep(Duration::from_secs(seconds));
            log.info("rebooting now");
            if let Err(e) = diskio::reboot_system() {
                log.error(&format!("reboot failed: {e}"));
                log.raw("HAOS-INSTALLER: RESULT=REBOOT-FAILED");
                // Stay alive and visible: the install itself succeeded.
                loop {
                    std::thread::sleep(Duration::from_secs(3600));
                }
            }
        }
        Err(e) => {
            log.raw(&format!("HAOS-INSTALLER: RESULT=FAILURE: {e}"));
            log.error(&format!("INSTALLATION FAILED: {e}"));
            diskio::restore_kernel_console();
            dump_log(&log);
            if let Some(p) = log.path() {
                log.raw(&format!("Log file: {}", p.display()));
            }
            if opts.no_reboot {
                std::process::exit(1);
            }
            log.raw("The installer stays on this console with the log above. Nothing else will run until the machine is reset.");
            loop {
                std::thread::sleep(Duration::from_secs(3600));
            }
        }
    }
}

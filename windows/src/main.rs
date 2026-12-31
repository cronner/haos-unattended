//! Entry point for the Windows creator tool.
//!
//! Without arguments it opens the window. With arguments it runs a small
//! diagnostic mode that is also useful in CI:
//!
//!   --list-drives          list the USB sticks Windows reports
//!   --check-image <file>   validate a haos-installer-x86_64-usb.img file
//!   --self-test            run the write + read-back verify path on a file
//!   --repo <owner/name>    GitHub repository for "Download the latest image"
//!   --version, --help

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::time::Instant;

use haos_creator::{drives, image, source, util, writer};

fn attach_console() {
    #[cfg(all(windows, not(debug_assertions)))]
    unsafe {
        use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

fn help() -> &'static str {
    "haos-unattended-creator - create the unattended Home Assistant OS installer USB stick

USAGE:
  haos-unattended-creator [OPTIONS]

Without options the window opens: Welcome -> Image -> USB stick -> Write.

OPTIONS:
  --repo <owner/name>    GitHub repository for \"Download the latest image\"
                         (default: cronner/haos-unattended, or $HAOS_CREATOR_REPO)
  --image <file>         Start with this image file (used when the tool restarts
                         itself as administrator)
  --disk <number>        Select this USB disk number (used with --image when the
                         tool restarts itself as administrator)
  --haos <file>          Home Assistant OS image for the offline installer
                         (used with --image when the tool restarts itself as
                         administrator)
  --list-drives          List the USB sticks this tool would offer, then exit
  --check-image <file>   Validate an installer USB image (haos-installer-x86_64-usb.img)
  --self-test            Write and verify a test pattern through the Win32 disk
                         code path (uses a temporary file, no disk is touched)
  -h, --help             Show this help
  -V, --version          Show the version

The stick must carry haos-installer-x86_64-usb.img (the unattended installer
built by the Buildroot tree in this repository). The .iso is for virtual
machines and is not accepted here."
}

enum Mode {
    ListDrives,
    CheckImage(PathBuf),
    SelfTest,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut repo = std::env::var("HAOS_CREATOR_REPO")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| source::DEFAULT_REPO.to_string());

    let mut mode: Option<Mode> = None;
    let mut image: Option<PathBuf> = None;
    let mut disk: Option<u32> = None;
    let mut haos: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                attach_console();
                println!("{}", help());
                return;
            }
            "-V" | "--version" => {
                attach_console();
                println!("haos-unattended-creator {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--list-drives" => {
                mode = Some(Mode::ListDrives);
                i += 1;
            }
            "--self-test" => {
                mode = Some(Mode::SelfTest);
                i += 1;
            }
            "--check-image" => {
                if let Some(p) = args.get(i + 1) {
                    mode = Some(Mode::CheckImage(PathBuf::from(p)));
                    i += 2;
                } else {
                    attach_console();
                    eprintln!("haos-unattended-creator: --check-image needs a file path");
                    std::process::exit(2);
                }
            }
            "--image" => {
                if let Some(p) = args.get(i + 1) {
                    image = Some(PathBuf::from(p));
                    i += 2;
                } else {
                    attach_console();
                    eprintln!("haos-unattended-creator: --image needs a file path");
                    std::process::exit(2);
                }
            }
            "--haos" => {
                if let Some(p) = args.get(i + 1) {
                    haos = Some(PathBuf::from(p));
                    i += 2;
                } else {
                    attach_console();
                    eprintln!("haos-unattended-creator: --haos needs a file path");
                    std::process::exit(2);
                }
            }
            "--disk" => {
                let parsed = args.get(i + 1).and_then(|raw| raw.parse::<u32>().ok());
                match parsed {
                    Some(n) => {
                        disk = Some(n);
                        i += 2;
                    }
                    None => {
                        attach_console();
                        eprintln!("haos-unattended-creator: --disk needs a disk number");
                        std::process::exit(2);
                    }
                }
            }
            "--repo" => {
                if let Some(r) = args.get(i + 1) {
                    if !r.contains('/') {
                        attach_console();
                        eprintln!("haos-unattended-creator: --repo needs owner/name");
                        std::process::exit(2);
                    }
                    repo = r.clone();
                    i += 2;
                } else {
                    attach_console();
                    eprintln!("haos-unattended-creator: --repo needs owner/name");
                    std::process::exit(2);
                }
            }
            other => {
                attach_console();
                eprintln!("haos-unattended-creator: unknown argument: {other}\n\n{}", help());
                std::process::exit(2);
            }
        }
    }

    if let Some(m) = mode {
        attach_console();
        let code = run_cli(m);
        std::process::exit(code);
    }

    if let Err(e) = haos_creator::app::run(repo, image, disk, haos) {
        attach_console();
        eprintln!("haos-unattended-creator: {e}");
        std::process::exit(1);
    }
}

fn run_cli(mode: Mode) -> i32 {
    match mode {
        Mode::ListDrives => match drives::list_usb_drives() {
            Ok(list) => {
                if list.is_empty() {
                    println!("No USB stick found.");
                }
                for d in &list {
                    println!(
                        "disk {}: {} | {} | {} bytes ({}) | removable={}",
                        d.disk_number,
                        d.model(),
                        d.details(),
                        d.size_bytes,
                        util::format_bytes(d.size_bytes),
                        d.removable
                    );
                }
                println!(
                    "USB sticks found: {}. Administrator: {}",
                    list.len(),
                    if drives::is_admin() { "yes" } else { "no" }
                );
                0
            }
            Err(e) => {
                eprintln!("error: {e}");
                1
            }
        },
        Mode::CheckImage(path) => match image::inspect_usb_image(&path) {
            Ok(info) => {
                println!("OK: {} ({})", path.display(), util::format_mib(info.size));
                println!(
                    "EFI system partition at sector {}: {} sectors, {}",
                    info.esp_start_lba,
                    info.esp_sectors,
                    if info.fat32 { "FAT32" } else { "FAT16" }
                );
                if let Ok(sha) = util::sha256_file(&path) {
                    println!("sha256: {}", util::sha256_hex(&sha));
                }
                0
            }
            Err(e) => {
                eprintln!("error: {e}");
                1
            }
        },
        Mode::SelfTest => run_self_test(),
    }
}

#[cfg(windows)]
fn run_self_test() -> i32 {
    use haos_creator::writer::FileTarget;
    let path = std::env::temp_dir().join(format!("haos-creator-selftest-{}.bin", std::process::id()));
    let size = 5 * 1024 * 1024 + 1234usize;
    let mut data = vec![0u8; size];
    let mut x: u32 = 0x9E37_79B9;
    for b in data.iter_mut() {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        *b = x as u8;
    }
    let started = Instant::now();
    let mut target = match FileTarget::create(path.clone()) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("error: {e}");
            return 1;
        }
    };
    let mut last_stage = None;
    let res = writer::flash(&mut std::io::Cursor::new(data.clone()), size as u64, &mut target, &mut |p| {
        last_stage = Some(p.stage);
    });
    // Close the handle before deleting: the Win32 file is opened without FILE_SHARE_DELETE.
    drop(target);
    let _ = std::fs::remove_file(&path);
    match res {
        Ok(hash) => {
            println!(
                "self-test OK: wrote {} bytes in {} ms, read-back hash matches (last stage: {:?})",
                size,
                started.elapsed().as_millis(),
                last_stage
            );
            println!("sha256: {}", util::sha256_hex(&hash));
            0
        }
        Err(e) => {
            eprintln!("self-test FAILED: {e}");
            1
        }
    }
}

#[cfg(not(windows))]
fn run_self_test() -> i32 {
    eprintln!("self-test is only available on Windows");
    1
}

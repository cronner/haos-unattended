//! Command line and kernel command line options.
//!
//! The installer is started by BusyBox init with no arguments. Extra options
//! can therefore also arrive on the kernel command line (`haos.target=...`),
//! which is how the QEMU smoke tests steer it. Explicit command line
//! arguments always win over kernel command line arguments.

/// All options understood by the installer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Options {
    /// Discover, download and verify, but do not write a disk.
    pub dry_run: bool,
    /// Explicit target disk (as given by the user).
    pub target: Option<String>,
    /// Local `.img.xz` file (offline mode).
    pub image: Option<String>,
    /// Allow a target that already carries a Home Assistant OS installation.
    pub reinstall: bool,
    /// Test mode: do not reboot on success, exit non-zero on failure.
    pub no_reboot: bool,
    pub help: bool,
    pub version: bool,
}

pub const USAGE: &str = "\
haos-installer - unattended Home Assistant OS installer for x86-64

USAGE:
    haos-installer [OPTIONS]

OPTIONS:
    --dry-run             Discover, download and verify the image; write nothing
    --target <DEVICE>     Install to this disk (/dev/nvme0n1, /dev/sda,
                          /dev/disk/by-id/...). Default: the only eligible disk
    --image <PATH>        Use a local haos_generic-x86-64-<version>.img.xz file
                          (offline mode: no network, no version discovery)
    --reinstall           Allow a target that already holds a Home Assistant OS
    --no-reboot           Test mode: do not reboot; exit non-zero on failure
    -h, --help            Show this help
    -V, --version         Show the version

Kernel command line equivalents (separated by spaces):
    haos.target=<device>  haos.image=<path>  haos.dry_run=1  haos.reinstall=1
    haos.no_reboot=1
";

fn take_value(
    inline: Option<String>,
    it: &mut impl Iterator<Item = String>,
    name: &str,
) -> Result<String, String> {
    match inline {
        Some(v) => Ok(v),
        None => it.next().ok_or_else(|| format!("option {name} needs a value")),
    }
}

/// Parses command line arguments (without argv[0]).
pub fn parse_args<I, S>(args: I) -> Result<Options, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut opts = Options::default();
    let mut it = args.into_iter().map(|s| s.as_ref().to_string());
    while let Some(arg) = it.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((n, v)) => (n.to_string(), Some(v.to_string())),
            None => (arg.clone(), None),
        };
        match name.as_str() {
            "--dry-run" => opts.dry_run = true,
            "--reinstall" => opts.reinstall = true,
            "--no-reboot" => opts.no_reboot = true,
            "--target" => opts.target = Some(take_value(inline, &mut it, "--target")?),
            "--image" => opts.image = Some(take_value(inline, &mut it, "--image")?),
            "-h" | "--help" => opts.help = true,
            "-V" | "--version" => opts.version = true,
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(opts)
}

/// Parses `haos.*` options from the kernel command line. Unknown keys are
/// ignored: the kernel command line also carries console=, rdinit= and
/// haos.boot.partuuid=, none of which are installer options.
pub fn parse_cmdline_options(cmdline: &str) -> Options {
    let mut o = Options::default();
    for tok in cmdline.split_whitespace() {
        let Some(rest) = tok.strip_prefix("haos.") else {
            continue;
        };
        let Some((key, val)) = rest.split_once('=') else {
            continue;
        };
        let on = matches!(val, "1" | "yes" | "true" | "on");
        match key {
            "dry_run" => o.dry_run = on,
            "reinstall" => o.reinstall = on,
            "no_reboot" => o.no_reboot = on,
            "target" if !val.is_empty() => o.target = Some(val.to_string()),
            "image" if !val.is_empty() => o.image = Some(val.to_string()),
            _ => {}
        }
    }
    o
}

/// Command line arguments win over kernel command line arguments.
pub fn merge(argv: Options, cmdline: Options) -> Options {
    Options {
        dry_run: argv.dry_run || cmdline.dry_run,
        target: argv.target.or(cmdline.target),
        image: argv.image.or(cmdline.image),
        reinstall: argv.reinstall || cmdline.reinstall,
        no_reboot: argv.no_reboot || cmdline.no_reboot,
        help: argv.help,
        version: argv.version,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Options, String> {
        parse_args(args.iter().copied())
    }

    #[test]
    fn parses_flags_and_values() {
        let o = parse(&["--dry-run", "--target", "/dev/sda", "--reinstall"]).unwrap();
        assert!(o.dry_run && o.reinstall && !o.no_reboot);
        assert_eq!(o.target.as_deref(), Some("/dev/sda"));
        assert_eq!(o.image, None);
    }

    #[test]
    fn parses_equals_form() {
        let o = parse(&["--target=/dev/nvme0n1", "--image=/mnt/haos.img.xz", "--no-reboot"]).unwrap();
        assert_eq!(o.target.as_deref(), Some("/dev/nvme0n1"));
        assert_eq!(o.image.as_deref(), Some("/mnt/haos.img.xz"));
        assert!(o.no_reboot);
    }

    #[test]
    fn rejects_unknown_and_incomplete_arguments() {
        assert!(parse(&["--wipe-everything"]).is_err());
        assert!(parse(&["--target"]).is_err());
        assert!(parse(&["--image"]).is_err());
        assert!(parse(&["positional"]).is_err());
    }

    #[test]
    fn parses_kernel_command_line() {
        let cmd = "BOOT_IMAGE=/boot/bzImage console=tty0 console=ttyS0,115200n8 rdinit=/sbin/init haos.boot.partuuid=abc haos.target=/dev/vda haos.dry_run=1 haos.no_reboot=yes";
        let o = parse_cmdline_options(cmd);
        assert_eq!(o.target.as_deref(), Some("/dev/vda"));
        assert!(o.dry_run);
        assert!(o.no_reboot);
        assert!(!o.reinstall);
        assert_eq!(o.image, None);
    }

    #[test]
    fn kernel_command_line_ignores_other_parameters() {
        let o = parse_cmdline_options("console=ttyS0 haos.unknown=1 haos.dry_run=0 haos.image=");
        assert!(!o.dry_run);
        assert_eq!(o.image, None);
    }

    #[test]
    fn argv_wins_over_cmdline() {
        let argv = parse(&["--target", "/dev/nvme0n1"]).unwrap();
        let cmd = parse_cmdline_options("haos.target=/dev/sda haos.dry_run=1");
        let m = merge(argv, cmd);
        assert_eq!(m.target.as_deref(), Some("/dev/nvme0n1"));
        assert!(m.dry_run, "cmdline flags still apply when argv does not set them");
    }

    #[test]
    fn cmdline_target_used_when_argv_has_none() {
        let argv = parse(&[]).unwrap();
        let cmd = parse_cmdline_options("haos.target=/dev/sda");
        assert_eq!(merge(argv, cmd).target.as_deref(), Some("/dev/sda"));
    }
}

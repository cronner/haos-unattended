//! The unattended install pipeline.
//!
//! Order of work (same guarantees as the original haos-installer.sh plus a
//! hard pre-write verification):
//!  1. enumerate disks and select the target (fail fast if ambiguous),
//!  2. get the image: offline `--image`, or network -> DHCP -> clock sync ->
//!     release discovery -> HEAD check -> RAM staging check -> download with
//!     retry/range-resume -> optional `.sha256` sidecar,
//!  3. verify the image completely (xz checksums, SHA256, GPT + HAOS
//!     partitions) BEFORE the target is touched,
//!  4. wipe the target ends, stream-write with bounded buffers and on-the-fly
//!     SHA256, fsync,
//!  5. BLKRRPART, check the kernel partitions and the GPT read back from the
//!     disk, read-back hash of the written range,
//!  6. best-effort `efibootmgr` boot order, summary.

use std::path::PathBuf;

use crate::console::Logger;
use crate::disk;
use crate::diskio::{self, MIB};
use crate::download::{self, hex32};
use crate::efi;
use crate::gpt;
use crate::image;
use crate::network;
use crate::offline;
use crate::release;
use crate::sysblock;
use crate::time_sync;
use crate::verify;

/// Extra RAM needed beside the image file for the download buffer and the
/// runtime (initramfs is already accounted for in MemAvailable).
const RAM_HEADROOM: u64 = 256 * MIB;

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub enum Outcome {
    Success {
        target: String,
        version: Option<String>,
        image_sha256: String,
        image_size: u64,
    },
    DryRun {
        target: String,
        version: Option<String>,
        image_sha256: String,
        image_size: u64,
    },
}

pub fn run(opts: &crate::cli::Options, log: &Logger) -> Result<Outcome, String> {
    if !diskio::is_root() {
        return Err("the installer must run as root (it writes raw block devices)".to_string());
    }

    // ---------------------------------------------------------------- disks
    let disks = sysblock::read_disks()?;
    let boot_disk = sysblock::read_boot_disk();
    log.info(&format!(
        "installer boot disk (always excluded): {}",
        boot_disk.clone().unwrap_or_else(|| "not identified".to_string())
    ));
    log.info(&format!(
        "block devices detected ({}):",
        disks.len()
    ));
    for d in &disks {
        let role = match disk::exclusion_reason(d, boot_disk.as_deref()) {
            None => "candidate".to_string(),
            Some(r) => format!("excluded: {r}"),
        };
        log.info(&format!(
            "  {}  [{}]  partitions: {}",
            d.describe(),
            role,
            d.partitions_summary()
        ));
    }
    let explicit = match &opts.target {
        Some(t) => Some(sysblock::resolve_explicit_target(t)?),
        None => None,
    };
    let choice = disk::select_target(&disks, boot_disk.as_deref(), explicit.as_deref(), opts.reinstall)?;
    if choice.explicit {
        log.info(&format!("target (explicit --target): {}", choice.disk.describe()));
    } else {
        log.info(&format!(
            "target (the only eligible internal disk): {}",
            choice.disk.describe()
        ));
    }
    if choice.existing_haos {
        log.warn(&format!(
            "target {} already carried Home Assistant OS; it will be erased (--reinstall)",
            choice.disk.path
        ));
    }
    if boot_disk.is_none() {
        log.warn("the installer boot disk could not be identified; removable and USB media are still excluded by their sysfs flags, but confirm the target above");
    }

    // ---------------------------------------------------------------- image
    // No --image: look for an offline bundle on the boot stick first. The
    // Windows creator tool can put the HAOS image in a `HAOSOFFLINE` GPT
    // partition on the same stick, so the PC needs no network at all.
    let offline_image: Option<offline::OfflineImage> = if opts.image.is_none() {
        match boot_disk.as_deref() {
            Some(bd) => offline::find_on_boot_disk(bd, log)?,
            None => None,
        }
    } else {
        None
    };
    let local_image: Option<PathBuf> = match &opts.image {
        Some(p) => Some(PathBuf::from(p)),
        None => offline_image.as_ref().map(|o| o.path.clone()),
    };
    let version: Option<String>;
    let mut official_sha: Option<[u8; 32]> = None;
    let online: bool;
    let staged: PathBuf;
    match local_image {
        Some(path) => {
            online = false;
            if !path.is_file() {
                return Err(format!("--image {}: file not found", path.display()));
            }
            let ver = image::verify_image_name(&path)?;
            if let Some(off) = &offline_image {
                if off.version != ver {
                    return Err(format!(
                        "the offline header on the stick says version {} but the copied image is {ver}",
                        off.version
                    ));
                }
                log.info(&format!(
                    "offline mode: image from the boot stick {} (HAOS version {ver} from the stick header); network and release discovery skipped",
                    path.display()
                ));
                official_sha = Some(off.sha256);
                log.info("the offline SHA256 from the stick header will be checked against the copied image");
            } else {
                log.info(&format!(
                    "offline mode: local image {} (HAOS version {ver}); network and release discovery skipped",
                    path.display()
                ));
                let sidecar = PathBuf::from(format!("{}.sha256", path.display()));
                if sidecar.is_file() {
                    let text = std::fs::read_to_string(&sidecar)
                        .map_err(|e| format!("cannot read {}: {e}", sidecar.display()))?;
                    official_sha = Some(
                        download::parse_sha256_text(&text)
                            .ok_or_else(|| format!("{} is not a valid SHA256 file", sidecar.display()))?,
                    );
                    log.info(&format!("sidecar {} found; it will be checked against the image", sidecar.display()));
                } else {
                    log.info("no .sha256 sidecar next to the local image; the xz stream checksums are verified instead");
                }
            }
            version = Some(ver);
            staged = path;
        }
        None => {
            online = true;
            let netinfo = network::ensure_network(log)?;
            log.info(&format!(
                "network ready: interface {}, address {}, gateway {}, dns {}",
                netinfo.iface,
                netinfo.ip,
                netinfo.gateway,
                if netinfo.dns.is_empty() {
                    "-".to_string()
                } else {
                    netinfo.dns.join(", ")
                }
            ));
            time_sync::sync_clock(log)?;
            let api = download::api_agent();
            log.info("release discovery: asking the stable channel...");
            let stable = match download::fetch_text(&api, release::STABLE_URL, 256 * 1024) {
                Ok(t) => release::parse_stable_channel(&t, release::HAOS_BOARD),
                Err(e) => Err(e),
            };
            let github = if stable.is_err() {
                log.warn(&format!(
                    "stable channel gave no usable version ({}); trying the GitHub releases API",
                    stable.as_ref().unwrap_err()
                ));
                match download::fetch_text(&api, release::GITHUB_LATEST_URL, 1024 * 1024) {
                    Ok(t) => release::parse_github_latest(&t, release::HAOS_BOARD),
                    Err(e) => Err(e),
                }
            } else {
                Err("not needed: the stable channel answered".to_string())
            };
            let (ver, src) = release::select_version(stable, github)?;
            log.info(&format!(
                "HAOS release selected: {ver} (source: {src}; board {})",
                release::HAOS_BOARD
            ));
            let url = release::image_url(&ver);
            log.info(&format!("image URL: {url}"));
            let dl = download::new_agent();
            let (size, ct) = download::head_info(&dl, &url)?;
            log.info(&format!(
                "remote image: {} MiB, Content-Type {ct}",
                size / MIB
            ));
            let free = diskio::free_memory_bytes()
                .ok_or_else(|| "cannot read MemAvailable from /proc/meminfo".to_string())?;
            let need = size.saturating_add(RAM_HEADROOM);
            if free < need {
                return Err(format!(
                    "not enough free RAM to stage the image before writing: need {} MiB ({} MiB image + 256 MiB headroom), MemAvailable is {} MiB. The disk was not touched.",
                    need / MIB,
                    size / MIB,
                    free / MIB
                ));
            }
            staged = PathBuf::from("/tmp/haos.img.xz");
            let _ = std::fs::remove_file(&staged);
            log.info(&format!(
                "staging image in RAM: {} ({} MiB free, {} MiB needed)",
                staged.display(),
                free / MIB,
                need / MIB
            ));
            let res = download::download(&dl, &url, &staged, Some(size), log)?;
            log.info(&format!(
                "download complete: {} MiB, sha256(.img.xz)={}",
                res.size / MIB,
                hex32(&res.sha256)
            ));
            match download::try_fetch_sha256_sidecar(&dl, &url) {
                Ok(Some(s)) => {
                    log.info("official .sha256 sidecar found; it will be checked against the image");
                    official_sha = Some(s);
                }
                Ok(None) => log.info(
                    "upstream publishes no .sha256 sidecar for this image (HTTP 404); the xz stream checksums and the computed hashes are used",
                ),
                Err(e) => log.warn(&format!(
                    "could not check for a .sha256 sidecar ({e}); the xz stream checksums and the computed hashes are used"
                )),
            }
            version = Some(ver);
        }
    }

    // ------------------------------------------- verify before touching disk
    let info = match image::inspect_xz(&staged, log) {
        Ok(i) => i,
        Err(e) => {
            if online {
                let _ = std::fs::remove_file(&staged);
            }
            return Err(e);
        }
    };
    match official_sha {
        Some(want) => {
            if want != info.xz_sha256 {
                if online {
                    let _ = std::fs::remove_file(&staged);
                }
                return Err(format!(
                    "SHA256 mismatch for the .img.xz file: official {} but the file is {}; the disk was NOT touched",
                    hex32(&want),
                    hex32(&info.xz_sha256)
                ));
            }
            log.info(&format!(
                "official SHA256 verified: {}",
                hex32(&info.xz_sha256)
            ));
        }
        None => log.info(&format!(
            "xz stream integrity verified; sha256(.img.xz)={} sha256(raw image)={}",
            hex32(&info.xz_sha256),
            hex32(&info.image_sha256)
        )),
    }
    let ver_label = version.clone().unwrap_or_else(|| "unknown".to_string());

    if opts.dry_run {
        log.info("DRY RUN: discovery, download, verification and target selection completed; no disk was written");
        log.info(&format!(
            "DRY RUN summary: would install HAOS {ver_label} (raw {} MiB, raw sha256 {}) to {} [{}]",
            info.image_size / MIB,
            hex32(&info.image_sha256),
            choice.disk.path,
            choice.disk.describe()
        ));
        return Ok(Outcome::DryRun {
            target: choice.disk.path.clone(),
            version,
            image_sha256: hex32(&info.image_sha256),
            image_size: info.image_size,
        });
    }

    // ---------------------------------------------------------------- write
    log.info(&format!(
        "erasing target {}: zeroing the first and last 16 MiB (old signatures and backup GPT)",
        choice.disk.path
    ));
    diskio::wipe_disk_edges(&choice.disk.path, choice.disk.size_bytes)?;
    let mut target_file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&choice.disk.path)
        .map_err(|e| format!("cannot open {} for writing: {e}", choice.disk.path))?;
    log.info(&format!(
        "writing HAOS {ver_label} to {}: streaming xz to disk, {} MiB raw expected",
        choice.disk.path,
        info.image_size / MIB
    ));
    let write_result = image::stream_write(&staged, &mut target_file, &info.image_sha256, info.image_size, log);
    if online {
        let _ = std::fs::remove_file(&staged);
    }
    let stats = write_result?;
    log.info(&format!(
        "write complete: {} MiB in {:.1} s ({:.1} MiB/s); the written stream hash matches the verified image",
        stats.bytes_written / MIB,
        stats.seconds,
        stats.bytes_written as f64 / MIB as f64 / stats.seconds.max(0.001)
    ));

    // ------------------------------------------------------- post-write checks
    diskio::blkrrpart(&target_file).map_err(|e| {
        format!("{e} (the data was written, but the kernel could not re-read the partition table)")
    })?;
    log.info("partition table re-read (BLKRRPART)");
    let actual = sysblock::sysfs_partition_names(&choice.disk.name, info.partitions.len() as u32);
    verify::check_partition_presence(&info.partitions, &actual)
        .map_err(|e| format!("post-write partition check failed: {e}"))?;
    for p in &info.partitions {
        let seen = actual
            .iter()
            .find(|(n, _, _)| *n == p.number)
            .and_then(|(_, _, name)| name.clone());
        log.info(&format!(
            "  partition #{}: {} ({:.2} GB){}",
            p.number,
            p.name,
            p.size_bytes() as f64 / 1e9,
            match seen {
                Some(n) => format!(" - kernel reports PARTNAME={n}"),
                None => String::new(),
            }
        ));
    }
    let on_disk = sysblock::read_gpt_partitions(&choice.disk.path)
        .map_err(|e| format!("post-write GPT re-read failed: {e}"))?;
    verify::check_gpt_layout(&info.partitions, &on_disk)
        .map_err(|e| format!("post-write GPT check failed: {e}"))?;
    log.info("expected HAOS partitions are present in sysfs and in the GPT read back from the disk");
    diskio::drop_caches(&target_file);
    log.info(&format!(
        "read-back verification of {} ({} MiB)...",
        choice.disk.path,
        info.image_size / MIB
    ));
    let read_back = image::read_back_hash(&mut target_file, info.image_size, log)?;
    if read_back != info.image_sha256 {
        return Err(format!(
            "read-back verification FAILED: disk sha256 {} != image sha256 {}; do NOT boot from this disk",
            hex32(&read_back),
            hex32(&info.image_sha256)
        ));
    }
    log.info(&format!(
        "post-write verification OK: read-back sha256 {} matches the decompressed image",
        hex32(&read_back)
    ));
    drop(target_file);

    // ------------------------------------------------- UEFI boot entry (best effort)
    let guids: Vec<String> = info.partitions.iter().map(|p| p.unique_guid.clone()).collect();
    efi::prefer_haos_boot(&choice.disk.path, &guids, log);

    // ---------------------------------------------------------------- summary
    log.raw("==================================================================");
    log.raw(" INSTALLATION SUCCEEDED");
    log.raw(&format!("   HAOS version     : {ver_label}"));
    log.raw(&format!("   target disk      : {}", choice.disk.describe()));
    log.raw(&format!(
        "   partitions       : {} ({})",
        info.partitions.len(),
        gpt::partition_names(&info.partitions)
    ));
    log.raw(&format!("   image size       : {} MiB (raw)", info.image_size / MIB));
    log.raw(&format!("   sha256 (raw)     : {}", hex32(&info.image_sha256)));
    log.raw(&format!("   sha256 (.img.xz) : {}", hex32(&info.xz_sha256)));
    log.raw("   verified         : pre-write xz + GPT check, write-stream hash, fsync, BLKRRPART, partition presence, GPT re-read, full read-back");
    log.raw("==================================================================");
    Ok(Outcome::Success {
        target: choice.disk.path.clone(),
        version,
        image_sha256: hex32(&info.image_sha256),
        image_size: info.image_size,
    })
}

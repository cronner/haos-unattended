//! Release lookup and download of the installer USB image.
//!
//! The image is taken from the latest *stable* GitHub release of the project
//! (`https://api.github.com/repos/<owner>/<name>/releases/latest`): the
//! assets `haos-installer-x86_64-usb.img` and `SHA256SUMS`. The download is
//! checked against `SHA256SUMS` and then inspected like a local file, before
//! the tool offers it for writing.
//!
//! The repository defaults to `cronner/haos-unattended` and can be changed
//! with `--repo owner/name` or the `HAOS_CREATOR_REPO` environment variable.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::image::{inspect_usb_image, UsbImageInfo};
use crate::util::{find_sha256, parse_sha256_hex, parse_sha256sums};

pub const DEFAULT_REPO: &str = "cronner/haos-unattended";
pub const USB_ASSET: &str = "haos-installer-x86_64-usb.img";
pub const SUMS_ASSET: &str = "SHA256SUMS";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseSelection {
    pub tag: String,
    pub usb_url: String,
    pub usb_size: u64,
    pub sums_url: Option<String>,
}

/// Picks the USB image (and the checksum file) from a GitHub "latest
/// release" response. Drafts and pre-releases are refused.
pub fn select_release(api: &Value) -> Result<ReleaseSelection, String> {
    let tag = api
        .get("tag_name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("The release response has no tag name.")?
        .to_string();
    if api.get("draft").and_then(Value::as_bool).unwrap_or(false) {
        return Err(format!("Release {tag} is a draft."));
    }
    if api.get("prerelease").and_then(Value::as_bool).unwrap_or(false) {
        return Err(format!("Release {tag} is a pre-release; only stable releases are used."));
    }
    let assets = api
        .get("assets")
        .and_then(Value::as_array)
        .ok_or("The release response has no assets.")?;
    let mut usb: Option<(String, u64)> = None;
    let mut sums: Option<String> = None;
    for asset in assets {
        let name = asset.get("name").and_then(Value::as_str).unwrap_or("");
        let url = asset
            .get("browser_download_url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if name == USB_ASSET {
            usb = Some((url, asset.get("size").and_then(Value::as_u64).unwrap_or(0)));
        } else if name == SUMS_ASSET {
            sums = Some(url);
        }
    }
    let (usb_url, usb_size) = usb.ok_or_else(|| format!("Release {tag} has no {USB_ASSET} asset."))?;
    if usb_url.is_empty() {
        return Err(format!("Release {tag} has no download URL for {USB_ASSET}."));
    }
    Ok(ReleaseSelection { tag, usb_url, usb_size, sums_url: sums })
}

/// Finds the checksum of `asset` in a `SHA256SUMS` file.
pub fn parse_sums_for(text: &str, asset: &str) -> Result<[u8; 32], String> {
    let sums = parse_sha256sums(text);
    let hex = find_sha256(&sums, asset)
        .ok_or_else(|| format!("{SUMS_ASSET} has no entry for {asset}."))?;
    parse_sha256_hex(&hex).ok_or_else(|| format!("{SUMS_ASSET} has an invalid checksum for {asset}."))
}

/// Where downloaded images are kept between runs.
pub fn cache_dir() -> PathBuf {
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(local).join("haos-unattended").join("cache");
    }
    std::env::temp_dir().join("haos-unattended-cache")
}

#[derive(Debug, Clone)]
pub struct Downloaded {
    pub path: PathBuf,
    pub version: String,
    pub sha256: [u8; 32],
    pub info: UsbImageInfo,
}

fn api_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(20))
        .timeout_write(Duration::from_secs(10))
        .redirects(5)
        .user_agent(&format!("haos-unattended-creator/{}", env!("CARGO_PKG_VERSION")))
        .build()
}

fn download_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(60))
        .timeout_write(Duration::from_secs(30))
        .redirects(10)
        .user_agent(&format!("haos-unattended-creator/{}", env!("CARGO_PKG_VERSION")))
        .build()
}

fn describe_ureq(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, _) => format!("HTTP {code}"),
        ureq::Error::Transport(t) => format!("{t}"),
    }
}

fn get_text(agent: &ureq::Agent, url: &str, what: &str) -> Result<String, String> {
    match agent.get(url).set("Accept", "application/vnd.github+json").call() {
        Ok(resp) => resp
            .into_string()
            .map_err(|e| format!("Could not read the {what}: {e}")),
        Err(ureq::Error::Status(404, _)) => Err(format!(
            "Not found (HTTP 404): {url}. Has a release been published yet?"
        )),
        Err(e) => Err(format!("Could not fetch the {what}: {}", describe_ureq(e))),
    }
}

/// Downloads the latest stable USB image for `repo` into `dest_dir`, checks
/// its SHA256 against the release's `SHA256SUMS`, inspects it and returns it.
pub fn download_latest(
    repo: &str,
    dest_dir: &Path,
    progress: &mut dyn FnMut(u64, u64),
    status: &mut dyn FnMut(&str),
) -> Result<Downloaded, String> {
    status("Checking the latest release on GitHub...");
    let api = api_agent();
    let api_url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let text = get_text(&api, &api_url, "latest release")?;
    let json: Value = serde_json::from_str(&text)
        .map_err(|e| format!("GitHub returned an unexpected answer: {e}"))?;
    let sel = select_release(&json)?;

    let sums_url = sel.sums_url.clone().ok_or_else(|| {
        format!("Release {} has no {SUMS_ASSET} asset, so the download cannot be verified.", sel.tag)
    })?;
    let sums_text = get_text(&api, &sums_url, "checksum file")?;
    let expected = parse_sums_for(&sums_text, USB_ASSET)?;

    fs::create_dir_all(dest_dir).map_err(|e| format!("cannot create {}: {e}", dest_dir.display()))?;
    let final_path = dest_dir.join(USB_ASSET);
    let part_path = dest_dir.join(format!("{USB_ASSET}.part"));
    let _ = fs::remove_file(&part_path);

    status(&format!("Downloading {}...", sel.tag));
    let dl = download_agent();
    let resp = dl
        .get(&sel.usb_url)
        .call()
        .map_err(|e| format!("Download failed: {}", describe_ureq(e)))?;
    let total = resp
        .header("Content-Length")
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(sel.usb_size);
    if sel.usb_size > 0 && total != sel.usb_size {
        return Err(format!(
            "The download reports {total} bytes, but the release lists {} bytes.",
            sel.usb_size
        ));
    }

    let mut reader = resp.into_reader();
    let mut file = File::create(&part_path).map_err(|e| format!("cannot create {}: {e}", part_path.display()))?;
    let mut hasher = Sha256::new();
    let mut done: u64 = 0;
    let mut buf = vec![0u8; 64 * 1024];
    progress(0, total);
    loop {
        let n = reader.read(&mut buf).map_err(|e| format!("Download interrupted: {e}"))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(|e| format!("cannot write the download: {e}"))?;
        hasher.update(&buf[..n]);
        done += n as u64;
        progress(done, total.max(done));
    }
    file.flush().map_err(|e| format!("cannot write the download: {e}"))?;
    drop(file);
    let actual: [u8; 32] = hasher.finalize().into();
    if done != total && sel.usb_size > 0 {
        let _ = fs::remove_file(&part_path);
        return Err(format!("The download ended early ({done} of {total} bytes). Try again."));
    }
    if actual != expected {
        let _ = fs::remove_file(&part_path);
        return Err(format!(
            "The downloaded image failed its SHA256 check (expected {}, got {}). The download was damaged; try again.",
            crate::util::sha256_hex(&expected),
            crate::util::sha256_hex(&actual)
        ));
    }
    status("Checking the image...");
    if let Err(e) = inspect_usb_image(&part_path) {
        let _ = fs::remove_file(&part_path);
        return Err(e);
    }
    fs::rename(&part_path, &final_path)
        .map_err(|e| format!("cannot store the image in {}: {e}", final_path.display()))?;
    let info = inspect_usb_image(&final_path)?;
    Ok(Downloaded { path: final_path, version: sel.tag, sha256: actual, info })
}

// ---------------------------------------------------------------------------
// Home Assistant OS image (offline installer option)
// ---------------------------------------------------------------------------

pub const HAOS_BOARD: &str = "generic-x86-64";
pub const HAOS_STABLE_URL: &str = "https://version.home-assistant.io/stable.json";
pub const HAOS_DOWNLOAD_BASE: &str = "https://github.com/home-assistant/operating-system/releases/download";
const HAOS_XZ_MAGIC: [u8; 6] = [0xFD, 0x37, 0x7A, 0x58, 0x5A, 0x00];

/// The downloaded Home Assistant OS image that is stored on the stick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HaosImage {
    pub version: String,
    pub path: PathBuf,
    pub size: u64,
    pub sha256: [u8; 32],
}

/// Both downloads for the offline installer.
#[derive(Debug, Clone)]
pub struct OfflineBundle {
    pub usb: Downloaded,
    pub haos: HaosImage,
}

/// Same rule as the installer: dot-separated decimal numbers, at least two
/// parts, no letters (shared with `offline.rs`).
pub fn is_valid_haos_version(v: &str) -> bool {
    crate::offline::is_valid_version(v)
}

pub fn haos_image_filename(version: &str) -> String {
    format!("haos_{HAOS_BOARD}-{version}.img.xz")
}

pub fn haos_image_url(version: &str) -> String {
    format!("{HAOS_DOWNLOAD_BASE}/{version}/{}", haos_image_filename(version))
}

/// Parses `stable.json` and returns the Home Assistant OS version of the
/// generic-x86-64 board.
pub fn parse_stable_channel(text: &str) -> Result<String, String> {
    let v: Value = serde_json::from_str(text)
        .map_err(|e| format!("The Home Assistant version service returned an unexpected answer: {e}"))?;
    let channel = v.get("channel").and_then(Value::as_str).unwrap_or("");
    if channel != "stable" {
        return Err(format!("The Home Assistant version service reports channel {channel:?}, not stable."));
    }
    let ver = v
        .get("hassos")
        .and_then(|h| h.get(HAOS_BOARD))
        .and_then(Value::as_str)
        .ok_or_else(|| format!("The Home Assistant version service lists no Home Assistant OS for {HAOS_BOARD}."))?;
    if !is_valid_haos_version(ver) {
        return Err(format!("The Home Assistant version service gave an invalid version: {ver:?}"));
    }
    Ok(ver.to_string())
}

/// Returns the version when `name` is `haos_generic-x86-64-<version>.img.xz`.
pub fn parse_haos_file_name(name: &str) -> Option<String> {
    let prefix = format!("haos_{HAOS_BOARD}-");
    let rest = name.strip_prefix(&prefix)?;
    let ver = rest.strip_suffix(".img.xz")?;
    if is_valid_haos_version(ver) {
        Some(ver.to_string())
    } else {
        None
    }
}

fn check_xz_start(f: &mut File, path: &Path) -> Result<(), String> {
    let mut magic = [0u8; 6];
    f.read_exact(&mut magic)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if magic != HAOS_XZ_MAGIC {
        return Err(format!("{} is not an .img.xz file (no xz header).", path.display()));
    }
    Ok(())
}

/// Checks a Home Assistant OS image that is already on this PC (used when the
/// tool restarts as administrator and continues with `--haos`).
pub fn load_haos_local(path: &Path) -> Result<HaosImage, String> {
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let version = parse_haos_file_name(&name).ok_or_else(|| {
        format!(
            "{} is not a Home Assistant OS image for generic-x86-64 (the file name must be haos_generic-x86-64-<version>.img.xz).",
            path.display()
        )
    })?;
    let md = fs::metadata(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if !md.is_file() || md.len() < 1024 * 1024 {
        return Err(format!("{} is too small to be a Home Assistant OS image.", path.display()));
    }
    let mut f = File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    check_xz_start(&mut f, path)?;
    drop(f);
    let sha256 = crate::util::sha256_file(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    Ok(HaosImage { version, path: path.to_path_buf(), size: md.len(), sha256 })
}

/// Finds the current Home Assistant OS version, then downloads
/// `haos_generic-x86-64-<version>.img.xz` into `dest_dir` and hashes it. A
/// cached copy of the same version is reused. The SHA256 is computed here
/// (upstream publishes no checksum file for this asset); it is stored in the
/// stick header and checked again when the stick is written and when the
/// installer boots from it.
pub fn download_haos(
    dest_dir: &Path,
    progress: &mut dyn FnMut(u64, u64),
    status: &mut dyn FnMut(&str),
) -> Result<HaosImage, String> {
    status("Checking the latest Home Assistant OS version...");
    let api = api_agent();
    let text = match api.get(HAOS_STABLE_URL).set("Accept", "application/json").call() {
        Ok(resp) => resp
            .into_string()
            .map_err(|e| format!("Could not read the Home Assistant version service: {e}"))?,
        Err(e) => {
            return Err(format!(
                "Could not fetch the Home Assistant OS version from version.home-assistant.io: {}",
                describe_ureq(e)
            ))
        }
    };
    let version = parse_stable_channel(&text)?;
    fs::create_dir_all(dest_dir).map_err(|e| format!("cannot create {}: {e}", dest_dir.display()))?;
    let filename = haos_image_filename(&version);
    let final_path = dest_dir.join(&filename);
    if final_path.is_file() {
        if let Ok(cached) = load_haos_local(&final_path) {
            if cached.version == version {
                status(&format!("Using the cached Home Assistant OS {version} image."));
                return Ok(cached);
            }
        }
        let _ = fs::remove_file(&final_path);
    }

    let url = haos_image_url(&version);
    let part_path = dest_dir.join(format!("{filename}.part"));
    let _ = fs::remove_file(&part_path);
    status(&format!("Downloading Home Assistant OS {version}..."));
    let dl = download_agent();
    let resp = dl
        .get(&url)
        .call()
        .map_err(|e| format!("The Home Assistant OS download failed: {}", describe_ureq(e)))?;
    let total = resp
        .header("Content-Length")
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(0);
    let mut reader = resp.into_reader();
    let mut file = File::create(&part_path)
        .map_err(|e| format!("cannot create {}: {e}", part_path.display()))?;
    let mut hasher = Sha256::new();
    let mut magic: Vec<u8> = Vec::with_capacity(HAOS_XZ_MAGIC.len());
    let mut done: u64 = 0;
    let mut buf = vec![0u8; 128 * 1024];
    progress(0, total);
    loop {
        let n = match reader.read(&mut buf) {
            Ok(n) => n,
            Err(e) => {
                let _ = fs::remove_file(&part_path);
                return Err(format!("The Home Assistant OS download was interrupted: {e}"));
            }
        };
        if n == 0 {
            break;
        }
        if magic.len() < HAOS_XZ_MAGIC.len() {
            let take = (HAOS_XZ_MAGIC.len() - magic.len()).min(n);
            magic.extend_from_slice(&buf[..take]);
        }
        if let Err(e) = file.write_all(&buf[..n]) {
            let _ = fs::remove_file(&part_path);
            return Err(format!("cannot write the Home Assistant OS download: {e}"));
        }
        hasher.update(&buf[..n]);
        done += n as u64;
        progress(done, total.max(done));
    }
    if let Err(e) = file.flush() {
        let _ = fs::remove_file(&part_path);
        return Err(format!("cannot write the Home Assistant OS download: {e}"));
    }
    drop(file);
    if done < 1024 * 1024 || magic[..] != HAOS_XZ_MAGIC {
        let _ = fs::remove_file(&part_path);
        return Err("The downloaded Home Assistant OS file is not a valid .img.xz image. Try again.".to_string());
    }
    if total > 0 && done != total {
        let _ = fs::remove_file(&part_path);
        return Err(format!(
            "The Home Assistant OS download ended early ({done} of {total} bytes). Try again."
        ));
    }
    let sha256: [u8; 32] = hasher.finalize().into();
    if let Err(e) = fs::rename(&part_path, &final_path) {
        let _ = fs::remove_file(&part_path);
        return Err(format!("cannot store the Home Assistant OS image in {}: {e}", final_path.display()));
    }
    Ok(HaosImage { version, path: final_path, size: done, sha256 })
}

/// Downloads the installer USB image and the latest Home Assistant OS image
/// for the offline installer option.
pub fn download_offline_bundle(
    repo: &str,
    dest_dir: &Path,
    progress: &mut dyn FnMut(u64, u64),
    status: &mut dyn FnMut(&str),
) -> Result<OfflineBundle, String> {
    let usb = download_latest(repo, dest_dir, progress, status)?;
    let haos = download_haos(dest_dir, progress, status)?;
    Ok(OfflineBundle { usb, haos })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_home_assistant_stable_channel() {
        let json = r#"{"channel":"stable","hassos":{"ova":"18.4","generic-x86-64":"18.4"},"homeassistant":{"default":"2026.12.0"}}"#;
        assert_eq!(parse_stable_channel(json).unwrap(), "18.4");
        let beta = r#"{"channel":"beta","hassos":{"generic-x86-64":"18.5"}}"#;
        assert!(parse_stable_channel(beta).unwrap_err().contains("stable"));
        let missing = r#"{"channel":"stable","hassos":{"ova":"18.4"}}"#;
        assert!(parse_stable_channel(missing).unwrap_err().contains("generic-x86-64"));
        let bad = r#"{"channel":"stable","hassos":{"generic-x86-64":"18.5.rc1"}}"#;
        assert!(parse_stable_channel(bad).unwrap_err().contains("invalid version"));
        assert!(parse_stable_channel("not json").is_err());
    }

    #[test]
    fn builds_the_home_assistant_image_name_and_url() {
        assert_eq!(haos_image_filename("18.4"), "haos_generic-x86-64-18.4.img.xz");
        assert_eq!(
            haos_image_url("18.4"),
            "https://github.com/home-assistant/operating-system/releases/download/18.4/haos_generic-x86-64-18.4.img.xz"
        );
    }

    #[test]
    fn parses_home_assistant_image_file_names() {
        assert_eq!(parse_haos_file_name("haos_generic-x86-64-18.4.img.xz").as_deref(), Some("18.4"));
        assert_eq!(parse_haos_file_name("haos_generic-x86-64-18.4.img.xz.part"), None);
        assert_eq!(parse_haos_file_name("haos_generic-aarch64-18.4.img.xz"), None);
        assert_eq!(parse_haos_file_name("haos_generic-x86-64-18.5.rc1.img.xz"), None);
        assert_eq!(parse_haos_file_name("haos-installer-x86_64-usb.img"), None);
        assert!(is_valid_haos_version("18.4"));
        assert!(!is_valid_haos_version("18"));
        assert!(!is_valid_haos_version("18.4-beta"));
    }

    #[test]
    fn loads_a_local_home_assistant_image_and_rejects_others() {
        let dir = std::env::temp_dir().join(format!("haos-source-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let mut data = vec![0u8; 1024 * 1024 + 10];
        data[0..6].copy_from_slice(&HAOS_XZ_MAGIC);

        let path = dir.join("haos_generic-x86-64-99.1.img.xz");
        std::fs::write(&path, &data).unwrap();
        let img = load_haos_local(&path).unwrap();
        assert_eq!(img.version, "99.1");
        assert_eq!(img.size, data.len() as u64);
        assert_eq!(img.sha256, crate::util::sha256_of_bytes(&data));

        let wrong_name = dir.join("other.img.xz");
        std::fs::write(&wrong_name, &data).unwrap();
        assert!(load_haos_local(&wrong_name).unwrap_err().contains("not a Home Assistant OS image"));

        let other_board = dir.join("haos_generic-aarch64-99.1.img.xz");
        std::fs::write(&other_board, &data).unwrap();
        assert!(load_haos_local(&other_board).is_err());

        let xz_name = dir.join("haos_generic-x86-64-99.2.img.xz");
        data[0] = 0;
        std::fs::write(&xz_name, &data).unwrap();
        assert!(load_haos_local(&xz_name).unwrap_err().contains("no xz header"));
        let _ = fs::remove_dir_all(&dir);
    }

    fn fixture(tag: &str, prerelease: bool, with_usb: bool) -> Value {
        let mut assets = vec![
            serde_json::json!({"name": "haos-installer-x86_64.iso", "browser_download_url": "https://example.invalid/a.iso", "size": 10}),
            serde_json::json!({"name": "SHA256SUMS", "browser_download_url": "https://example.invalid/SHA256SUMS", "size": 100}),
        ];
        if with_usb {
            assets.push(serde_json::json!({
                "name": "haos-installer-x86_64-usb.img",
                "browser_download_url": "https://example.invalid/haos-installer-x86_64-usb.img",
                "size": 69206016
            }));
        }
        serde_json::json!({
            "tag_name": tag,
            "draft": false,
            "prerelease": prerelease,
            "assets": assets
        })
    }

    #[test]
    fn selects_the_usb_image_and_checksums() {
        let sel = select_release(&fixture("v1.2.3", false, true)).unwrap();
        assert_eq!(sel.tag, "v1.2.3");
        assert_eq!(sel.usb_url, "https://example.invalid/haos-installer-x86_64-usb.img");
        assert_eq!(sel.usb_size, 69206016);
        assert_eq!(sel.sums_url.as_deref(), Some("https://example.invalid/SHA256SUMS"));
    }

    #[test]
    fn refuses_pre_releases_and_drafts() {
        let err = select_release(&fixture("v2.0.0-rc1", true, true)).unwrap_err();
        assert!(err.contains("pre-release"), "{err}");
        let mut draft = fixture("v3.0.0", false, true);
        draft["draft"] = Value::Bool(true);
        assert!(select_release(&draft).unwrap_err().contains("draft"));
    }

    #[test]
    fn refuses_a_release_without_the_usb_image() {
        let err = select_release(&fixture("v1.0.0", false, false)).unwrap_err();
        assert!(err.contains("no haos-installer-x86_64-usb.img asset"), "{err}");
    }

    #[test]
    fn refuses_a_response_without_a_tag() {
        assert!(select_release(&serde_json::json!({})).is_err());
    }

    #[test]
    fn reads_the_checksum_for_the_usb_image() {
        let good = "a".repeat(64);
        let sums = format!(
            "{good}  haos-installer-x86_64.iso\r\n{}  haos-installer-x86_64-usb.img\r\n",
            "b".repeat(64)
        );
        let got = parse_sums_for(&sums, USB_ASSET).unwrap();
        assert_eq!(crate::util::sha256_hex(&got), "b".repeat(64));
        let err = parse_sums_for(&format!("{good}  other.img\n"), USB_ASSET).unwrap_err();
        assert!(err.contains("no entry"), "{err}");
    }
}

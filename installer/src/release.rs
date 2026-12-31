//! Home Assistant OS release discovery (pure parsing and selection).
//!
//! Source of truth is the Supervisor's stable channel
//! <https://version.home-assistant.io/stable.json>, key `hassos["generic-x86-64"]`.
//! It reflects channel demotions, which the GitHub API does not. When the
//! stable channel is unreachable or silent, the GitHub releases API
//! (`/repos/home-assistant/operating-system/releases/latest`) is used, but
//! only when the release is neither draft nor pre-release and actually
//! carries the generic-x86-64 image asset.
//!
//! Image URL (same as the original haos-installer.sh):
//! <https://github.com/home-assistant/operating-system/releases/download/{version}/haos_generic-x86-64-{version}.img.xz>

use serde_json::Value;

pub const HAOS_BOARD: &str = "generic-x86-64";
pub const STABLE_URL: &str = "https://version.home-assistant.io/stable.json";
pub const GITHUB_LATEST_URL: &str =
    "https://api.github.com/repos/home-assistant/operating-system/releases/latest";
pub const RELEASE_DOWNLOAD_BASE: &str =
    "https://github.com/home-assistant/operating-system/releases/download";

/// A HAOS version such as `18.4`: dot-separated decimal numbers, at least two
/// components, no letters (so `18.5.rc1`, `18.5.dev0` or `beta` never pass).
pub fn is_valid_version(v: &str) -> bool {
    if v.is_empty() || v.len() > 32 {
        return false;
    }
    let parts: Vec<&str> = v.split('.').collect();
    parts.len() >= 2
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 5 && p.bytes().all(|b| b.is_ascii_digit()))
}

/// Name of the image asset for a version on the generic-x86-64 board.
pub fn image_filename(version: &str) -> String {
    format!("haos_{HAOS_BOARD}-{version}.img.xz")
}

/// Official download URL for a version.
pub fn image_url(version: &str) -> String {
    format!(
        "{RELEASE_DOWNLOAD_BASE}/{version}/{}",
        image_filename(version)
    )
}

fn field_str<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

/// Parses `stable.json` and returns the HAOS version of `board`.
pub fn parse_stable_channel(json: &str, board: &str) -> Result<String, String> {
    let v: Value = serde_json::from_str(json).map_err(|e| format!("stable.json is not valid JSON: {e}"))?;
    let channel = field_str(&v, "channel").unwrap_or("");
    if channel != "stable" {
        return Err(format!("stable.json reports channel {channel:?}, not \"stable\""));
    }
    let ver = v
        .get("hassos")
        .and_then(|h| h.get(board))
        .and_then(Value::as_str)
        .ok_or_else(|| format!("stable.json has no hassos version for board {board}"))?;
    if !is_valid_version(ver) {
        return Err(format!("stable.json has an invalid version {ver:?} for board {board}"));
    }
    Ok(ver.to_string())
}

/// Parses a GitHub "latest release" JSON document. Rejects drafts,
/// pre-releases, invalid tags and releases without the board's image asset.
pub fn parse_github_latest(json: &str, board: &str) -> Result<String, String> {
    let v: Value = serde_json::from_str(json).map_err(|e| format!("GitHub release JSON is invalid: {e}"))?;
    if v.get("draft").and_then(Value::as_bool).unwrap_or(false) {
        return Err("the latest GitHub release is a draft".to_string());
    }
    // Missing field counts as pre-release: fail closed.
    if v.get("prerelease").and_then(Value::as_bool).unwrap_or(true) {
        return Err("the latest GitHub release is marked pre-release".to_string());
    }
    let tag = field_str(&v, "tag_name").unwrap_or("");
    if !is_valid_version(tag) {
        return Err(format!("GitHub release tag {tag:?} is not a stable version number"));
    }
    let asset = format!("haos_{board}-{tag}.img.xz");
    let has_asset = v
        .get("assets")
        .and_then(Value::as_array)
        .map(|assets| {
            assets
                .iter()
                .any(|a| a.get("name").and_then(Value::as_str) == Some(asset.as_str()))
        })
        .unwrap_or(false);
    if !has_asset {
        return Err(format!("GitHub release {tag} has no asset {asset}"));
    }
    Ok(tag.to_string())
}

/// Chooses the version: stable channel first, GitHub API as fallback.
pub fn select_version(
    stable: Result<String, String>,
    github: Result<String, String>,
) -> Result<(String, &'static str), String> {
    match stable {
        Ok(v) => Ok((v, "stable channel (version.home-assistant.io/stable.json)")),
        Err(e1) => match github {
            Ok(v) => Ok((v, "GitHub releases API fallback")),
            Err(e2) => Err(format!(
                "could not resolve the latest stable HAOS version: stable channel: {e1}; GitHub releases API: {e2}"
            )),
        },
    }
}

#[cfg(test)]
pub(crate) fn example_stable_json() -> String {
    r#"{
        "channel": "stable",
        "homeassistant": { "generic-x86-64": "2026.12.4" },
        "hassos": {
            "ova": "18.4",
            "generic-x86-64": "18.4",
            "generic-aarch64": "18.4"
        }
    }"#
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_versions() {
        assert!(is_valid_version("18.4"));
        assert!(is_valid_version("18.4.1"));
        assert!(is_valid_version("2026.12.4"));
        assert!(!is_valid_version("18"));
        assert!(!is_valid_version(""));
        assert!(!is_valid_version("18.5.rc1"));
        assert!(!is_valid_version("18.5b0"));
        assert!(!is_valid_version("v18.4"));
        assert!(!is_valid_version("18..4"));
        assert!(!is_valid_version("18.4."));
        assert!(!is_valid_version("18.4-beta"));
        assert!(!is_valid_version("18.4\n"));
    }

    #[test]
    fn reads_stable_channel_board_not_homeassistant() {
        // "generic-x86-64" also exists under "homeassistant" (HA Core version).
        let v = parse_stable_channel(&example_stable_json(), HAOS_BOARD).unwrap();
        assert_eq!(v, "18.4");
    }

    #[test]
    fn rejects_wrong_channel_and_missing_board() {
        let beta = example_stable_json().replace("\"stable\"", "\"beta\"");
        assert!(parse_stable_channel(&beta, HAOS_BOARD).is_err());
        let mut v: Value = serde_json::from_str(&example_stable_json()).unwrap();
        v["hassos"].as_object_mut().unwrap().remove("generic-x86-64");
        let json = v.to_string();
        assert!(parse_stable_channel(&json, HAOS_BOARD).is_err());
    }

    #[test]
    fn rejects_invalid_stable_version() {
        let json = example_stable_json().replace("\"18.4\",\n            \"generic-aarch64\"", "\"18.5.rc1\",\n            \"generic-aarch64\"");
        // Only replace the generic-x86-64 entry precisely.
        let mut v: Value = serde_json::from_str(&example_stable_json()).unwrap();
        v["hassos"]["generic-x86-64"] = Value::String("18.5.rc1".into());
        let _ = json;
        assert!(parse_stable_channel(&v.to_string(), HAOS_BOARD).is_err());
    }

    #[test]
    fn rejects_malformed_json() {
        assert!(parse_stable_channel("{not json", HAOS_BOARD).is_err());
    }

    fn github_json(tag: &str, prerelease: bool, draft: bool, with_asset: bool) -> String {
        let assets = if with_asset {
            format!(
                r#"[{{"name":"haos_generic-aarch64-{tag}.img.xz"}},{{"name":"haos_generic-x86-64-{tag}.img.xz"}}]"#
            )
        } else {
            format!(r#"[{{"name":"haos_generic-aarch64-{tag}.img.xz"}}]"#)
        };
        format!(
            r#"{{"tag_name":"{tag}","prerelease":{prerelease},"draft":{draft},"assets":{assets}}}"#
        )
    }

    #[test]
    fn accepts_stable_github_release_with_asset() {
        assert_eq!(
            parse_github_latest(&github_json("18.5", false, false, true), HAOS_BOARD).unwrap(),
            "18.5"
        );
    }

    #[test]
    fn rejects_prerelease_draft_and_tag_only_releases() {
        assert!(parse_github_latest(&github_json("18.6", true, false, true), HAOS_BOARD).is_err());
        assert!(parse_github_latest(&github_json("18.6", false, true, true), HAOS_BOARD).is_err());
        assert!(parse_github_latest(&github_json("18.6", false, false, false), HAOS_BOARD).is_err());
    }

    #[test]
    fn rejects_non_version_tags_and_missing_prerelease_flag() {
        assert!(parse_github_latest(&github_json("18.6.rc1", false, false, true), HAOS_BOARD).is_err());
        let json = r#"{"tag_name":"18.6","assets":[{"name":"haos_generic-x86-64-18.6.img.xz"}]}"#;
        assert!(parse_github_latest(json, HAOS_BOARD).is_err(), "missing prerelease flag must fail closed");
    }

    #[test]
    fn selection_prefers_stable_then_falls_back() {
        let (v, src) = select_version(Ok("18.4".into()), Err("unused".into())).unwrap();
        assert_eq!(v, "18.4");
        assert!(src.contains("stable channel"));
        let (v, src) = select_version(Err("down".into()), Ok("18.5".into())).unwrap();
        assert_eq!(v, "18.5");
        assert!(src.contains("GitHub"));
        let err = select_version(Err("a".into()), Err("b".into())).unwrap_err();
        assert!(err.contains("a") && err.contains("b"));
    }

    #[test]
    fn builds_official_urls() {
        assert_eq!(
            image_filename("18.4"),
            "haos_generic-x86-64-18.4.img.xz"
        );
        assert_eq!(
            image_url("18.4"),
            "https://github.com/home-assistant/operating-system/releases/download/18.4/haos_generic-x86-64-18.4.img.xz"
        );
    }
}

//! Release update policy: installed build identity, container detection,
//! update selection and restart safety. Network fetching and process control
//! stay in the server, but every policy decision is pure and testable here.

use std::path::Path;

use serde_json::Value;

use crate::settings_ext::version_key;

pub const DEFAULT_VERSION: &str = "development";
pub const CHANNELS: [&str; 2] = ["stable", "prerelease"];

/// Validate and normalise an update channel name. Accepts the common aliases
/// `beta`/`pre`/`rc` for the prerelease channel.
pub fn validate_channel(raw: &str) -> Result<String, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "stable" | "release" => Ok("stable".into()),
        "prerelease" | "beta" | "pre" | "rc" | "nightly" => Ok("prerelease".into()),
        _ => Err(format!(
            "Choose an update channel: {}.",
            CHANNELS.join(", ")
        )),
    }
}

/// Effective update channel: `SOH_UPDATE_CHANNEL` overrides `updates.channel`;
/// invalid stored values fall back to stable rather than blocking startup.
pub fn channel(config: &Value) -> String {
    let env = std::env::var("SOH_UPDATE_CHANNEL")
        .ok()
        .and_then(|value| validate_channel(&value).ok());
    if let Some(value) = env {
        return value;
    }
    config
        .pointer("/updates/channel")
        .and_then(Value::as_str)
        .and_then(|value| validate_channel(value).ok())
        .unwrap_or_else(|| "stable".into())
}

/// A release is prerelease-only when it declares `prerelease: true` or a
/// channel other than stable/latest. The stable channel filters those out;
/// the prerelease channel accepts every release.
pub fn release_channel(release: &Value) -> &'static str {
    if release.get("prerelease").and_then(Value::as_bool) == Some(true) {
        return "prerelease";
    }
    match release
        .get("channel")
        .and_then(Value::as_str)
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("stable") | Some("latest") | None | Some("") => "stable",
        Some(_) => "prerelease",
    }
}

/// Filter a release manifest to the chosen channel while keeping every other
/// field (checksums, dates, changes) untouched.
pub fn filter_manifest(manifest: &Value, channel: &str) -> Value {
    let channel = validate_channel(channel).unwrap_or_else(|_| "stable".into());
    let mut filtered = manifest.clone();
    if let Some(object) = filtered.as_object_mut() {
        object.insert("channel".into(), Value::String(channel.clone()));
        if let Some(releases) = object.get("releases").and_then(Value::as_array) {
            let kept: Vec<Value> = releases
                .iter()
                .filter(|release| channel == "prerelease" || release_channel(release) == "stable")
                .cloned()
                .collect();
            object.insert("releases".into(), Value::Array(kept));
        }
    }
    filtered
}

/// Version reported for the running build. `STORIESONHAND_VERSION` wins so
/// container images can stamp their tag; `updates.installedVersion` gives
/// native/test harnesses an explicit override without mutating the environment.
pub fn installed_version(config: &Value) -> String {
    let env = std::env::var("STORIESONHAND_VERSION")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| version_key(value).is_some());
    if let Some(value) = env {
        return value;
    }
    config
        .pointer("/updates/installedVersion")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| version_key(value).is_some())
        .map(str::to_string)
        .unwrap_or_else(|| {
            let compiled = env!("CARGO_PKG_VERSION");
            if version_key(compiled).is_some() {
                compiled.to_string()
            } else {
                DEFAULT_VERSION.to_string()
            }
        })
}

/// Pure container detection used by `running_in_container`.
pub fn detect_container(
    env_get: impl Fn(&str) -> Option<String>,
    dockerenv_exists: bool,
    cgroup: &str,
) -> bool {
    if let Some(flag) = env_get("SOH_IN_CONTAINER") {
        match flag.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => return true,
            "0" | "false" | "no" | "off" => return false,
            _ => {}
        }
    }
    if dockerenv_exists {
        return true;
    }
    let lower = cgroup.to_ascii_lowercase();
    ["docker", "containerd", "kubepods", "libpod", "lxc", "podman"]
        .iter()
        .any(|marker| lower.contains(marker))
}

/// Whether this process is running inside a container runtime. Detection is
/// conservative and only used to avoid unsafe self-replacement of binaries.
pub fn running_in_container() -> bool {
    let dockerenv = Path::new("/.dockerenv").exists()
        || Path::new("/run/.containerenv").exists()
        || Path::new("/.containerenv").exists();
    let cgroup = std::fs::read_to_string("/proc/1/cgroup").unwrap_or_default();
    detect_container(|key| std::env::var(key).ok(), dockerenv, &cgroup)
}

/// Select the release version to install. Refuses development builds,
/// unknown versions and anything not newer than the installed version.
pub fn plan_install(
    installed: &str,
    manifest: &Value,
    requested: Option<&str>,
) -> Result<String, String> {
    let installed_key = version_key(installed.trim())
        .ok_or_else(|| "This development build cannot install a release update.".to_string())?;
    let releases = manifest
        .get("releases")
        .and_then(Value::as_array)
        .filter(|rows| !rows.is_empty())
        .ok_or_else(|| "No release update information is available. Check again first.".to_string())?;
    let target = match requested.map(str::trim).filter(|value| !value.is_empty()) {
        Some(version) => releases
            .iter()
            .find(|row| row.get("version").and_then(Value::as_str) == Some(version))
            .ok_or_else(|| "The requested version is not in the current release manifest.".to_string())?,
        None => releases
            .first()
            .ok_or_else(|| "No release update information is available.".to_string())?,
    };
    let version = target
        .get("version")
        .and_then(Value::as_str)
        .ok_or_else(|| "The release manifest has an invalid version.".to_string())?;
    let target_key = version_key(version)
        .ok_or_else(|| "The release manifest has an invalid version.".to_string())?;
    if target_key <= installed_key {
        return Err("Stories on Hand is already on this version or newer.".into());
    }
    Ok(version.to_string())
}

/// Configured updater helper. Must be an absolute path to an existing file so
/// the server never searches PATH or runs a shell string.
pub fn helper_path(
    config: &Value,
    env_get: impl Fn(&str) -> Option<String>,
) -> Option<std::path::PathBuf> {
    let raw = env_get("SOH_UPDATE_COMMAND")
        .or_else(|| {
            config
                .pointer("/updates/command")
                .and_then(Value::as_str)
                .map(str::to_string)
        })?;
    let raw = raw.trim();
    if raw.is_empty()
        || raw.len() > 1024
        || raw.contains(['\0', '\n', '\r'])
        || !Path::new(raw).is_absolute()
    {
        return None;
    }
    let path = Path::new(raw);
    if path.is_file() {
        Some(path.to_path_buf())
    } else {
        None
    }
}

/// Whether a restart action can safely stop this process expecting an external
/// supervisor to start it again. A plain native process would simply go away,
/// so native deployments need `updates.allowRestart` or `SOH_ALLOW_RESTART=1`.
pub fn restart_allowed(
    config: &Value,
    config_path: Option<&Path>,
    container: bool,
    env_get: impl Fn(&str) -> Option<String>,
) -> bool {
    if container {
        return true;
    }
    if config_path == Some(Path::new("/config/settings.json")) {
        return true;
    }
    if let Some(flag) = env_get("SOH_ALLOW_RESTART").or_else(|| env_get("SOH_SETUP_RESTART")) {
        if matches!(flag.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on") {
            return true;
        }
    }
    config
        .pointer("/updates/allowRestart")
        .and_then(Value::as_bool)
        == Some(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn container_detection_is_conservative_and_explicit() {
        assert!(detect_container(|_| None, true, ""));
        assert!(!detect_container(|_| None, false, "0::/init.scope"));
        assert!(detect_container(|_| None, false, "0::/docker/abc"));
        assert!(detect_container(
            |key| (key == "SOH_IN_CONTAINER").then(|| "1".into()),
            false,
            ""
        ));
        assert!(!detect_container(
            |key| (key == "SOH_IN_CONTAINER").then(|| "0".into()),
            true,
            "docker"
        ));
    }

    #[test]
    fn install_plan_requires_a_newer_known_release_and_semver_build() {
        let manifest = json!({"channel":"latest","releases":[
            {"version":"1.2.0","date":"2026-01-02","severity":"normal","changes":["New"]},
            {"version":"1.1.0","date":"2026-01-01","severity":"normal","changes":["Old"]}
        ]});
        assert_eq!(plan_install("1.1.0", &manifest, None).unwrap(), "1.2.0");
        assert_eq!(plan_install("1.0.0", &manifest, Some("1.1.0")).unwrap(), "1.1.0");
        assert!(plan_install("development", &manifest, None).is_err());
        assert!(plan_install("1.2.0", &manifest, None).is_err());
        assert!(plan_install("1.1.0", &manifest, Some("9.9.9")).is_err());
        assert!(plan_install("1.1.0", &json!({"releases":[]}), None).is_err());
    }

    #[test]
    fn update_channel_validation_filters_prereleases() {
        assert_eq!(validate_channel("stable").unwrap(), "stable");
        assert_eq!(validate_channel(" BETA ").unwrap(), "prerelease");
        assert_eq!(validate_channel("rc").unwrap(), "prerelease");
        assert_eq!(validate_channel("").unwrap(), "stable");
        assert!(validate_channel("nightly-maybe").is_err());
        let manifest = json!({"releases":[
            {"version":"2.0.0-beta.1","channel":"beta","prerelease":true},
            {"version":"1.9.0","channel":"latest"},
            {"version":"1.8.0"},
            {"version":"1.7.0","prerelease":true}
        ]});
        let stable = filter_manifest(&manifest, "stable");
        assert_eq!(stable["channel"], json!("stable"));
        let versions: Vec<&str> = stable["releases"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|row| row["version"].as_str())
            .collect();
        assert_eq!(versions, vec!["1.9.0", "1.8.0"]);
        assert_eq!(filter_manifest(&manifest, "prerelease")["releases"].as_array().unwrap().len(), 4);
        assert_eq!(
            channel(&json!({"updates":{"channel":"prerelease"}})),
            "prerelease"
        );
        assert_eq!(channel(&json!({"updates":{"channel":"bogus"}})), "stable");
        assert_eq!(channel(&json!({})), "stable");
        // Channel filtering composes with install planning.
        assert_eq!(plan_install("1.8.0", &stable, None).unwrap(), "1.9.0");
    }

    #[test]
    fn helper_path_must_be_existing_absolute_file() {
        let config = json!({"updates":{"command":"relative/script"}});
        assert!(helper_path(&config, |_| None).is_none());
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("update.sh");
        std::fs::write(&script, "#!/bin/sh\nexit 0\n").unwrap();
        let config = json!({"updates":{"command":script.to_string_lossy()}});
        assert_eq!(helper_path(&config, |_| None), Some(script.clone()));
        assert_eq!(
            helper_path(&config, |key| (key == "SOH_UPDATE_COMMAND").then(|| script.to_string_lossy().into_owned())),
            Some(script)
        );
    }

    #[test]
    fn restart_requires_a_supervisor_or_explicit_opt_in() {
        assert!(restart_allowed(&json!({}), None, true, |_| None));
        assert!(!restart_allowed(&json!({}), None, false, |_| None));
        assert!(restart_allowed(
            &json!({}),
            Some(Path::new("/config/settings.json")),
            false,
            |_| None
        ));
        assert!(restart_allowed(&json!({}), None, false, |key| {
            (key == "SOH_ALLOW_RESTART").then(|| "1".into())
        }));
        assert!(restart_allowed(
            &json!({"updates":{"allowRestart":true}}),
            None,
            false,
            |_| None
        ));
    }
}

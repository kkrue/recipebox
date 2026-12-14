//! Updating Recipe Box from its GitHub releases.
//!
//! Each release (tag v0.2.0) carries, besides the installer for new users:
//!   Recipe-Box-mac.zip        the Mac app (zipped with ditto)
//!   Recipe-Box-windows.exe    the Windows program on its own
//!   checksums.txt             SHA-256 of each file ("<hex>  <name>" lines)
//! The app compares the latest release with its own version, asks once, and
//! then downloads, checks the fingerprint, swaps itself and restarts. No
//! installer is run. See make-release.sh for publishing.

#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(unused_imports))]
use anyhow::{anyhow, bail, Context, Result};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// The GitHub repository releases come from.
pub const REPO: &str = "kkrue/recipebox";

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone)]
pub struct Release {
    pub version: String,
    asset_url: String,
    asset_name: String,
    checksums_url: String,
}

/// This system's file in a release.
fn asset_name() -> Option<&'static str> {
    if cfg!(target_os = "macos") {
        Some("Recipe-Box-mac.zip")
    } else if cfg!(target_os = "windows") {
        Some("Recipe-Box-windows.exe")
    } else {
        None
    }
}

/// Whether this copy should look for updates at all: not when run from a
/// build folder (a developer's copy), on systems without a release file, or
/// when RECIPEBOX_NO_UPDATE is set.
pub fn enabled() -> bool {
    if asset_name().is_none() || std::env::var_os("RECIPEBOX_NO_UPDATE").is_some() {
        return false;
    }
    let exe = std::env::current_exe().unwrap_or_default();
    !exe.components().any(|c| c.as_os_str() == "target")
}

/// "0.10.2" → [0, 10, 2], for comparing.
fn parts(v: &str) -> Vec<u64> {
    v.trim().trim_start_matches(['v', 'V']).split(['.', '-', '+']).map_while(|p| p.parse().ok()).collect()
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    let (a, b) = (parts(candidate), parts(current));
    !a.is_empty() && a > b
}

/// The release API address (RECIPEBOX_UPDATE_URL overrides it, for testing).
fn latest_url() -> String {
    std::env::var("RECIPEBOX_UPDATE_URL").unwrap_or_else(|_| format!("https://api.github.com/repos/{REPO}/releases/latest"))
}

fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent(concat!("RecipeBox/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(600))
        .build()?)
}

/// The latest release, if it's newer than this copy and has a file for this system.
pub async fn check() -> Result<Option<Release>> {
    let Some(name) = asset_name() else { return Ok(None) };
    let resp = client()?.get(latest_url()).header("Accept", "application/vnd.github+json").send().await?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None); // no releases yet
    }
    let json: serde_json::Value = resp.error_for_status()?.json().await?;
    let tag = json["tag_name"].as_str().unwrap_or_default();
    if !is_newer(tag, VERSION) || json["draft"].as_bool() == Some(true) || json["prerelease"].as_bool() == Some(true) {
        return Ok(None);
    }
    let url_of = |want: &str| {
        json["assets"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|a| a["name"].as_str() == Some(want))
            .and_then(|a| a["browser_download_url"].as_str())
            .map(String::from)
    };
    let (Some(asset_url), Some(checksums_url)) = (url_of(name), url_of("checksums.txt")) else {
        return Ok(None);
    };
    Ok(Some(Release {
        version: tag.trim_start_matches(['v', 'V']).to_string(),
        asset_url,
        asset_name: name.to_string(),
        checksums_url,
    }))
}

/// The expected SHA-256 for `name` in a checksums.txt.
fn expected_hash(checksums: &str, name: &str) -> Option<String> {
    checksums.lines().find_map(|l| {
        let mut it = l.split_whitespace();
        let hash = it.next()?;
        let file = it.next()?.trim_start_matches('*');
        (file == name && hash.len() == 64).then(|| hash.to_lowercase())
    })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Download the release, check its fingerprint, and put it in place of this
/// copy. The caller restarts the app afterwards.
pub async fn install(rel: &Release) -> Result<()> {
    let http = client()?;
    let checksums = http.get(&rel.checksums_url).send().await?.error_for_status()?.text().await?;
    let want = expected_hash(&checksums, &rel.asset_name).ok_or_else(|| anyhow!("the release has no fingerprint for {}", rel.asset_name))?;
    let bytes = http.get(&rel.asset_url).send().await?.error_for_status()?.bytes().await?;
    if hex(&Sha256::digest(&bytes)) != want {
        bail!("the download didn't match its fingerprint, so it wasn't installed");
    }
    let bytes = bytes.to_vec();
    tokio::task::spawn_blocking(move || replace_self(&bytes)).await?
}

/// Remove what an earlier update left behind (Windows keeps the old program
/// until the next start, since a running program can't be deleted).
pub fn clean_up() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::fs::remove_file(old_path(&exe));
    }
}

fn old_path(exe: &Path) -> PathBuf {
    exe.with_extension("old")
}

#[cfg(target_os = "windows")]
fn replace_self(bytes: &[u8]) -> Result<()> {
    let exe = std::env::current_exe()?;
    let old = old_path(&exe);
    let _ = std::fs::remove_file(&old);
    // A running program can be renamed, though not overwritten.
    std::fs::rename(&exe, &old).with_context(|| {
        format!("Recipe Box can't change its own folder ({}). Install the new version with its installer instead.", exe.parent().unwrap_or(&exe).display())
    })?;
    if let Err(e) = std::fs::write(&exe, bytes) {
        let _ = std::fs::rename(&old, &exe);
        return Err(e).context("couldn't write the new version");
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn replace_self(bytes: &[u8]) -> Result<()> {
    // .../Recipe Box.app/Contents/MacOS/recipebox → .../Recipe Box.app
    let exe = std::env::current_exe()?;
    let bundle = exe
        .ancestors()
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .ok_or_else(|| anyhow!("Recipe Box isn't running from an app bundle"))?
        .to_path_buf();
    let parent = bundle.parent().ok_or_else(|| anyhow!("no folder above the app"))?;
    // Unpack beside the app (same disk, so the swap is a quick rename).
    let work = parent.join(".Recipe Box update");
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).with_context(|| format!("can't write in {}", parent.display()))?;
    let zip = work.join("update.zip");
    std::fs::write(&zip, bytes)?;
    let ok = std::process::Command::new("/usr/bin/ditto").arg("-x").arg("-k").arg(&zip).arg(&work).status()?.success();
    let new = work.join("Recipe Box.app");
    if !ok || !new.join("Contents/MacOS/recipebox").exists() {
        let _ = std::fs::remove_dir_all(&work);
        bail!("the download didn't contain Recipe Box");
    }
    let old = work.join("old.app");
    std::fs::rename(&bundle, &old)?;
    if let Err(e) = std::fs::rename(&new, &bundle) {
        let _ = std::fs::rename(&old, &bundle);
        let _ = std::fs::remove_dir_all(&work);
        return Err(e).context("couldn't put the new version in place");
    }
    // The running copy keeps working from memory; the old files can go.
    let _ = std::fs::remove_dir_all(&work);
    Ok(())
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn replace_self(_bytes: &[u8]) -> Result<()> {
    bail!("updates aren't available for this system")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(is_newer("v0.2.0", "0.1.0"));
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("v1.0", "0.9.9"));
        assert!(!is_newer("v0.1.0", "0.1.0"));
        assert!(!is_newer("v0.0.9", "0.1.0"));
        assert!(!is_newer("nightly", "0.1.0"));
    }

    #[test]
    fn checksums() {
        let h = "a".repeat(64);
        let text = format!("{h}  Recipe-Box-mac.zip\n{}  *Recipe-Box-windows.exe\n", "b".repeat(64));
        assert_eq!(expected_hash(&text, "Recipe-Box-mac.zip"), Some(h));
        assert_eq!(expected_hash(&text, "Recipe-Box-windows.exe"), Some("b".repeat(64)));
        assert_eq!(expected_hash(&text, "other"), None);
    }
}

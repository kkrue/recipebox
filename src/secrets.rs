//! API keys. They never go in the recipe database (which can be shared on a
//! server) or in export files. They live in the operating system's password
//! store for the logged-in user: the macOS Keychain, Windows Credential
//! Manager, or the Secret Service keyring on Linux. If there is no password
//! store (a bare Linux setup), they go in a file in the user's own data folder
//! that only that user can read.

use std::path::PathBuf;

const SERVICE: &str = "Recipe Box";

/// Where keys go when there's no password store.
fn fallback_file() -> PathBuf {
    crate::config::data_dir().join("secrets.toml")
}

fn read_fallback() -> toml::Table {
    std::fs::read_to_string(fallback_file()).ok().and_then(|s| s.parse().ok()).unwrap_or_default()
}

fn write_fallback(t: &toml::Table) -> anyhow::Result<()> {
    let path = fallback_file();
    if t.is_empty() {
        let _ = std::fs::remove_file(&path);
        return Ok(());
    }
    let body = format!("# Recipe Box passwords and API keys (this computer has no password store). Readable only by you.\n{t}");
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&path)?;
        // In case the file already existed with looser permissions.
        f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        f.write_all(body.as_bytes())?;
    }
    #[cfg(not(unix))]
    {
        // The per-user application data folder is private to the user on Windows.
        std::fs::write(&path, body)?;
    }
    Ok(())
}

fn entry(name: &str) -> Option<keyring::Entry> {
    keyring::Entry::new(SERVICE, name).ok()
}

/// Read a key ("" if none saved).
pub fn get(name: &str) -> String {
    if let Some(Ok(v)) = entry(name).map(|e| e.get_password()) {
        return v;
    }
    read_fallback().get(name).and_then(|v| v.as_str()).unwrap_or("").to_string()
}

/// Save a key; an empty value deletes it.
pub fn set(name: &str, value: &str) -> anyhow::Result<()> {
    let value = value.trim();
    let mut file = read_fallback();
    let stored = match entry(name) {
        Some(e) if value.is_empty() => {
            let _ = e.delete_credential();
            true
        }
        Some(e) => e.set_password(value).is_ok() && e.get_password().ok().as_deref() == Some(value),
        None => false,
    };
    if stored || value.is_empty() {
        // In the password store now (or deleted): don't leave a copy in the file.
        if file.remove(name).is_some() {
            write_fallback(&file)?;
        }
    } else {
        file.insert(name.to_string(), toml::Value::String(value.to_string()));
        write_fallback(&file)?;
    }
    Ok(())
}

/// Where keys are kept on this computer, for the Settings window.
pub fn location() -> &'static str {
    if cfg!(target_os = "macos") {
        "your Mac's Keychain"
    } else if cfg!(windows) {
        "Windows Credential Manager"
    } else {
        "your keyring (or a private file if there's none)"
    }
}

/// `recipebox --check-keychain`: save, read back and delete a dummy entry to
/// show whether the password store works on this computer.
pub fn self_test() -> String {
    let probe = "selftest";
    match entry(probe).map(|e| (e.set_password("ok").is_ok() && e.get_password().ok().as_deref() == Some("ok"), e)) {
        Some((true, e)) => {
            let _ = e.delete_credential();
            format!("OK: keys will be kept in {}.", location())
        }
        _ => format!("No password store here; keys will go in {} (readable only by you).", fallback_file().display()),
    }
}

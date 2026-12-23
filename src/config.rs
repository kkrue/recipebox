//! Settings come from `recipebox.toml` in the app's data folder
//! (~/Library/Application Support/Recipe Box on a Mac), then environment
//! variables override them. Everything has a sensible default, so a missing
//! config file is fine.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct Config {
    /// sqlite://...  postgres://user:pass@host/recipes  or  mysql://user:pass@host/recipes
    pub database_url: String,
    /// Where Ollama is running.
    pub ollama_url: String,
    /// Text model used to structure and tag recipes.
    pub model: String,
    /// Vision model used to read photos/scans of recipe cards.
    pub vision_model: String,
    /// How recipes show measurements unless switched: "written", "metric", "us".
    pub measurements: String,
    /// Which AI reads recipes: "ollama" (this computer), "gemini", "claude", "openai" or "local".
    pub ai_provider: String,
    /// Gemini / Claude model ("" = pick automatically).
    pub gemini_model: String,
    pub claude_model: String,
    pub openai_model: String,
    /// API keys: held in memory only. They're stored in the system password
    /// store (see secrets.rs), never in this file or the database.
    #[serde(skip)]
    pub gemini_key: String,
    #[serde(skip)]
    pub claude_key: String,
    #[serde(skip)]
    pub openai_key: String,
    /// Whether a key is saved in the password store, so Settings can say so
    /// without opening the Keychain. Keys are only read when that AI is used.
    pub gemini_key_saved: bool,
    pub claude_key_saved: bool,
    pub openai_key_saved: bool,
    /// Another local AI server with an OpenAI-style API (LM Studio, llama.cpp,
    /// mlx-lm...): its address, model ("" = first offered), and optional key.
    pub local_url: String,
    pub local_model: String,
    #[serde(skip)]
    pub local_key: String,
    pub local_key_saved: bool,
    /// After "Not Now" on an update: don't ask again before this day (YYYY-MM-DD).
    pub update_later: String,
    /// Show Scan… in Actions. Off unless asked for: not every scanner works.
    pub scan_menu: bool,
    /// A scanner's address, if it can't be found by itself.
    pub scanner_address: String,
    /// Scan A4 instead of letter paper.
    pub scan_a4: bool,
}

/// The database address for a SQLite file. On Windows the path is written as
/// `sqlite:C:/Users/...`: a `sqlite://C:\...` address would be read as a
/// server named "C" and fail.
pub fn sqlite_url(path: &str) -> String {
    let path = path.trim();
    if cfg!(windows) || path.as_bytes().get(1) == Some(&b':') {
        format!("sqlite:{}", path.replace('\\', "/"))
    } else {
        format!("sqlite://{path}")
    }
}

/// The file path in a SQLite database address (the reverse of `sqlite_url`).
pub fn sqlite_path(url: &str) -> Option<String> {
    let rest = url.strip_prefix("sqlite://").or_else(|| url.strip_prefix("sqlite:"))?;
    let path = rest.split('?').next().unwrap_or(rest);
    Some(if cfg!(windows) { path.replace('/', "\\") } else { path.to_string() })
}

/// ~/Library/Application Support/Recipe Box (Mac), %APPDATA%\Recipe Box (Windows); created if missing.
pub fn data_dir() -> std::path::PathBuf {
    // RECIPEBOX_DATA points somewhere else (handy for testing).
    let d = match std::env::var_os("RECIPEBOX_DATA") {
        Some(p) => std::path::PathBuf::from(p),
        None => dirs::data_dir().unwrap_or_else(|| std::path::PathBuf::from(".")).join("Recipe Box"),
    };
    let _ = std::fs::create_dir_all(&d);
    d
}

impl Default for Config {
    fn default() -> Self {
        Self {
            database_url: sqlite_url(&data_dir().join("recipes.db").display().to_string()),
            ollama_url: "http://localhost:11434".into(),
            model: "llama3.1:8b".into(),
            vision_model: "llama3.2-vision".into(),
            measurements: "written".into(),
            ai_provider: "ollama".into(),
            gemini_key: String::new(),
            gemini_model: String::new(),
            claude_key: String::new(),
            openai_key: String::new(),
            openai_model: String::new(),
            gemini_key_saved: false,
            claude_key_saved: false,
            openai_key_saved: false,
            local_url: "http://localhost:1234/v1".into(),
            local_model: String::new(),
            local_key: String::new(),
            local_key_saved: false,
            claude_model: String::new(),
            update_later: String::new(),
            scan_menu: false,
            scanner_address: String::new(),
            scan_a4: false,
        }
    }
}

impl Config {
    pub fn load() -> Self {
        let mut cfg: Config = std::fs::read_to_string(data_dir().join("recipebox.toml"))
            .ok()
            .and_then(|s| match toml::from_str(&s) {
                Ok(c) => Some(c),
                Err(e) => {
                    eprintln!("warning: recipebox.toml ignored: {e}");
                    None
                }
            })
            .unwrap_or_default();

        // The database password lives in the password store, not in this file.
        // An older file may still have it in the address: move it out.
        let (bare, pw) = split_password(&cfg.database_url);
        if let Some(pw) = pw {
            if crate::secrets::set("database", &pw).is_ok() {
                cfg.database_url = join_password(&bare, &pw);
                let _ = cfg.save();
            }
        } else if needs_password(&bare) {
            let pw = crate::secrets::get("database");
            if !pw.is_empty() {
                cfg.database_url = join_password(&bare, &pw);
            }
        }
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        if let Some(v) = env("DATABASE_URL") { cfg.database_url = v; }
        if let Some(v) = env("OLLAMA_URL") { cfg.ollama_url = v; }
        if let Some(v) = env("OLLAMA_MODEL") { cfg.model = v; }
        if let Some(v) = env("OLLAMA_VISION_MODEL") { cfg.vision_model = v; }
        if let Some(v) = env("GEMINI_API_KEY") { cfg.gemini_key = v; }
        if let Some(v) = env("ANTHROPIC_API_KEY") { cfg.claude_key = v; }
        if let Some(v) = env("OPENAI_API_KEY") { cfg.openai_key = v; }
        if let Some(v) = env("RECIPEBOX_AI") { cfg.ai_provider = v; }
        cfg
    }
}

impl Config {
    /// Write the settings file (only this app writes it; the GUI is the editor).
    pub fn save(&self) -> anyhow::Result<()> {
        // Keep the database password out of the file.
        let mut on_disk = self.clone();
        let (bare, pw) = split_password(&self.database_url);
        if let Some(pw) = &pw {
            crate::secrets::set("database", pw)?;
        }
        on_disk.database_url = bare;
        let body = format!(
            "# Recipe Box settings. Edit them in the app (Settings); this file is rewritten when you save.\n# Passwords and API keys are kept in the system password store, not here.\n{}",
            toml::to_string_pretty(&on_disk)?
        );
        std::fs::write(data_dir().join("recipebox.toml"), body)?;
        Ok(())
    }
}

impl Config {
    /// Save these settings to a file for another computer. API keys and the
    /// database password are left out: they stay in this computer's password store.
    pub fn export_settings(&self, path: &std::path::Path) -> anyhow::Result<()> {
        let mut out = self.clone();
        out.database_url = split_password(&self.database_url).0;
        out.gemini_key_saved = false;
        out.claude_key_saved = false;
        out.openai_key_saved = false;
        out.local_key_saved = false;
        let body = format!(
            "# Recipe Box settings, exported to set up another computer.\n# API keys and passwords are not included; enter them again in Settings.\n{}",
            toml::to_string_pretty(&out)?
        );
        std::fs::write(path, body)?;
        Ok(())
    }

    /// Read a file made by `export_settings`.
    pub fn read_exported(path: &std::path::Path) -> anyhow::Result<Config> {
        let text = std::fs::read_to_string(path)?;
        let table: toml::Table = toml::from_str(&text).map_err(|_| anyhow::anyhow!("That isn't a Recipe Box settings file."))?;
        if !table.contains_key("database_url") || !table.contains_key("ai_provider") {
            anyhow::bail!("That isn't a Recipe Box settings file.");
        }
        let mut cfg: Config = toml::from_str(&text)?;
        cfg.database_url = split_password(&cfg.database_url).0;
        cfg.gemini_key_saved = false;
        cfg.claude_key_saved = false;
        cfg.openai_key_saved = false;
        cfg.local_key_saved = false;
        Ok(cfg)
    }
}

/// Percent-encode a user name or password for a database URL.
pub fn url_part(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub fn url_unpart(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A server database address without its password, and the password if any.
pub fn split_password(url: &str) -> (String, Option<String>) {
    if url.starts_with("sqlite") {
        return (url.to_string(), None);
    }
    match reqwest::Url::parse(url) {
        Ok(mut u) => match u.password().map(url_unpart) {
            Some(pw) if !pw.is_empty() => {
                let _ = u.set_password(None);
                (u.to_string(), Some(pw))
            }
            _ => (url.to_string(), None),
        },
        Err(_) => (url.to_string(), None),
    }
}

/// A server address with a user name but no password: the password is in the store.
fn needs_password(url: &str) -> bool {
    !url.starts_with("sqlite") && reqwest::Url::parse(url).is_ok_and(|u| !u.username().is_empty() && u.password().is_none())
}

fn join_password(url: &str, pw: &str) -> String {
    match reqwest::Url::parse(url) {
        Ok(mut u) if !u.username().is_empty() && u.password().is_none() => {
            let _ = u.set_password(Some(&url_part(pw)));
            u.to_string()
        }
        _ => url.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn password_split() {
        let (bare, pw) = split_password("postgres://kurt:p%40ss%20w@nas:5432/recipes");
        assert_eq!(bare, "postgres://kurt@nas:5432/recipes");
        assert_eq!(pw.as_deref(), Some("p@ss w"));
        assert_eq!(join_password(&bare, "p@ss w"), "postgres://kurt:p%40ss%20w@nas:5432/recipes");
        assert_eq!(split_password("sqlite:///x/recipes.db").1, None);
    }

    #[test]
    fn settings_file_round_trip() {
        let dir = std::env::temp_dir().join(format!("rb-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.toml");
        let mut c = Config::default();
        c.database_url = "postgres://recipebox:secret@nas:5432/recipes".into();
        c.ai_provider = "gemini".into();
        c.gemini_model = "gemini-3.8-flash".into();
        c.gemini_key = "KEY".into();
        c.gemini_key_saved = true;
        c.export_settings(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("secret") && !text.contains("KEY"), "no passwords or keys in the file");
        let back = Config::read_exported(&path).unwrap();
        assert_eq!(back.database_url, "postgres://recipebox@nas:5432/recipes");
        assert_eq!(back.ai_provider, "gemini");
        assert_eq!(back.gemini_model, "gemini-3.8-flash");
        assert!(!back.gemini_key_saved);
        std::fs::write(&path, "title = 'not settings'").unwrap();
        assert!(Config::read_exported(&path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The database library must read a Windows path back exactly.
    #[test]
    fn windows_sqlite_address() {
        use sqlx::any::AnyConnectOptions;
        use sqlx::sqlite::SqliteConnectOptions;
        let read = |url: &str| -> Result<String, String> {
            let any: AnyConnectOptions = url.parse().map_err(|e: sqlx::Error| e.to_string())?;
            let o = SqliteConnectOptions::try_from(&any).map_err(|e| e.to_string())?;
            Ok(o.get_filename().display().to_string())
        };
        let url = sqlite_url(r"C:\Users\Mom\AppData\Roaming\Recipe Box\recipes.db");
        assert_eq!(url, "sqlite:C:/Users/Mom/AppData/Roaming/Recipe Box/recipes.db");
        assert_eq!(read(&format!("{url}?mode=rwc")).unwrap(), "C:/Users/Mom/AppData/Roaming/Recipe Box/recipes.db");
        // The old form doesn't work, which is why sqlite_url exists.
        assert!(read(r"sqlite://C:\Users\Mom\recipes.db?mode=rwc").is_err());
        // Mac and Linux paths are unchanged.
        assert_eq!(sqlite_url("/Users/kurt/Library/Application Support/Recipe Box/recipes.db"), "sqlite:///Users/kurt/Library/Application Support/Recipe Box/recipes.db");
        assert_eq!(sqlite_path("sqlite:///x/y z/recipes.db?mode=rwc").as_deref(), Some("/x/y z/recipes.db"));
    }
}

//! Storage. Uses sqlx's "Any" driver so the same code talks to SQLite (default,
//! a local file), PostgreSQL, or MySQL/MariaDB, chosen by the URL in the
//! config. Photos and original files are stored as BLOBs so a server database
//! holds everything a viewer on another machine needs.
//!
//! SQL is written with `?` placeholders; for PostgreSQL they're rewritten to
//! `$1, $2, ...` by `q()`.

use anyhow::{bail, Result};
use sqlx::any::{install_default_drivers, AnyPoolOptions, AnyQueryResult, AnyRow};
use sqlx::{AnyPool, Row};

use crate::model::*;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Sqlite,
    MySql,
    Postgres,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Sqlite => "SQLite",
            Kind::MySql => "MySQL",
            Kind::Postgres => "PostgreSQL",
        }
    }
}

#[derive(Clone)]
pub struct Db {
    pub pool: AnyPool,
    pub kind: Kind,
}

/// Something waiting in the import queue.
/// Fingerprint of a file's contents (hex SHA-256).
pub fn file_hash(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// One recipe as the duplicate check sees it.
#[derive(Clone, Debug, Default)]
pub struct Identity {
    pub id: i64,
    pub title: String,
    pub source_url: String,
    /// SHA-256 of the file it came from (kept after the file itself is dropped).
    pub hash: String,
    /// The text pulled from the document.
    pub text: String,
}

pub struct QueuedItem {
    pub id: i64,
    pub origin: String, // "upload" | "web" | "text" | "manual"
    pub source_url: String,
    pub original_name: String,
    pub original: Option<Vec<u8>>,
    pub raw_text: String,
}

fn now() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

fn s(row: &AnyRow, col: &str) -> String {
    // MySQL TEXT columns arrive as bytes through the Any driver; accept both.
    match row.try_get::<Option<String>, _>(col) {
        Ok(v) => v.unwrap_or_default(),
        Err(_) => row
            .try_get::<Option<Vec<u8>>, _>(col)
            .ok()
            .flatten()
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default(),
    }
}

fn i(row: &AnyRow, col: &str) -> i64 {
    row.try_get::<Option<i64>, _>(col)
        .ok()
        .flatten()
        .or_else(|| row.try_get::<Option<i32>, _>(col).ok().flatten().map(i64::from))
        .unwrap_or_default()
}

/// Site address for display: "https://www.allrecipes.com/x" -> "allrecipes.com"
pub fn domain_of(url: &str) -> String {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_string()))
        .unwrap_or_default()
}

/// What lists of recipes show; finish it with WHERE.
const SUMMARY: &str = "SELECT r.id, r.title, r.description, r.category, r.cuisine, r.updated_at, r.status, r.error, r.ingredients, r.stub,
   (SELECT p.id FROM photos p WHERE p.recipe_id = r.id ORDER BY p.is_cover DESC, p.step DESC, p.id LIMIT 1) AS cover
 FROM recipes r";

fn summary(r: &sqlx::any::AnyRow) -> RecipeSummary {
    RecipeSummary {
        id: i(r, "id"),
        title: s(r, "title"),
        description: s(r, "description"),
        category: s(r, "category"),
        cuisine: s(r, "cuisine"),
        cover_photo: Some(i(r, "cover")).filter(|&c| c > 0),
        updated_at: s(r, "updated_at"),
        status: s(r, "status"),
        error: s(r, "error"),
        ingredient_names: crate::units::ingredient_names(&s(r, "ingredients")),
        stub: i(r, "stub") != 0,
    }
}

pub const USER_ENTERED: &str = "User-entered";

impl Db {
    pub async fn connect(url: &str) -> Result<Self> {
        install_default_drivers();
        let (kind, url) = if url.starts_with("sqlite:") {
            let u = if url.contains("mode=") {
                url.to_string()
            } else if url.contains('?') {
                format!("{url}&mode=rwc")
            } else {
                format!("{url}?mode=rwc")
            };
            (Kind::Sqlite, u)
        } else if url.starts_with("mysql:") || url.starts_with("mariadb:") {
            (Kind::MySql, url.replacen("mariadb:", "mysql:", 1))
        } else if url.starts_with("postgres:") || url.starts_with("postgresql:") {
            (Kind::Postgres, url.to_string())
        } else {
            bail!("database_url must start with sqlite:, postgres:, or mysql: (got {url})");
        };
        let pool = Self::open_pool(&url, kind).await?;
        let db = Db { pool, kind };
        db.migrate().await?;
        db.drop_processed_originals().await?;
        Ok(db)
    }

    /// Open the connection pool. The first time a Mac app reaches a server on
    /// the home network, macOS asks whether it may; until that's answered the
    /// connection fails with "no route to host". So on a Mac, that error gets
    /// more tries for a while (time to click Allow) before giving up with a
    /// hint about where the permission lives.
    async fn open_pool(url: &str, kind: Kind) -> Result<sqlx::AnyPool> {
        let open = || AnyPoolOptions::new().max_connections(5).acquire_timeout(std::time::Duration::from_secs(10)).connect(url);
        let mut waited = 0;
        loop {
            match open().await {
                Ok(p) => return Ok(p),
                Err(e) if kind != Kind::Sqlite && cfg!(target_os = "macos") && looks_like_local_network_block(&e.to_string()) => {
                    if waited >= 40 {
                        bail!(
                            "{e}\n\nmacOS may be blocking Recipe Box from your home network. Allow it in the prompt, \
                             or in System Settings → Privacy & Security → Local Network, then try again."
                        );
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                    waited += 2;
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Rewrite `?` placeholders for PostgreSQL.
    fn q(&self, sql: &str) -> String {
        if self.kind != Kind::Postgres {
            return sql.to_string();
        }
        let mut out = String::with_capacity(sql.len() + 16);
        let mut n = 0;
        for c in sql.chars() {
            if c == '?' {
                n += 1;
                out.push('$');
                out.push_str(&n.to_string());
            } else {
                out.push(c);
            }
        }
        out
    }

    async fn exec(&self, sql: &str) -> Result<AnyQueryResult> {
        Ok(sqlx::query(&self.q(sql)).execute(&self.pool).await?)
    }

    async fn migrate(&self) -> Result<()> {
        let stmts: Vec<&str> = match self.kind {
            Kind::Sqlite => vec![
                "CREATE TABLE IF NOT EXISTS recipes (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    title TEXT NOT NULL, description TEXT NOT NULL, category TEXT NOT NULL,
                    cuisine TEXT NOT NULL, tags TEXT NOT NULL, source TEXT NOT NULL,
                    source_url TEXT NOT NULL, facts TEXT NOT NULL, ingredients TEXT NOT NULL,
                    instructions TEXT NOT NULL, notes TEXT NOT NULL, raw_text TEXT NOT NULL,
                    original_name TEXT NOT NULL, original_mime TEXT NOT NULL, original_blob BLOB,
                    parsed_by TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
                    status TEXT NOT NULL DEFAULT 'ready', error TEXT NOT NULL DEFAULT '',
                    origin TEXT NOT NULL DEFAULT '', uid TEXT NOT NULL DEFAULT '')",
                "CREATE TABLE IF NOT EXISTS photos (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    recipe_id INTEGER NOT NULL, mime TEXT NOT NULL, data BLOB NOT NULL,
                    is_cover INTEGER NOT NULL, created_at TEXT NOT NULL)",
                "CREATE INDEX IF NOT EXISTS photos_recipe ON photos(recipe_id)",
                "CREATE TABLE IF NOT EXISTS settings (k TEXT PRIMARY KEY, v TEXT NOT NULL)",
                "CREATE TABLE IF NOT EXISTS plans (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL,
                    units TEXT NOT NULL DEFAULT '', created_at TEXT NOT NULL)",
                "CREATE TABLE IF NOT EXISTS plan_recipes (id INTEGER PRIMARY KEY AUTOINCREMENT,
                    plan_id INTEGER NOT NULL, recipe_id INTEGER NOT NULL)",
                "CREATE TABLE IF NOT EXISTS shopping (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL,
                    item_key TEXT NOT NULL, quantity TEXT NOT NULL, sources TEXT NOT NULL, added_at TEXT NOT NULL)",
            ],
            Kind::Postgres => vec![
                "CREATE TABLE IF NOT EXISTS recipes (
                    id BIGSERIAL PRIMARY KEY,
                    title TEXT NOT NULL, description TEXT NOT NULL, category TEXT NOT NULL,
                    cuisine TEXT NOT NULL, tags TEXT NOT NULL, source TEXT NOT NULL,
                    source_url TEXT NOT NULL, facts TEXT NOT NULL, ingredients TEXT NOT NULL,
                    instructions TEXT NOT NULL, notes TEXT NOT NULL, raw_text TEXT NOT NULL,
                    original_name TEXT NOT NULL, original_mime TEXT NOT NULL, original_blob BYTEA,
                    parsed_by TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
                    status TEXT NOT NULL DEFAULT 'ready', error TEXT NOT NULL DEFAULT '',
                    origin TEXT NOT NULL DEFAULT '', uid TEXT NOT NULL DEFAULT '')",
                "CREATE TABLE IF NOT EXISTS photos (
                    id BIGSERIAL PRIMARY KEY,
                    recipe_id BIGINT NOT NULL, mime TEXT NOT NULL, data BYTEA NOT NULL,
                    is_cover BIGINT NOT NULL, created_at TEXT NOT NULL)",
                "CREATE INDEX IF NOT EXISTS photos_recipe ON photos(recipe_id)",
                "CREATE TABLE IF NOT EXISTS settings (k TEXT PRIMARY KEY, v TEXT NOT NULL)",
                "CREATE TABLE IF NOT EXISTS plans (id BIGSERIAL PRIMARY KEY, name TEXT NOT NULL,
                    units TEXT NOT NULL DEFAULT '', created_at TEXT NOT NULL)",
                "CREATE TABLE IF NOT EXISTS plan_recipes (id BIGSERIAL PRIMARY KEY,
                    plan_id BIGINT NOT NULL, recipe_id BIGINT NOT NULL)",
                "CREATE TABLE IF NOT EXISTS shopping (id BIGSERIAL PRIMARY KEY, name TEXT NOT NULL,
                    item_key TEXT NOT NULL, quantity TEXT NOT NULL, sources TEXT NOT NULL, added_at TEXT NOT NULL)",
            ],
            Kind::MySql => vec![
                "CREATE TABLE IF NOT EXISTS recipes (
                    id BIGINT AUTO_INCREMENT PRIMARY KEY,
                    title VARCHAR(500) NOT NULL, description TEXT NOT NULL,
                    category VARCHAR(200) NOT NULL, cuisine VARCHAR(200) NOT NULL,
                    tags TEXT NOT NULL, source TEXT NOT NULL, source_url TEXT NOT NULL,
                    facts TEXT NOT NULL, ingredients MEDIUMTEXT NOT NULL,
                    instructions MEDIUMTEXT NOT NULL, notes MEDIUMTEXT NOT NULL,
                    raw_text MEDIUMTEXT NOT NULL, original_name VARCHAR(500) NOT NULL,
                    original_mime VARCHAR(200) NOT NULL, original_blob LONGBLOB,
                    parsed_by VARCHAR(200) NOT NULL,
                    created_at VARCHAR(40) NOT NULL, updated_at VARCHAR(40) NOT NULL,
                    status VARCHAR(20) NOT NULL DEFAULT 'ready',
                    error VARCHAR(2000) NOT NULL DEFAULT '',
                    origin VARCHAR(20) NOT NULL DEFAULT '',
                    uid VARCHAR(40) NOT NULL DEFAULT ''
                 ) CHARACTER SET utf8mb4",
                "CREATE TABLE IF NOT EXISTS photos (
                    id BIGINT AUTO_INCREMENT PRIMARY KEY,
                    recipe_id BIGINT NOT NULL, mime VARCHAR(100) NOT NULL, data LONGBLOB NOT NULL,
                    is_cover BIGINT NOT NULL, created_at VARCHAR(40) NOT NULL,
                    INDEX photos_recipe (recipe_id))",
                "CREATE TABLE IF NOT EXISTS settings (k VARCHAR(64) PRIMARY KEY, v TEXT NOT NULL) CHARACTER SET utf8mb4",
                "CREATE TABLE IF NOT EXISTS plans (id BIGINT AUTO_INCREMENT PRIMARY KEY, name VARCHAR(300) NOT NULL,
                    units VARCHAR(10) NOT NULL DEFAULT '', created_at VARCHAR(40) NOT NULL) CHARACTER SET utf8mb4",
                "CREATE TABLE IF NOT EXISTS plan_recipes (id BIGINT AUTO_INCREMENT PRIMARY KEY,
                    plan_id BIGINT NOT NULL, recipe_id BIGINT NOT NULL)",
                "CREATE TABLE IF NOT EXISTS shopping (id BIGINT AUTO_INCREMENT PRIMARY KEY, name VARCHAR(300) NOT NULL,
                    item_key VARCHAR(300) NOT NULL, quantity VARCHAR(500) NOT NULL, sources TEXT NOT NULL,
                    added_at VARCHAR(40) NOT NULL) CHARACTER SET utf8mb4",
            ],
        };
        for st in stmts {
            self.exec(st).await?;
        }

        // Upgrade databases made by the first version (no queue columns).
        if self.exec("SELECT status FROM recipes WHERE 1 = 0").await.is_err() {
            let (status, error, origin) = match self.kind {
                Kind::MySql => (
                    "VARCHAR(20) NOT NULL DEFAULT 'ready'",
                    "VARCHAR(2000) NOT NULL DEFAULT ''",
                    "VARCHAR(20) NOT NULL DEFAULT ''",
                ),
                _ => ("TEXT NOT NULL DEFAULT 'ready'", "TEXT NOT NULL DEFAULT ''", "TEXT NOT NULL DEFAULT ''"),
            };
            self.exec(&format!("ALTER TABLE recipes ADD COLUMN status {status}")).await?;
            self.exec(&format!("ALTER TABLE recipes ADD COLUMN error {error}")).await?;
            self.exec(&format!("ALTER TABLE recipes ADD COLUMN origin {origin}")).await?;
            // Old rows: work out where they came from; the old default source
            // (file name / "Pasted text") becomes "User-entered".
            self.exec("UPDATE recipes SET origin = 'web' WHERE source_url <> ''").await?;
            self.exec("UPDATE recipes SET origin = 'text' WHERE origin = '' AND original_name = 'pasted.txt'").await?;
            self.exec("UPDATE recipes SET origin = 'upload' WHERE origin = ''").await?;
            sqlx::query(&self.q(
                "UPDATE recipes SET source = ? WHERE origin <> 'web' AND (source = original_name OR source = 'Pasted text' OR source = '')",
            ))
            .bind(USER_ENTERED)
            .execute(&self.pool)
            .await?;
        }
        // Version 3: a permanent id per recipe so files can move between databases.
        if self.exec("SELECT uid FROM recipes WHERE 1 = 0").await.is_err() {
            let col = if self.kind == Kind::MySql { "VARCHAR(40) NOT NULL DEFAULT ''" } else { "TEXT NOT NULL DEFAULT ''" };
            self.exec(&format!("ALTER TABLE recipes ADD COLUMN uid {col}")).await?;
        }
        // Version 4: per-recipe measurement choice ('' = app default, 'metric', 'us').
        if self.exec("SELECT units FROM recipes WHERE 1 = 0").await.is_err() {
            let col = if self.kind == Kind::MySql { "VARCHAR(10) NOT NULL DEFAULT ''" } else { "TEXT NOT NULL DEFAULT ''" };
            self.exec(&format!("ALTER TABLE recipes ADD COLUMN units {col}")).await?;
        }
        // Version 5: fingerprint of the original file, for spotting duplicates
        // after the file itself has been thrown away.
        if self.exec("SELECT original_hash FROM recipes WHERE 1 = 0").await.is_err() {
            let col = if self.kind == Kind::MySql { "VARCHAR(64) NOT NULL DEFAULT ''" } else { "TEXT NOT NULL DEFAULT ''" };
            self.exec(&format!("ALTER TABLE recipes ADD COLUMN original_hash {col}")).await?;
        }
        // Version 6: step-by-step photos (0 = an ordinary photo, not tied to a step).
        if self.exec("SELECT step FROM photos WHERE 1 = 0").await.is_err() {
            let col = if self.kind == Kind::Sqlite { "INTEGER NOT NULL DEFAULT 0" } else { "BIGINT NOT NULL DEFAULT 0" };
            self.exec(&format!("ALTER TABLE photos ADD COLUMN step {col}")).await?;
        }
        // Version 7: the recycle bin. A deleted recipe has status 'deleted'; it
        // remembers when, and what its status was, so it can be put back.
        if self.exec("SELECT deleted_at FROM recipes WHERE 1 = 0").await.is_err() {
            let col = if self.kind == Kind::MySql { "VARCHAR(32) NOT NULL DEFAULT ''" } else { "TEXT NOT NULL DEFAULT ''" };
            self.exec(&format!("ALTER TABLE recipes ADD COLUMN deleted_at {col}")).await?;
            self.exec(&format!("ALTER TABLE recipes ADD COLUMN prev_status {col}")).await?;
        }
        // Version 8: recipe stubs (1 = incomplete on purpose).
        if self.exec("SELECT stub FROM recipes WHERE 1 = 0").await.is_err() {
            let col = if self.kind == Kind::Sqlite { "INTEGER NOT NULL DEFAULT 0" } else { "BIGINT NOT NULL DEFAULT 0" };
            self.exec(&format!("ALTER TABLE recipes ADD COLUMN stub {col}")).await?;
        }
        let missing: Vec<i64> = sqlx::query("SELECT id FROM recipes WHERE uid = ''")
            .fetch_all(&self.pool)
            .await?
            .iter()
            .map(|r| i(r, "id"))
            .collect();
        for id in missing {
            sqlx::query(&self.q("UPDATE recipes SET uid = ? WHERE id = ?"))
                .bind(uuid::Uuid::new_v4().to_string())
                .bind(id)
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    /// Original documents are only needed until a recipe is processed (Re-run AI
    /// works from the extracted text). Throw away the ones no longer needed and,
    /// on SQLite, give the space back.
    pub async fn drop_processed_originals(&self) -> Result<u64> {
        // Fingerprint any stored original that doesn't have one yet, before it goes.
        let rows = sqlx::query("SELECT id, original_blob FROM recipes WHERE original_hash = '' AND original_blob IS NOT NULL")
            .fetch_all(&self.pool)
            .await?;
        for r in rows {
            if let Ok(Some(b)) = r.try_get::<Option<Vec<u8>>, _>("original_blob") {
                sqlx::query(&self.q("UPDATE recipes SET original_hash=? WHERE id=?")).bind(file_hash(&b)).bind(i(&r, "id")).execute(&self.pool).await?;
            }
        }
        let n = sqlx::query("UPDATE recipes SET original_blob = NULL WHERE status = 'ready' AND raw_text <> '' AND original_blob IS NOT NULL")
            .execute(&self.pool)
            .await?
            .rows_affected();
        if n > 0 && self.kind == Kind::Sqlite {
            let _ = self.exec("VACUUM").await;
        }
        Ok(n)
    }

    async fn last_id(&self, res: AnyQueryResult, table: &str) -> Result<i64> {
        match res.last_insert_id().filter(|&id| id > 0) {
            Some(id) => Ok(id),
            None => {
                let row = sqlx::query(&format!("SELECT MAX(id) AS id FROM {table}")).fetch_one(&self.pool).await?;
                Ok(i(&row, "id"))
            }
        }
    }

    /// Run an INSERT and return the new row's id on every backend.
    async fn insert_returning(&self, sql: &str, binds: Vec<Bind>, table: &str) -> Result<i64> {
        let sql = if self.kind == Kind::Postgres { format!("{sql} RETURNING id") } else { sql.to_string() };
        let sql = self.q(&sql);
        let mut query = sqlx::query(&sql);
        for b in binds {
            query = match b {
                Bind::S(v) => query.bind(v),
                Bind::I(v) => query.bind(v),
                Bind::B(v) => query.bind(v),
            };
        }
        if self.kind == Kind::Postgres {
            let row = query.fetch_one(&self.pool).await?;
            Ok(i(&row, "id"))
        } else {
            let res = query.execute(&self.pool).await?;
            self.last_id(res, table).await
        }
    }

    // ---------- import queue ----------

    /// Add an item to the import queue. Returns its recipe id; the row shows
    /// in the list right away with status "queued".
    pub async fn enqueue(&self, origin: &str, title: &str, source_url: &str, original_name: &str, original: Option<Vec<u8>>, raw_text: &str) -> Result<i64> {
        let t = now();
        let source = if origin == "web" { source_url.to_string() } else { USER_ENTERED.to_string() };
        let hash = original.as_deref().map(file_hash).unwrap_or_default();
        self.insert_returning(
            "INSERT INTO recipes (title, description, category, cuisine, tags, source, source_url,
               facts, ingredients, instructions, notes, raw_text, original_name, original_mime,
               original_blob, parsed_by, created_at, updated_at, status, error, origin, uid, original_hash)
             VALUES (?,'','','','',?,?,'[]','','','',?,?,?,?,'',?,?,'queued','',?,?,?)",
            vec![
                Bind::S(title.into()),
                Bind::S(source),
                Bind::S(source_url.into()),
                Bind::S(raw_text.into()),
                Bind::S(original_name.into()),
                Bind::S(crate::extract::mime_for(original_name).into()),
                Bind::B(original),
                Bind::S(t.clone()),
                Bind::S(t),
                Bind::S(origin.into()),
                Bind::S(uuid::Uuid::new_v4().to_string()),
                Bind::S(hash),
            ],
            "recipes",
        )
        .await
    }

    /// Store a recipe typed in by hand, as typed.
    pub async fn insert_ready(&self, d: &Draft) -> Result<i64> {
        let t = now();
        self.insert_returning(
            "INSERT INTO recipes (title, description, category, cuisine, tags, source, source_url,
               facts, ingredients, instructions, notes, raw_text, original_name, original_mime,
               original_blob, parsed_by, created_at, updated_at, status, error, origin, uid, original_hash)
             VALUES (?,?,?,?,?,?,'',?,?,?,?,'','','',NULL,'typed in',?,?,'ready','','manual',?,'')",
            vec![
                Bind::S(d.title.clone()),
                Bind::S(d.description.clone()),
                Bind::S(d.category.clone()),
                Bind::S(d.cuisine.clone()),
                Bind::S(join_tags(&d.tags)),
                Bind::S(USER_ENTERED.into()),
                Bind::S(serde_json::to_string(&d.facts)?),
                Bind::S(d.ingredients.clone()),
                Bind::S(d.instructions.clone()),
                Bind::S(d.notes.clone()),
                Bind::S(t.clone()),
                Bind::S(t),
                Bind::S(uuid::Uuid::new_v4().to_string()),
            ],
            "recipes",
        )
        .await
    }

    pub async fn updated_at(&self, id: i64) -> Result<String> {
        let row = sqlx::query(&self.q("SELECT updated_at FROM recipes WHERE id = ?")).bind(id).fetch_one(&self.pool).await?;
        Ok(s(&row, "updated_at"))
    }

    /// Claim the oldest queued item (marks it "processing").
    pub async fn next_queued(&self) -> Result<Option<QueuedItem>> {
        let Some(row) = sqlx::query(&self.q(
            "SELECT id, origin, source_url, original_name, original_blob, raw_text FROM recipes
             WHERE status = 'queued' ORDER BY id LIMIT 1",
        ))
        .fetch_optional(&self.pool)
        .await?
        else {
            return Ok(None);
        };
        let item = QueuedItem {
            id: i(&row, "id"),
            origin: s(&row, "origin"),
            source_url: s(&row, "source_url"),
            original_name: s(&row, "original_name"),
            original: row.try_get::<Option<Vec<u8>>, _>("original_blob").ok().flatten(),
            raw_text: s(&row, "raw_text"),
        };
        sqlx::query(&self.q("UPDATE recipes SET status = 'processing', error = '' WHERE id = ?"))
            .bind(item.id)
            .execute(&self.pool)
            .await?;
        Ok(Some(item))
    }

    /// Store the processed recipe. Keeps whatever Source the user typed.
    pub async fn finish(&self, id: i64, d: &Draft, raw_text: &str, parsed_by: &str) -> Result<()> {
        sqlx::query(&self.q(
            "UPDATE recipes SET title=?, description=?, category=?, cuisine=?, tags=?, facts=?,
               ingredients=?, instructions=?, notes=?, raw_text=?, parsed_by=?, updated_at=?,
               status=CASE WHEN status = 'deleted' THEN 'deleted' ELSE 'ready' END,
               prev_status=CASE WHEN status = 'deleted' THEN 'ready' ELSE prev_status END,
               error='', original_blob=NULL WHERE id=?",
        ))
        .bind(&d.title)
        .bind(&d.description)
        .bind(&d.category)
        .bind(&d.cuisine)
        .bind(join_tags(&d.tags))
        .bind(serde_json::to_string(&d.facts)?)
        .bind(&d.ingredients)
        .bind(&d.instructions)
        .bind(&d.notes)
        .bind(raw_text)
        .bind(parsed_by)
        .bind(now())
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn fail(&self, id: i64, error: &str) -> Result<()> {
        let error: String = error.chars().take(1900).collect();
        sqlx::query(&self.q("UPDATE recipes SET status='failed', error=? WHERE id=? AND status <> 'deleted'"))
            .bind(error)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Take a recipe out of the queue with its contents as they are, and a
    /// note saying why (or none).
    pub async fn keep(&self, id: i64, note: &str) -> Result<()> {
        let note: String = note.chars().take(1900).collect();
        sqlx::query(&self.q(
            "UPDATE recipes SET status=CASE WHEN status = 'deleted' THEN 'deleted' ELSE 'ready' END,
               prev_status=CASE WHEN status = 'deleted' THEN 'ready' ELSE prev_status END,
               error=? WHERE id=?",
        ))
        .bind(note)
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Clear a recipe's failed flag, or the note on it.
    pub async fn clear_note(&self, id: i64) -> Result<()> {
        sqlx::query(&self.q("UPDATE recipes SET error='', status=CASE WHEN status = 'failed' THEN 'ready' ELSE status END WHERE id=?"))
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// What duplicate checks compare against, for every recipe.
    pub async fn identities(&self) -> Result<Vec<Identity>> {
        Ok(sqlx::query("SELECT id, title, source_url, original_hash, raw_text FROM recipes WHERE status <> 'deleted'")
            .fetch_all(&self.pool)
            .await?
            .iter()
            .map(|r| Identity {
                id: i(r, "id"),
                title: s(r, "title"),
                source_url: s(r, "source_url"),
                hash: s(r, "original_hash"),
                text: s(r, "raw_text"),
            })
            .collect())
    }

    /// Where an uploaded file really came from (e.g. a web page printed to
    /// PDF). Changes the Source only if the user hasn't set one.
    pub async fn set_found_source(&self, id: i64, url: &str) -> Result<()> {
        sqlx::query(&self.q("UPDATE recipes SET source_url=?, source=CASE WHEN source=? THEN ? ELSE source END WHERE id=?"))
            .bind(url)
            .bind(USER_ENTERED)
            .bind(url)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// A ready recipe with a note about how it was made (e.g. basic parser used).
    pub async fn set_warning(&self, id: i64, msg: &str) -> Result<()> {
        sqlx::query(&self.q("UPDATE recipes SET error=? WHERE id=?")).bind(msg).bind(id).execute(&self.pool).await?;
        Ok(())
    }

    /// Put a recipe (back) in the queue: retry a failure, or "Re-run AI".
    pub async fn requeue(&self, id: i64) -> Result<()> {
        sqlx::query(&self.q("UPDATE recipes SET status='queued', error='' WHERE id=?"))
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// After a crash or quit mid-job, put interrupted items back in line.
    pub async fn reset_processing(&self) -> Result<()> {
        self.exec("UPDATE recipes SET status='queued' WHERE status='processing'").await?;
        Ok(())
    }

    pub async fn queue_count(&self) -> Result<i64> {
        let row = sqlx::query(&self.q("SELECT COUNT(*) AS n FROM recipes WHERE status IN ('queued', 'processing')"))
            .fetch_one(&self.pool)
            .await?;
        Ok(i(&row, "n"))
    }

    // ---------- recipes ----------

    /// Save the user's edits. That also settles a failed import: it's a
    /// recipe now.
    pub async fn update(&self, id: i64, u: &RecipeUpdate) -> Result<()> {
        let d = &u.draft;
        sqlx::query(&self.q(
            "UPDATE recipes SET title=?, description=?, category=?, cuisine=?, tags=?, source=?,
               facts=?, ingredients=?, instructions=?, notes=?, stub=?, updated_at=?,
               error=CASE WHEN status = 'failed' THEN '' ELSE error END,
               status=CASE WHEN status = 'failed' THEN 'ready' ELSE status END WHERE id=?",
        ))
        .bind(&d.title)
        .bind(&d.description)
        .bind(&d.category)
        .bind(&d.cuisine)
        .bind(join_tags(&d.tags))
        .bind(&u.source)
        .bind(serde_json::to_string(&d.facts)?)
        .bind(&d.ingredients)
        .bind(&d.instructions)
        .bind(&d.notes)
        .bind(u.stub as i64)
        .bind(now())
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Move a recipe to the recycle bin. It keeps its photos and its groups.
    pub async fn delete(&self, id: i64) -> Result<()> {
        sqlx::query(&self.q(
            "UPDATE recipes SET prev_status = status, status = 'deleted', deleted_at = ? WHERE id = ? AND status <> 'deleted'",
        ))
        .bind(now())
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Take a recipe out of the recycle bin. One that was being read by the
    /// AI goes back in the queue.
    pub async fn restore(&self, id: i64) -> Result<()> {
        sqlx::query(&self.q(
            "UPDATE recipes SET status = CASE WHEN prev_status IN ('', 'processing') THEN
                 CASE WHEN prev_status = 'processing' THEN 'queued' ELSE 'ready' END ELSE prev_status END,
               prev_status = '', deleted_at = '' WHERE id = ? AND status = 'deleted'",
        ))
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// What's in the recycle bin: (id, title, when deleted), newest first.
    pub async fn deleted(&self) -> Result<Vec<(i64, String, String)>> {
        Ok(sqlx::query("SELECT id, title, deleted_at FROM recipes WHERE status = 'deleted' ORDER BY deleted_at DESC, id DESC")
            .fetch_all(&self.pool)
            .await?
            .iter()
            .map(|r| (i(r, "id"), s(r, "title"), s(r, "deleted_at")))
            .collect())
    }

    /// Empty the recycle bin of everything deleted before `before`
    /// ("YYYY-MM-DD HH:MM:SS"; everything if None). Returns how many went.
    pub async fn purge_deleted(&self, before: Option<&str>) -> Result<usize> {
        let ids: Vec<i64> = self
            .deleted()
            .await?
            .into_iter()
            .filter(|(_, _, at)| before.is_none_or(|b| at.as_str() < b))
            .map(|(id, _, _)| id)
            .collect();
        for &id in &ids {
            self.purge(id).await?;
        }
        Ok(ids.len())
    }

    /// Delete a recipe for good, with its photos.
    pub async fn purge(&self, id: i64) -> Result<()> {
        sqlx::query(&self.q("DELETE FROM photos WHERE recipe_id=?")).bind(id).execute(&self.pool).await?;
        sqlx::query(&self.q("DELETE FROM plan_recipes WHERE recipe_id=?")).bind(id).execute(&self.pool).await?;
        sqlx::query(&self.q("DELETE FROM recipes WHERE id=?")).bind(id).execute(&self.pool).await?;
        Ok(())
    }

    pub async fn get(&self, id: i64) -> Result<Option<Recipe>> {
        let Some(row) = sqlx::query(&self.q(
            "SELECT id, title, description, category, cuisine, tags, source, source_url, facts,
               ingredients, instructions, notes, original_name, parsed_by, created_at, updated_at,
               status, error, origin, units, stub
             FROM recipes WHERE id=?",
        ))
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        else {
            return Ok(None);
        };

        let photos = sqlx::query(&self.q("SELECT id, is_cover, step FROM photos WHERE recipe_id=? ORDER BY is_cover DESC, id"))
            .bind(id)
            .fetch_all(&self.pool)
            .await?
            .iter()
            .map(|p| Photo { id: i(p, "id"), is_cover: i(p, "is_cover") != 0, step: i(p, "step") })
            .collect();

        Ok(Some(Recipe {
            id: i(&row, "id"),
            draft: Draft {
                title: s(&row, "title"),
                description: s(&row, "description"),
                category: s(&row, "category"),
                cuisine: s(&row, "cuisine"),
                tags: split_tags(&s(&row, "tags")),
                facts: serde_json::from_str(&s(&row, "facts")).unwrap_or_default(),
                ingredients: s(&row, "ingredients"),
                instructions: s(&row, "instructions"),
                notes: s(&row, "notes"),
            },
            source: s(&row, "source"),
            source_url: s(&row, "source_url"),
            original_name: s(&row, "original_name"),
            parsed_by: s(&row, "parsed_by"),
            created_at: s(&row, "created_at"),
            updated_at: s(&row, "updated_at"),
            status: s(&row, "status"),
            error: s(&row, "error"),
            origin: s(&row, "origin"),
            units: s(&row, "units"),
            stub: i(&row, "stub") != 0,
            photos,
        }))
    }

    /// Search: every word in `q` must appear somewhere (title, tags, cuisine,
    /// category, description, ingredients, instructions, notes, source).
    /// Queued/failed items always appear (unless filtered by category/cuisine)
    /// so you can see them.
    /// Stubs are left out unless `stubs`.
    pub async fn search(&self, q: &str, category: &str, cuisine: &str, stubs: bool) -> Result<Vec<RecipeSummary>> {
        let mut sql = format!("{SUMMARY} WHERE r.status <> 'deleted'");
        let hay = match self.kind {
            Kind::Sqlite => "r.title||' '||r.tags||' '||r.cuisine||' '||r.category||' '||r.description||' '||r.ingredients||' '||r.instructions||' '||r.notes||' '||r.source",
            _ => "CONCAT_WS(' ', r.title, r.tags, r.cuisine, r.category, r.description, r.ingredients, r.instructions, r.notes, r.source)",
        };
        let words: Vec<String> = q.split_whitespace().map(|w| format!("%{}%", w.to_lowercase())).collect();
        for _ in &words {
            sql.push_str(&format!(" AND LOWER({hay}) LIKE ?"));
        }
        if !category.is_empty() { sql.push_str(" AND r.category = ?"); }
        if !cuisine.is_empty() { sql.push_str(" AND r.cuisine = ?"); }
        if !stubs { sql.push_str(" AND r.stub = 0"); }
        // Pending items first (newest first), then recipes alphabetically.
        sql.push_str(" ORDER BY CASE WHEN r.status = 'ready' THEN 1 ELSE 0 END, CASE WHEN r.status = 'ready' THEN 0 ELSE -r.id END, LOWER(r.title)");
        let sql = self.q(&sql);
        let mut query = sqlx::query(&sql);
        for w in &words { query = query.bind(w.clone()); }
        if !category.is_empty() { query = query.bind(category.to_string()); }
        if !cuisine.is_empty() { query = query.bind(cuisine.to_string()); }
        Ok(query.fetch_all(&self.pool).await?.iter().map(summary).collect())
    }

    /// The recipes in a group (stubs too), in the order they were added, each
    /// with its ingredients.
    pub async fn plan_list(&self, plan: i64) -> Result<Vec<(RecipeSummary, String)>> {
        let sql = format!("{SUMMARY} JOIN plan_recipes pr ON pr.recipe_id = r.id WHERE pr.plan_id = ? AND r.status <> 'deleted' ORDER BY pr.id");
        Ok(sqlx::query(&self.q(&sql)).bind(plan).fetch_all(&self.pool).await?.iter().map(|r| (summary(r), s(r, "ingredients"))).collect())
    }

    /// Every recipe's title, for the duplicate check while typing one.
    pub async fn titles(&self) -> Result<Vec<String>> {
        Ok(sqlx::query("SELECT title FROM recipes WHERE status <> 'deleted'").fetch_all(&self.pool).await?.iter().map(|r| s(r, "title")).collect())
    }

    pub async fn set_stub(&self, id: i64, stub: bool) -> Result<()> {
        sqlx::query(&self.q("UPDATE recipes SET stub=? WHERE id=?")).bind(stub as i64).bind(id).execute(&self.pool).await?;
        Ok(())
    }

    pub async fn facet(&self, col: &str, stubs: bool) -> Result<Vec<(String, i64)>> {
        // `col` is only ever one of our own column names, never user input.
        let sql = format!(
            "SELECT {col} AS name, COUNT(*) AS n FROM recipes WHERE {col} <> '' AND status = 'ready' {} GROUP BY {col} ORDER BY {col}",
            if stubs { "" } else { "AND stub = 0" }
        );
        Ok(sqlx::query(&sql)
            .fetch_all(&self.pool)
            .await?
            .iter()
            .map(|r| (s(r, "name"), i(r, "n")))
            .collect())
    }

    pub async fn set_units(&self, id: i64, units: &str) -> Result<()> {
        sqlx::query(&self.q("UPDATE recipes SET units=? WHERE id=?")).bind(units).bind(id).execute(&self.pool).await?;
        Ok(())
    }

    // ---------- meal plans ----------

    /// (id, name, number of recipes)
    pub async fn plans(&self) -> Result<Vec<(i64, String, i64)>> {
        Ok(sqlx::query("SELECT p.id, p.name, (SELECT COUNT(*) FROM plan_recipes pr JOIN recipes r ON r.id = pr.recipe_id AND r.status <> 'deleted' WHERE pr.plan_id = p.id) AS n FROM plans p ORDER BY LOWER(p.name)")
            .fetch_all(&self.pool)
            .await?
            .iter()
            .map(|r| (i(r, "id"), s(r, "name"), i(r, "n")))
            .collect())
    }

    pub async fn create_plan(&self, name: &str) -> Result<i64> {
        self.insert_returning("INSERT INTO plans (name, units, created_at) VALUES (?, '', ?)", vec![Bind::S(name.into()), Bind::S(now())], "plans").await
    }

    pub async fn rename_plan(&self, id: i64, name: &str) -> Result<()> {
        sqlx::query(&self.q("UPDATE plans SET name=? WHERE id=?")).bind(name).bind(id).execute(&self.pool).await?;
        Ok(())
    }

    pub async fn delete_plan(&self, id: i64) -> Result<()> {
        sqlx::query(&self.q("DELETE FROM plan_recipes WHERE plan_id=?")).bind(id).execute(&self.pool).await?;
        sqlx::query(&self.q("DELETE FROM plans WHERE id=?")).bind(id).execute(&self.pool).await?;
        Ok(())
    }

    pub async fn plan_units(&self, id: i64) -> Result<String> {
        Ok(sqlx::query(&self.q("SELECT units FROM plans WHERE id=?")).bind(id).fetch_optional(&self.pool).await?.map(|r| s(&r, "units")).unwrap_or_default())
    }

    pub async fn set_plan_units(&self, id: i64, units: &str) -> Result<()> {
        sqlx::query(&self.q("UPDATE plans SET units=? WHERE id=?")).bind(units).bind(id).execute(&self.pool).await?;
        Ok(())
    }

    pub async fn add_to_plan(&self, plan: i64, recipe: i64) -> Result<bool> {
        let have = sqlx::query(&self.q("SELECT COUNT(*) AS n FROM plan_recipes WHERE plan_id=? AND recipe_id=?"))
            .bind(plan)
            .bind(recipe)
            .fetch_one(&self.pool)
            .await?;
        if i(&have, "n") > 0 {
            return Ok(false);
        }
        sqlx::query(&self.q("INSERT INTO plan_recipes (plan_id, recipe_id) VALUES (?, ?)")).bind(plan).bind(recipe).execute(&self.pool).await?;
        Ok(true)
    }

    pub async fn remove_from_plan(&self, plan: i64, recipe: i64) -> Result<()> {
        sqlx::query(&self.q("DELETE FROM plan_recipes WHERE plan_id=? AND recipe_id=?")).bind(plan).bind(recipe).execute(&self.pool).await?;
        Ok(())
    }

    // ---------- shopping list ----------

    /// The shopping list, alphabetical.
    pub async fn shopping(&self) -> Result<Vec<ShopItem>> {
        Ok(sqlx::query("SELECT id, name, item_key, quantity, sources FROM shopping ORDER BY LOWER(name)")
            .fetch_all(&self.pool)
            .await?
            .iter()
            .map(|r| ShopItem { id: i(r, "id"), name: s(r, "name"), key: s(r, "item_key"), quantity: s(r, "quantity"), sources: s(r, "sources") })
            .collect())
    }

    /// Add an item; if it's already on the list, add the quantities together.
    pub async fn shop_add(&self, name: &str, key: &str, quantity: &str, source: &str, liquid: bool) -> Result<()> {
        let existing = sqlx::query(&self.q("SELECT id, quantity, sources FROM shopping WHERE item_key = ?"))
            .bind(key)
            .fetch_optional(&self.pool)
            .await?;
        match existing {
            Some(r) => {
                let qty = crate::units::add_quantities(&s(&r, "quantity"), quantity, liquid);
                // Each recipe name once, even when several arrive together.
                let mut names: Vec<String> = s(&r, "sources").split(", ").filter(|x| !x.is_empty()).map(String::from).collect();
                for src in source.split(", ").filter(|x| !x.is_empty()) {
                    if !names.iter().any(|n| n == src) {
                        names.push(src.to_string());
                    }
                }
                let sources = names.join(", ");
                sqlx::query(&self.q("UPDATE shopping SET quantity=?, sources=? WHERE id=?"))
                    .bind(qty)
                    .bind(sources)
                    .bind(i(&r, "id"))
                    .execute(&self.pool)
                    .await?;
            }
            None => {
                sqlx::query(&self.q("INSERT INTO shopping (name, item_key, quantity, sources, added_at) VALUES (?,?,?,?,?)"))
                    .bind(name)
                    .bind(key)
                    .bind(quantity)
                    .bind(source)
                    .bind(now())
                    .execute(&self.pool)
                    .await?;
            }
        }
        Ok(())
    }

    pub async fn shop_set_quantity(&self, id: i64, quantity: &str) -> Result<()> {
        sqlx::query(&self.q("UPDATE shopping SET quantity=? WHERE id=?")).bind(quantity).bind(id).execute(&self.pool).await?;
        Ok(())
    }

    /// Add one item's amount to another's, and take the first off the list.
    /// The second keeps its name.
    pub async fn shop_merge(&self, from: &ShopItem, into: &ShopItem) -> Result<()> {
        let quantity = crate::units::add_quantities(&into.quantity, &from.quantity, crate::units::is_liquid(&into.name));
        let mut names: Vec<&str> = into.sources.split(", ").filter(|x| !x.is_empty()).collect();
        for n in from.sources.split(", ").filter(|x| !x.is_empty()) {
            if !names.contains(&n) {
                names.push(n);
            }
        }
        self.shop_set(into.id, &quantity, &names.join(", ")).await?;
        self.shop_remove(from.id).await
    }

    /// Take a merge back: both items as they were.
    pub async fn shop_unmerge(&self, from: &ShopItem, into: &ShopItem) -> Result<()> {
        self.shop_set(into.id, &into.quantity, &into.sources).await?;
        sqlx::query(&self.q("INSERT INTO shopping (name, item_key, quantity, sources, added_at) VALUES (?,?,?,?,?)"))
            .bind(&from.name)
            .bind(&from.key)
            .bind(&from.quantity)
            .bind(&from.sources)
            .bind(now())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn shop_set(&self, id: i64, quantity: &str, sources: &str) -> Result<()> {
        sqlx::query(&self.q("UPDATE shopping SET quantity=?, sources=? WHERE id=?")).bind(quantity).bind(sources).bind(id).execute(&self.pool).await?;
        Ok(())
    }

    pub async fn shop_remove(&self, id: i64) -> Result<()> {
        sqlx::query(&self.q("DELETE FROM shopping WHERE id=?")).bind(id).execute(&self.pool).await?;
        Ok(())
    }

    pub async fn shop_clear(&self) -> Result<()> {
        sqlx::query("DELETE FROM shopping").execute(&self.pool).await?;
        Ok(())
    }

    // ---------- moving recipes between databases ----------

    pub async fn all_ids(&self) -> Result<Vec<i64>> {
        Ok(sqlx::query("SELECT id FROM recipes ORDER BY id").fetch_all(&self.pool).await?.iter().map(|r| i(r, "id")).collect())
    }

    /// Everything about one recipe, for writing to a file or another database.
    pub async fn export_recipe(&self, id: i64) -> Result<Option<crate::transfer::Item>> {
        let Some(r) = sqlx::query(&self.q(
            "SELECT uid, title, description, category, cuisine, tags, source, source_url, facts, ingredients,
               instructions, notes, raw_text, original_name, original_mime, original_blob, parsed_by,
               created_at, updated_at, status, error, origin, stub FROM recipes WHERE id = ?",
        ))
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        else {
            return Ok(None);
        };
        let photos = sqlx::query(&self.q("SELECT is_cover, step, data FROM photos WHERE recipe_id = ? ORDER BY is_cover DESC, id"))
            .bind(id)
            .fetch_all(&self.pool)
            .await?
            .iter()
            .filter_map(|p| p.try_get::<Vec<u8>, _>("data").ok().map(|d| (i(p, "is_cover") != 0, i(p, "step"), d)))
            .collect();
        let status = s(&r, "status");
        Ok(Some(crate::transfer::Item {
            meta: crate::transfer::RecipeMeta {
                uid: s(&r, "uid"),
                title: s(&r, "title"),
                description: s(&r, "description"),
                category: s(&r, "category"),
                cuisine: s(&r, "cuisine"),
                tags: split_tags(&s(&r, "tags")),
                source: s(&r, "source"),
                source_url: s(&r, "source_url"),
                facts: serde_json::from_str(&s(&r, "facts")).unwrap_or_default(),
                ingredients: s(&r, "ingredients"),
                instructions: s(&r, "instructions"),
                notes: s(&r, "notes"),
                raw_text: s(&r, "raw_text"),
                original_name: s(&r, "original_name"),
                original_mime: s(&r, "original_mime"),
                parsed_by: s(&r, "parsed_by"),
                created_at: s(&r, "created_at"),
                updated_at: s(&r, "updated_at"),
                status: if status == "processing" { "queued".into() } else { status },
                error: s(&r, "error"),
                origin: s(&r, "origin"),
                stub: i(&r, "stub") != 0,
                photos: vec![],
                original_file: None,
            },
            photos,
            original: r.try_get::<Option<Vec<u8>>, _>("original_blob").ok().flatten(),
        }))
    }

    /// (id, updated_at) of the recipe with this permanent id, if we have it.
    pub async fn find_uid(&self, uid: &str) -> Result<Option<(i64, String)>> {
        Ok(sqlx::query(&self.q("SELECT id, updated_at FROM recipes WHERE uid = ?"))
            .bind(uid)
            .fetch_optional(&self.pool)
            .await?
            .map(|r| (i(&r, "id"), s(&r, "updated_at"))))
    }

    /// Add or overwrite a recipe from a file or another database.
    pub async fn put_recipe(&self, existing: Option<i64>, item: &crate::transfer::Item) -> Result<i64> {
        let m = &item.meta;
        let facts = serde_json::to_string(&m.facts)?;
        let tags = join_tags(&m.tags);
        let status = if m.status == "processing" { "queued".to_string() } else { m.status.clone() };
        let vals = vec![
            Bind::S(m.title.clone()), Bind::S(m.description.clone()), Bind::S(m.category.clone()), Bind::S(m.cuisine.clone()),
            Bind::S(tags), Bind::S(m.source.clone()), Bind::S(m.source_url.clone()), Bind::S(facts),
            Bind::S(m.ingredients.clone()), Bind::S(m.instructions.clone()), Bind::S(m.notes.clone()), Bind::S(m.raw_text.clone()),
            Bind::S(m.original_name.clone()), Bind::S(m.original_mime.clone()), Bind::B(item.original.clone()), Bind::S(m.parsed_by.clone()),
            Bind::S(m.created_at.clone()), Bind::S(m.updated_at.clone()), Bind::S(status), Bind::S(m.error.clone()),
            Bind::S(m.origin.clone()), Bind::S(m.uid.clone()), Bind::I(m.stub as i64),
        ];
        let id = match existing {
            None => {
                self.insert_returning(
                    "INSERT INTO recipes (title, description, category, cuisine, tags, source, source_url, facts,
                       ingredients, instructions, notes, raw_text, original_name, original_mime, original_blob,
                       parsed_by, created_at, updated_at, status, error, origin, uid, stub)
                     VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
                    vals,
                    "recipes",
                )
                .await?
            }
            Some(id) => {
                let sql = self.q(
                    "UPDATE recipes SET title=?, description=?, category=?, cuisine=?, tags=?, source=?, source_url=?,
                       facts=?, ingredients=?, instructions=?, notes=?, raw_text=?, original_name=?, original_mime=?,
                       original_blob=?, parsed_by=?, created_at=?, updated_at=?, status=?, error=?, origin=?, uid=?, stub=?
                     WHERE id=?",
                );
                let mut q = sqlx::query(&sql);
                for b in vals {
                    q = match b { Bind::S(v) => q.bind(v), Bind::I(v) => q.bind(v), Bind::B(v) => q.bind(v) };
                }
                q.bind(id).execute(&self.pool).await?;
                sqlx::query(&self.q("DELETE FROM photos WHERE recipe_id=?")).bind(id).execute(&self.pool).await?;
                id
            }
        };
        for (cover, step, data) in &item.photos {
            self.insert_returning(
                "INSERT INTO photos (recipe_id, mime, data, is_cover, created_at, step) VALUES (?,?,?,?,?,?)",
                vec![Bind::I(id), Bind::S("image/jpeg".into()), Bind::B(Some(data.clone())), Bind::I(*cover as i64), Bind::S(now()), Bind::I(*step)],
                "photos",
            )
            .await?;
        }
        Ok(id)
    }

    /// Of these recipes, the ones that still need the AI (basic parser,
    /// failed, or never processed).
    pub async fn needing_ai(&self, ids: &[i64]) -> Result<Vec<i64>> {
        let mut out = vec![];
        for &id in ids {
            if let Some(r) = sqlx::query(&self.q("SELECT parsed_by, status, stub FROM recipes WHERE id=?")).bind(id).fetch_optional(&self.pool).await? {
                let (p, st) = (s(&r, "parsed_by"), s(&r, "status"));
                if i(&r, "stub") == 0 && (!p.starts_with("AI") || st != "ready") {
                    out.push(id);
                }
            }
        }
        Ok(out)
    }

    /// How many of these are still waiting or being processed.
    pub async fn pending_among(&self, ids: &[i64]) -> Result<usize> {
        let mut n = 0;
        for &id in ids {
            if let Some(r) = sqlx::query(&self.q("SELECT status FROM recipes WHERE id=?")).bind(id).fetch_optional(&self.pool).await? {
                if matches!(s(&r, "status").as_str(), "queued" | "processing") {
                    n += 1;
                }
            }
        }
        Ok(n)
    }

    // ---------- photos ----------

    pub async fn add_photo(&self, recipe_id: i64, mime: &str, data: Vec<u8>) -> Result<i64> {
        let has_any = sqlx::query(&self.q("SELECT COUNT(*) AS n FROM photos WHERE recipe_id=? AND step=0"))
            .bind(recipe_id)
            .fetch_one(&self.pool)
            .await?;
        let is_cover: i64 = if i(&has_any, "n") == 0 { 1 } else { 0 };
        self.insert_returning(
            "INSERT INTO photos (recipe_id, mime, data, is_cover, created_at) VALUES (?,?,?,?,?)",
            vec![Bind::I(recipe_id), Bind::S(mime.into()), Bind::B(Some(data)), Bind::I(is_cover), Bind::S(now())],
            "photos",
        )
        .await
    }

    /// Add a photo that illustrates one step (never the main photo).
    pub async fn add_step_photo(&self, recipe_id: i64, data: Vec<u8>, step: i64) -> Result<i64> {
        self.insert_returning(
            "INSERT INTO photos (recipe_id, mime, data, is_cover, created_at, step) VALUES (?,?,?,?,?,?)",
            vec![Bind::I(recipe_id), Bind::S("image/jpeg".into()), Bind::B(Some(data)), Bind::I(0), Bind::S(now()), Bind::I(step)],
            "photos",
        )
        .await
    }

    /// Move a photo to a step (0 = an ordinary photo).
    pub async fn set_photo_step(&self, id: i64, step: i64) -> Result<()> {
        let rid = self.photo_recipe(id).await?;
        sqlx::query(&self.q("UPDATE photos SET step=?, is_cover=0 WHERE id=?")).bind(step).bind(id).execute(&self.pool).await?;
        self.ensure_cover(rid).await
    }

    /// The main photo is one of the ordinary photos, if there are any.
    async fn ensure_cover(&self, rid: i64) -> Result<()> {
        let left = sqlx::query(&self.q("SELECT COUNT(*) AS n FROM photos WHERE recipe_id=? AND is_cover=1"))
            .bind(rid)
            .fetch_one(&self.pool)
            .await?;
        if i(&left, "n") == 0 {
            if let Some(first) = sqlx::query(&self.q("SELECT id FROM photos WHERE recipe_id=? AND step=0 ORDER BY id LIMIT 1"))
                .bind(rid)
                .fetch_optional(&self.pool)
                .await?
                .map(|r| i(&r, "id"))
            {
                sqlx::query(&self.q("UPDATE photos SET is_cover=1 WHERE id=?")).bind(first).execute(&self.pool).await?;
            }
        }
        Ok(())
    }

    pub async fn photo(&self, id: i64) -> Result<Option<Vec<u8>>> {
        let row = sqlx::query(&self.q("SELECT data FROM photos WHERE id=?")).bind(id).fetch_optional(&self.pool).await?;
        Ok(row.and_then(|r| r.try_get::<Vec<u8>, _>("data").ok()))
    }

    async fn photo_recipe(&self, id: i64) -> Result<i64> {
        let row = sqlx::query(&self.q("SELECT recipe_id FROM photos WHERE id=?")).bind(id).fetch_one(&self.pool).await?;
        Ok(i(&row, "recipe_id"))
    }

    pub async fn delete_photo(&self, id: i64) -> Result<()> {
        let rid = self.photo_recipe(id).await?;
        sqlx::query(&self.q("DELETE FROM photos WHERE id=?")).bind(id).execute(&self.pool).await?;
        self.ensure_cover(rid).await
    }

    pub async fn set_cover(&self, id: i64) -> Result<()> {
        let rid = self.photo_recipe(id).await?;
        sqlx::query(&self.q("UPDATE photos SET is_cover=0 WHERE recipe_id=?")).bind(rid).execute(&self.pool).await?;
        // The main photo is an ordinary photo, so it leaves its step if it had one.
        sqlx::query(&self.q("UPDATE photos SET is_cover=1, step=0 WHERE id=?")).bind(id).execute(&self.pool).await?;
        Ok(())
    }

    /// Step photos for printing: (step, JPEG), in step order.
    pub async fn step_photos(&self, recipe_id: i64) -> Result<Vec<(i64, Vec<u8>)>> {
        Ok(sqlx::query(&self.q("SELECT step, data FROM photos WHERE recipe_id=? AND step>0 ORDER BY step, id"))
            .bind(recipe_id)
            .fetch_all(&self.pool)
            .await?
            .iter()
            .filter_map(|r| r.try_get::<Vec<u8>, _>("data").ok().map(|d| (i(r, "step"), d)))
            .collect())
    }

    pub async fn cover_photo(&self, recipe_id: i64) -> Result<Option<Vec<u8>>> {
        let row = sqlx::query(&self.q("SELECT data FROM photos WHERE recipe_id=? AND step=0 ORDER BY is_cover DESC, id LIMIT 1"))
            .bind(recipe_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.and_then(|r| r.try_get::<Vec<u8>, _>("data").ok()))
    }
}

#[derive(Debug, Clone)]
pub struct ShopItem {
    pub id: i64,
    pub name: String,
    pub key: String,
    pub quantity: String,
    /// Which recipes it's for: "Egg Bread, Nonna's Lasagna"
    pub sources: String,
}

enum Bind {
    S(String),
    I(i64),
    B(Option<Vec<u8>>),
}

#[cfg(test)]
mod bin_tests {
    use super::*;

    #[tokio::test]
    async fn recycle_bin() {
        sqlx::any::install_default_drivers();
        let path = std::env::temp_dir().join(format!("rb-bin-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let db = Db::connect(&format!("sqlite://{}?mode=rwc", path.display())).await.unwrap();
        let d = Draft { title: "Lemonade".into(), ..Default::default() };
        let id = db.insert_ready(&d).await.unwrap();
        let plan = db.create_plan("Picnic").await.unwrap();
        db.add_to_plan(plan, id).await.unwrap();

        db.delete(id).await.unwrap();
        assert!(db.search("", "", "", true).await.unwrap().is_empty(), "hidden from the list");
        assert!(db.plan_list(plan).await.unwrap().is_empty(), "hidden from its group");
        assert_eq!(db.deleted().await.unwrap().len(), 1);

        db.restore(id).await.unwrap();
        let r = db.get(id).await.unwrap().unwrap();
        assert_eq!(r.status, "ready");
        assert_eq!(db.plan_list(plan).await.unwrap().iter().map(|x| x.0.id).collect::<Vec<_>>(), vec![id], "back in its group");

        // The 30-day cleanup only takes what's older than the cutoff.
        db.delete(id).await.unwrap();
        assert_eq!(db.purge_deleted(Some("2000-01-01 00:00:00")).await.unwrap(), 0);
        assert_eq!(db.purge_deleted(Some("9999-01-01 00:00:00")).await.unwrap(), 1);
        assert!(db.get(id).await.unwrap().is_none(), "gone for good");
        let _ = std::fs::remove_file(&path);
    }
}

/// The error macOS gives while it asks about local network access (or after
/// it was refused): no route to the host, or the network unreachable.
fn looks_like_local_network_block(e: &str) -> bool {
    let e = e.to_lowercase();
    e.contains("no route to host") || e.contains("os error 65") || e.contains("network is unreachable") || e.contains("os error 51")
}

#[cfg(test)]
mod network_tests {
    #[test]
    fn local_network_block() {
        assert!(super::looks_like_local_network_block("error communicating with database: No route to host (os error 65)"));
        assert!(!super::looks_like_local_network_block("password authentication failed for user \"recipebox\""));
        assert!(!super::looks_like_local_network_block("Connection refused (os error 61)"));
    }
}

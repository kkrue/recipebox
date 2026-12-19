//! What happens to the database before Recipe Box opens its window.
//!
//! Every database says which version its structure is. If this copy of Recipe
//! Box needs a later one, the steps in `STEPS` bring it there, in order, with
//! the data converted on the way. Normally nobody notices. The rules:
//!
//! - A full backup is made first. No backup, no upgrade.
//! - It's all or nothing: the steps run in one transaction. (MySQL can't undo
//!   changes to its structure, so there the backup is what saves the day.)
//! - Nothing may get lost: recipes, photos and groups are counted before and after.
//! - One copy of Recipe Box upgrades at a time.
//! - A copy that's too old for a database leaves it alone and says so.
//! - A change that breaks older copies is announced first on a database server,
//!   where other computers and the web viewer depend on it. With a file on this
//!   computer it just happens.
//!
//! To change the structure: add a `Step` (numbers go up by one), change the SQL
//! that uses it, add new tables to `TABLES`, and if the web viewer reads what
//! changed, raise VIEWER_VERSION in web/recipes/lib/app.php. Never edit a step
//! that has been released, or `base`.

use anyhow::{anyhow, bail, Context, Result};
use sqlx::any::{AnyPoolOptions, AnyRow};
use sqlx::pool::PoolConnection;
use sqlx::{Any, Row};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;

use crate::db::{self, Db, Kind};

/// The version `base` makes. Databases from before versions were kept get there too.
const BASE: i64 = 8;

/// Changes to the structure since version 8, in order.
pub const STEPS: &[Step] = &[];

/// Every table, for backups.
const TABLES: &[&str] = &["recipes", "photos", "settings", "plans", "plan_recipes", "shopping"];

/// What must never get lost in an upgrade.
const COUNTED: &[&str] = &["recipes", "photos", "plans", "plan_recipes"];

/// Columns added before versions were kept.
const ADDED: &[(&str, &str)] = &[
    ("recipes", "status"), ("recipes", "error"), ("recipes", "origin"), ("recipes", "uid"), ("recipes", "units"),
    ("recipes", "original_hash"), ("recipes", "deleted_at"), ("recipes", "prev_status"), ("recipes", "stub"), ("photos", "step"),
];

/// Automatic backups kept.
const KEEP: usize = 5;

const RELEASES: &str = "https://github.com/kkrue/recipebox/releases";

/// Spelled out (not `async fn`) where the compiler can't tell by itself that
/// the work can move between threads.
type Job<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;
type Run = for<'a> fn(&'a mut Work) -> Job<'a, ()>;

pub struct Step {
    /// The version the database has after this step.
    pub to: i64,
    /// Copies of Recipe Box that don't know this step can't use the database
    /// any more. (Not so for a new column with a default, say.)
    pub breaking: bool,
    /// What changes, in a sentence for people who run a database server.
    pub about: &'static str,
    /// `|w| Box::pin(async move { w.exec("ALTER TABLE ...").await })`
    pub run: Run,
}

pub struct Gate<'a> {
    pub steps: &'a [Step],
    pub backups: &'a Path,
    /// Put a question to the user: go ahead?
    pub ask: &'a (dyn Fn(&str) -> bool + Sync),
}

/// This copy of Recipe Box is too old for the database.
#[derive(Debug)]
pub struct TooOld;

impl std::fmt::Display for TooOld {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(
            f,
            "This recipe database was upgraded by a newer Recipe Box, and this copy (version {}) is too old to use it. \
             Nothing was changed. Update this copy to go on: {RELEASES}",
            crate::update::VERSION
        )
    }
}

impl std::error::Error for TooOld {}

pub fn backup_dir() -> PathBuf {
    crate::config::data_dir().join("backups")
}

/// The version the database's structure is, if it says.
struct State {
    /// Has it been used by Recipe Box at all?
    exists: bool,
    version: Option<i64>,
    /// The version a copy of Recipe Box must know to use it.
    needs: i64,
}

/// Bring the database up to date. Returns the backup made, if any.
pub fn run<'a>(db: &'a Db, gate: &'a Gate<'a>) -> Job<'a, Option<PathBuf>> {
    Box::pin(run_it(db, gate))
}

async fn run_it(db: &Db, gate: &Gate<'_>) -> Result<Option<PathBuf>> {
    let mut w = Work::new(db).await?;
    if !w.pending(gate.steps).await? {
        return Ok(None);
    }
    w.lock().await?;
    let res = upgrade(db, &mut w, gate).await;
    w.unlock().await;
    res
}

async fn upgrade(db: &Db, w: &mut Work, gate: &Gate<'_>) -> Result<Option<PathBuf>> {
    // Another copy may have done it while this one waited for the lock.
    if !w.pending(gate.steps).await? {
        return Ok(None);
    }
    let st = w.state().await?;
    let from = st.version.unwrap_or(BASE);
    let todo: Vec<&Step> = gate.steps.iter().filter(|s| s.to > from).collect();
    let breaking: Vec<&str> = todo.iter().filter(|s| s.breaking).map(|s| s.about).collect();
    if st.exists && db.kind != Kind::Sqlite && !breaking.is_empty() && !(gate.ask)(&server_notice(db.kind, &breaking, gate.backups)) {
        bail!("The database wasn't upgraded, and nothing was changed. This version of Recipe Box can't use it until it is. Version {} and others are at {RELEASES}", crate::update::VERSION);
    }

    // Only marking the version, with nothing to change, needs no backup.
    let changes = !todo.is_empty() || w.lacks_something().await?;
    let mut backup = None;
    if st.exists && changes {
        let file = gate.backups.join(format!("before upgrade {}.db", stamp()));
        back_up(w, db, gate.steps, &file).await.context("Recipe Box needs to upgrade its database, but couldn't back it up first, so nothing was changed")?;
        prune(gate.backups);
        backup = Some(file);
    }

    let before = w.counts().await?;
    w.begin().await?;
    let res = async {
        if st.version.is_none() {
            w.base().await?;
        }
        for s in &todo {
            (s.run)(w).await.with_context(|| format!("step {}", s.to))?;
        }
        for (t, n) in &before {
            let now = w.count(t).await?;
            if now != *n {
                bail!("{t}: there were {n}, and {now} after the upgrade");
            }
        }
        let to = todo.last().map_or(from, |s| s.to);
        let needs = todo.iter().filter(|s| s.breaking).map(|s| s.to).max().unwrap_or(st.needs);
        w.set("schema_version", &to.to_string()).await?;
        w.set("schema_needs", &needs.to_string()).await
    }
    .await;
    match res {
        Ok(()) => w.commit().await?,
        Err(e) => {
            w.rollback().await;
            let saved = backup.as_ref().map(|b| format!("\n\nThere's a backup from just before it: {}", b.display())).unwrap_or_default();
            if db.kind == Kind::MySql {
                if let Some(b) = &backup {
                    let q = format!("Upgrading the database didn't work: {e:#}.\n\nMySQL can't undo a half-done upgrade by itself. Put everything back from the backup made just before it?\n\n{}", b.display());
                    if (gate.ask)(&q) {
                        replace_all(w, db, gate.steps, b).await.context("putting the backup back didn't work either")?;
                        bail!("Upgrading the database didn't work ({e:#}), and everything was put back as it was. Until this is fixed, use an earlier version: {RELEASES}");
                    }
                }
                bail!("Upgrading the database didn't work: {e:#}.{saved}");
            }
            bail!("Upgrading the database didn't work, so everything was left as it was: {e:#}.\n\nUntil this is fixed, use an earlier version: {RELEASES}{saved}");
        }
    }
    Ok(backup)
}

fn server_notice(kind: Kind, what: &[&str], backups: &Path) -> String {
    format!(
        "This version of Recipe Box has to upgrade your recipe database on the {} server.\n\n{}\n\n\
         \u{2022} A full backup is saved on this computer first, in {}\n\
         \u{2022} Every other computer that uses this database needs this version of Recipe Box too. Older ones will stop working with it.\n\
         \u{2022} If you use the web viewer, copy its new files to your web server.\n\
         \u{2022} To go back, restore the backup in Settings. You may also want a backup made with your server's own tools.\n\n\
         Upgrade the database now?",
        kind.name(),
        what.join("\n"),
        backups.display()
    )
}

// ---------- backup and restore ----------

/// Save everything in the database to `file`: itself a complete Recipe Box
/// database (SQLite), whatever kind this one is.
pub async fn back_up_now(db: &Db, file: &Path) -> Result<()> {
    back_up(&mut Work::new(db).await?, db, STEPS, file).await
}

async fn back_up(w: &mut Work, db: &Db, steps: &[Step], file: &Path) -> Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("couldn't make the folder {}", dir.display()))?;
    }
    let part = file.with_extension("partial");
    let _ = std::fs::remove_file(&part);
    let counts = w.all_counts().await?;
    if db.kind == Kind::Sqlite {
        w.exec(&format!("VACUUM INTO '{}'", part.display().to_string().replace('\'', "''"))).await?;
    } else {
        // Everything as it is at one moment, even if another computer is busy with it.
        w.begin_reading().await?;
        let res = async {
            let out = open_file(&part, "rwc").await?;
            let res = async {
                let mut to = Work::new(&out).await?;
                to.begin().await?;
                to.shape(w.state().await?.version, steps).await?;
                copy(w, &mut to).await?;
                to.commit().await
            }
            .await;
            out.pool.close().await;
            res
        }
        .await;
        w.rollback().await;
        res?;
    }
    // Read it back before trusting it.
    let saved = open_file(&part, "ro").await?;
    let check = async { Work::new(&saved).await?.all_counts().await }.await;
    saved.pool.close().await;
    if check? != counts {
        bail!("the backup doesn't match the database");
    }
    let _ = std::fs::remove_file(file);
    std::fs::rename(&part, file)?;
    Ok(())
}

/// Put back everything from a backup, replacing what's in the database. What's
/// there now is backed up first; returns that backup. Recipe Box must restart
/// afterwards (and upgrades what it restored then, if it's old).
pub async fn restore(db: &Db, file: &Path, steps: &[Step], backups: &Path) -> Result<PathBuf> {
    let mut w = Work::new(db).await?;
    w.lock().await?;
    let res = async {
        check_backup(file, steps).await?;
        let safety = backups.join(format!("before restore {}.db", stamp()));
        back_up(&mut w, db, steps, &safety).await.context("couldn't back up what's there now, so nothing was changed")?;
        prune(backups);
        replace_all(&mut w, db, steps, file).await?;
        Ok(safety)
    }
    .await;
    w.unlock().await;
    res
}

async fn check_backup(file: &Path, steps: &[Step]) -> Result<()> {
    let from = open_file(file, "ro").await.map_err(|_| anyhow!("That isn't a Recipe Box backup."))?;
    let st = async { Work::new(&from).await?.state().await }.await;
    from.pool.close().await;
    match st {
        Ok(st) if st.exists => {
            if st.version.unwrap_or(BASE) > latest(steps) {
                bail!("That backup is from a newer Recipe Box. Update this copy first.");
            }
            Ok(())
        }
        _ => bail!("That isn't a Recipe Box backup."),
    }
}

async fn replace_all(w: &mut Work, db: &Db, steps: &[Step], file: &Path) -> Result<()> {
    let src = open_file(file, "ro").await?;
    let res = async {
        let mut from = Work::new(&src).await?;
        let version = from.state().await?.version;
        let same = version.is_some() && w.state().await?.version == version;
        w.begin().await?;
        let res = async {
            for t in TABLES.iter().rev() {
                if w.has_table(t).await? {
                    // Keeping the tables keeps the permissions a server has on them.
                    w.exec(&if same { format!("DELETE FROM {t}") } else { format!("DROP TABLE {t}") }).await?;
                }
            }
            if !same {
                w.shape(version, steps).await?;
            }
            copy(&mut from, w).await?;
            if w.all_counts().await? != from.all_counts().await? {
                bail!("not everything was restored");
            }
            Ok(())
        }
        .await;
        match res {
            Ok(()) => w.commit().await,
            Err(e) => {
                w.rollback().await;
                let after = if db.kind == Kind::MySql { "" } else { " Nothing was changed." };
                Err(e.context(format!("Couldn't restore the backup.{after}")))
            }
        }
    }
    .await;
    src.pool.close().await;
    res
}

/// Copy every row, one at a time (photos are big).
async fn copy(from: &mut Work, to: &mut Work) -> Result<()> {
    for t in TABLES {
        let cols = from.columns(t).await?;
        if cols.is_empty() {
            continue; // an old database without this table
        }
        let have = to.columns(t).await?;
        if let Some((c, _)) = cols.iter().find(|(c, _)| !have.iter().any(|(h, _)| h == c)) {
            bail!("there's no place for {t}.{c}");
        }
        to.exec(&format!("DELETE FROM {t}")).await?; // the version, in settings
        let key = if *t == "settings" { "k" } else { "id" };
        let names = cols.iter().map(|c| c.0.as_str()).collect::<Vec<_>>().join(", ");
        let insert = format!("INSERT INTO {t} ({names}) VALUES ({})", vec!["?"; cols.len()].join(", "));
        let select = format!("SELECT {names} FROM {t} WHERE {key} = ?");
        for k in from.rows(&format!("SELECT {key} FROM {t} ORDER BY {key}"), vec![]).await? {
            let id = if key == "id" { Val::Int(db::i(&k, key)) } else { Val::Text(db::s(&k, key)) };
            for row in from.rows(&select, vec![id]).await? {
                let mut values = Vec::with_capacity(cols.len());
                for (c, col) in &cols {
                    values.push(match col {
                        Col::Int => Val::Int(db::i(&row, c)),
                        Col::Text => Val::Text(db::s(&row, c)),
                        Col::Blob => Val::Blob(row.try_get::<Option<Vec<u8>>, _>(c.as_str())?),
                    });
                }
                to.exec_with(&insert, values).await.with_context(|| format!("copying {t}"))?;
            }
        }
        if to.kind == Kind::Postgres && key == "id" {
            // New rows must get numbers after the ones just copied.
            to.number(&format!("SELECT setval(pg_get_serial_sequence('{t}', 'id'), (SELECT COALESCE(MAX(id), 0) + 1 FROM {t}), false) AS n")).await?;
        }
    }
    Ok(())
}

async fn open_file(path: &Path, mode: &str) -> Result<Db> {
    sqlx::any::install_default_drivers();
    let url = format!("{}?mode={mode}", crate::config::sqlite_url(&path.display().to_string()));
    let pool = AnyPoolOptions::new().max_connections(1).connect(&url).await?;
    Ok(Db { pool, kind: Kind::Sqlite })
}

/// Keep the latest few automatic backups.
fn prune(dir: &Path) {
    for kind in ["before upgrade ", "before restore "] {
        let mut old: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "db") && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(kind)))
            .collect();
        old.sort(); // the names have the date and time in them
        for p in old.iter().rev().skip(KEEP) {
            let _ = std::fs::remove_file(p);
        }
    }
}

fn stamp() -> String {
    chrono::Local::now().format("%Y-%m-%d %H%M%S%.3f").to_string().replace('.', "-")
}

fn latest(steps: &[Step]) -> i64 {
    steps.last().map_or(BASE, |s| s.to)
}

/// How many recipes a database has, for Test Connection. Changes nothing, and
/// fails if this copy of Recipe Box is too old for it.
pub async fn look(db: &Db) -> Result<i64> {
    let mut w = Work::new(db).await?;
    w.pending(STEPS).await?;
    if w.has_table("recipes").await? { w.count("recipes").await } else { Ok(0) }
}

// ---------- working on one database ----------

#[derive(Clone, Copy, Debug, PartialEq)]
enum Col {
    Int,
    Text,
    Blob,
}

/// A value for a statement.
pub enum Val {
    Int(i64),
    Text(String),
    Blob(Option<Vec<u8>>),
}

fn bind(sql: &str, values: Vec<Val>) -> sqlx::query::Query<'_, Any, sqlx::any::AnyArguments<'_>> {
    values.into_iter().fold(sqlx::query(sql), |q, v| match v {
        Val::Int(v) => q.bind(v),
        Val::Text(v) => q.bind(v),
        Val::Blob(v) => q.bind(v),
    })
}

/// One connection to a database, for changing its structure.
pub struct Work {
    conn: PoolConnection<Any>,
    kind: Kind,
}

impl Work {
    async fn new(db: &Db) -> Result<Self> {
        Ok(Self { conn: db.pool.acquire().await?, kind: db.kind })
    }

    /// Run a statement.
    pub fn exec<'a>(&'a mut self, sql: &'a str) -> Job<'a, ()> {
        self.exec_with(sql, vec![])
    }

    /// Run a statement with a value for each `?`.
    pub fn exec_with<'a>(&'a mut self, sql: &'a str, values: Vec<Val>) -> Job<'a, ()> {
        Box::pin(async move {
            let sql = self.kind.q(sql);
            bind(&sql, values).execute(&mut *self.conn).await?;
            Ok(())
        })
    }

    /// Read rows, with a value for each `?`.
    pub fn rows<'a>(&'a mut self, sql: &'a str, values: Vec<Val>) -> Job<'a, Vec<AnyRow>> {
        Box::pin(async move {
            let sql = self.kind.q(sql);
            Ok(bind(&sql, values).fetch_all(&mut *self.conn).await?)
        })
    }

    /// A single number, called n.
    async fn number(&mut self, sql: &str) -> Result<i64> {
        Ok(self.rows(sql, vec![]).await?.first().map_or(0, |r| db::i(r, "n")))
    }

    /// Is there anything to do? Fails if this copy is too old for the database.
    async fn pending(&mut self, steps: &[Step]) -> Result<bool> {
        let st = self.state().await?;
        if st.needs > latest(steps) {
            return Err(TooOld.into());
        }
        Ok(st.version.is_none_or(|v| v < latest(steps)))
    }

    async fn state(&mut self) -> Result<State> {
        let exists = self.has_table("recipes").await?;
        let (mut version, mut needs) = (None, None);
        if self.has_table("settings").await? {
            version = self.get("schema_version").await?;
            needs = self.get("schema_needs").await?;
        }
        Ok(State { exists, version, needs: needs.unwrap_or(BASE) })
    }

    async fn get(&mut self, k: &str) -> Result<Option<i64>> {
        let rows = self.rows("SELECT v FROM settings WHERE k = ?", vec![Val::Text(k.into())]).await?;
        rows.first().map(|r| db::s(r, "v").parse().with_context(|| format!("the database's {k} makes no sense"))).transpose()
    }

    async fn set(&mut self, k: &str, v: &str) -> Result<()> {
        self.exec_with("DELETE FROM settings WHERE k = ?", vec![Val::Text(k.into())]).await?;
        self.exec_with("INSERT INTO settings (k, v) VALUES (?, ?)", vec![Val::Text(k.into()), Val::Text(v.into())]).await
    }

    /// Does a database without a version lack any table or column of version 8?
    async fn lacks_something(&mut self) -> Result<bool> {
        for t in TABLES {
            if !self.has_table(t).await? {
                return Ok(true);
            }
        }
        for (t, c) in ADDED {
            if !self.has_column(t, c).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Give an empty database the structure of this version.
    async fn shape(&mut self, version: Option<i64>, steps: &[Step]) -> Result<()> {
        self.base().await?;
        for s in steps.iter().filter(|s| version.is_some_and(|v| s.to <= v)) {
            (s.run)(self).await?;
        }
        Ok(())
    }

    async fn columns(&mut self, table: &str) -> Result<Vec<(String, Col)>> {
        let sql = match self.kind {
            Kind::Sqlite => format!("SELECT name AS n, type AS t FROM pragma_table_info('{table}')"),
            Kind::Postgres => format!("SELECT CAST(column_name AS TEXT) AS n, CAST(data_type AS TEXT) AS t FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = '{table}' ORDER BY ordinal_position"),
            Kind::MySql => format!("SELECT CAST(column_name AS CHAR) AS n, CAST(data_type AS CHAR) AS t FROM information_schema.columns WHERE table_schema = DATABASE() AND table_name = '{table}' ORDER BY ordinal_position"),
        };
        Ok(self
            .rows(&sql, vec![])
            .await?
            .iter()
            .map(|r| {
                let t = db::s(r, "t").to_lowercase();
                let col = if t.contains("int") { Col::Int } else if t.contains("blob") || t == "bytea" { Col::Blob } else { Col::Text };
                (db::s(r, "n"), col)
            })
            .collect())
    }

    async fn has_table(&mut self, table: &str) -> Result<bool> {
        Ok(!self.columns(table).await?.is_empty())
    }

    async fn has_column(&mut self, table: &str, column: &str) -> Result<bool> {
        Ok(self.columns(table).await?.iter().any(|c| c.0 == column))
    }

    async fn count(&mut self, table: &str) -> Result<i64> {
        self.number(&format!("SELECT COUNT(*) AS n FROM {table}")).await
    }

    async fn counts(&mut self) -> Result<Vec<(&'static str, i64)>> {
        let mut out = vec![];
        for t in COUNTED {
            if self.has_table(t).await? {
                out.push((*t, self.count(t).await?));
            }
        }
        Ok(out)
    }

    /// For comparing a backup: every table with anything in it.
    async fn all_counts(&mut self) -> Result<Vec<(&'static str, i64)>> {
        let mut out = vec![];
        for t in TABLES {
            if self.has_table(t).await? {
                out.push((*t, self.count(t).await?));
            }
        }
        out.retain(|x| x.1 > 0);
        Ok(out)
    }

    /// For BEGIN and the like, which some servers won't prepare.
    fn raw<'a>(&'a mut self, sql: &'a str) -> Job<'a, ()> {
        Box::pin(async move {
            sqlx::Executor::execute(&mut *self.conn, sql).await?; // a plain string: not prepared
            Ok(())
        })
    }

    async fn begin(&mut self) -> Result<()> {
        self.raw(if self.kind == Kind::Sqlite { "BEGIN IMMEDIATE" } else { "BEGIN" }).await
    }

    async fn begin_reading(&mut self) -> Result<()> {
        // MySQL's transactions read one moment's data as it is.
        self.raw(if self.kind == Kind::Postgres { "BEGIN ISOLATION LEVEL REPEATABLE READ" } else { "BEGIN" }).await
    }

    async fn commit(&mut self) -> Result<()> {
        self.raw("COMMIT").await
    }

    async fn rollback(&mut self) {
        let _ = self.raw("ROLLBACK").await;
    }

    /// Wait until no other copy of Recipe Box is upgrading this database.
    /// (A SQLite file locks itself.)
    async fn lock(&mut self) -> Result<()> {
        let sql = match self.kind {
            Kind::Sqlite => return Ok(()),
            Kind::Postgres => "SELECT CASE WHEN pg_try_advisory_lock(7411825) THEN 1 ELSE 0 END AS n",
            Kind::MySql => "SELECT GET_LOCK('recipebox-upgrade', 0) AS n",
        };
        for _ in 0..240 {
            if self.number(sql).await? == 1 {
                return Ok(());
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
        bail!("Another computer is upgrading this database. Try again in a few minutes.")
    }

    async fn unlock(&mut self) {
        let sql = match self.kind {
            Kind::Sqlite => return,
            Kind::Postgres => "SELECT CASE WHEN pg_advisory_unlock(7411825) THEN 1 ELSE 0 END AS n",
            Kind::MySql => "SELECT RELEASE_LOCK('recipebox-upgrade') AS n",
        };
        let _ = self.number(sql).await;
    }

    /// Make the tables, and bring a database from before versions were kept up
    /// to version 8. It only adds what's missing, so it's safe to repeat.
    async fn base(&mut self) -> Result<()> {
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
        if !self.has_column("recipes", "status").await? {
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
            self.exec_with(
                "UPDATE recipes SET source = ? WHERE origin <> 'web' AND (source = original_name OR source = 'Pasted text' OR source = '')",
                vec![Val::Text(db::USER_ENTERED.into())],
            )
            .await?;
        }
        // Version 3: a permanent id per recipe so files can move between databases.
        if !self.has_column("recipes", "uid").await? {
            let col = if self.kind == Kind::MySql { "VARCHAR(40) NOT NULL DEFAULT ''" } else { "TEXT NOT NULL DEFAULT ''" };
            self.exec(&format!("ALTER TABLE recipes ADD COLUMN uid {col}")).await?;
        }
        // Version 4: per-recipe measurement choice ('' = app default, 'metric', 'us').
        if !self.has_column("recipes", "units").await? {
            let col = if self.kind == Kind::MySql { "VARCHAR(10) NOT NULL DEFAULT ''" } else { "TEXT NOT NULL DEFAULT ''" };
            self.exec(&format!("ALTER TABLE recipes ADD COLUMN units {col}")).await?;
        }
        // Version 5: fingerprint of the original file, for spotting duplicates
        // after the file itself has been thrown away.
        if !self.has_column("recipes", "original_hash").await? {
            let col = if self.kind == Kind::MySql { "VARCHAR(64) NOT NULL DEFAULT ''" } else { "TEXT NOT NULL DEFAULT ''" };
            self.exec(&format!("ALTER TABLE recipes ADD COLUMN original_hash {col}")).await?;
        }
        // Version 6: step-by-step photos (0 = an ordinary photo, not tied to a step).
        if !self.has_column("photos", "step").await? {
            let col = if self.kind == Kind::Sqlite { "INTEGER NOT NULL DEFAULT 0" } else { "BIGINT NOT NULL DEFAULT 0" };
            self.exec(&format!("ALTER TABLE photos ADD COLUMN step {col}")).await?;
        }
        // Version 7: the recycle bin. A deleted recipe has status 'deleted'; it
        // remembers when, and what its status was, so it can be put back.
        if !self.has_column("recipes", "deleted_at").await? {
            let col = if self.kind == Kind::MySql { "VARCHAR(32) NOT NULL DEFAULT ''" } else { "TEXT NOT NULL DEFAULT ''" };
            self.exec(&format!("ALTER TABLE recipes ADD COLUMN deleted_at {col}")).await?;
            self.exec(&format!("ALTER TABLE recipes ADD COLUMN prev_status {col}")).await?;
        }
        // Version 8: recipe stubs (1 = incomplete on purpose).
        if !self.has_column("recipes", "stub").await? {
            let col = if self.kind == Kind::Sqlite { "INTEGER NOT NULL DEFAULT 0" } else { "BIGINT NOT NULL DEFAULT 0" };
            self.exec(&format!("ALTER TABLE recipes ADD COLUMN stub {col}")).await?;
        }
        for r in self.rows("SELECT id FROM recipes WHERE uid = ''", vec![]).await? {
            let uid = uuid::Uuid::new_v4().to_string();
            self.exec_with("UPDATE recipes SET uid = ? WHERE id = ?", vec![Val::Text(uid), Val::Int(db::i(&r, "id"))]).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Draft;

    const NO: &(dyn Fn(&str) -> bool + Sync) = &|_| false;

    /// A test upgrade that moves data: the category becomes a table of its own.
    fn split_categories(w: &mut Work) -> Job<'_, ()> {
        Box::pin(async move {
            w.exec("ALTER TABLE recipes ADD COLUMN course TEXT NOT NULL DEFAULT ''").await?;
            w.exec("UPDATE recipes SET course = category").await?;
            w.exec("ALTER TABLE recipes DROP COLUMN category").await
        })
    }
    fn half_way(w: &mut Work) -> Job<'_, ()> {
        Box::pin(async move {
            w.exec("ALTER TABLE recipes DROP COLUMN category").await?;
            w.exec("DELETE FROM photos").await?;
            bail!("the power went out")
        })
    }
    fn loses_a_photo(w: &mut Work) -> Job<'_, ()> {
        Box::pin(async move { w.exec("DELETE FROM photos").await })
    }
    fn step(run: Run) -> Vec<Step> {
        vec![Step { to: 9, breaking: true, about: "Courses replace categories.", run }]
    }

    /// The databases to test with: SQLite, and PostgreSQL if RECIPEBOX_TEST_PG
    /// has the address of one that may be wiped.
    async fn databases(name: &str) -> Vec<(String, Db, PathBuf)> {
        let dir = std::env::temp_dir().join(format!("rb-start-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let url = crate::config::sqlite_url(&dir.join("box.db").display().to_string());
        let mut v = vec![(url.clone(), Db::open(&url).await.unwrap(), dir.clone())];
        if let Ok(pg) = std::env::var("RECIPEBOX_TEST_PG") {
            let url = format!("{pg}?options=-csearch_path%3D{name}");
            let db = Db::open(&url).await.unwrap();
            let mut w = Work::new(&db).await.unwrap();
            w.exec(&format!("DROP SCHEMA IF EXISTS {name} CASCADE")).await.unwrap();
            w.exec(&format!("CREATE SCHEMA {name}")).await.unwrap();
            v.push((url, db.clone(), dir.join("pg")));
        }
        v
    }

    async fn fill(db: &Db) -> i64 {
        let d = Draft { title: "Crêpes".into(), category: "Desserts".into(), ingredients: "- 2 eggs".into(), ..Default::default() };
        let id = db.insert_ready(&d).await.unwrap();
        db.add_photo(id, "image/jpeg", vec![0, 255, 7, 39]).await.unwrap();
        let g = db.create_plan("Week").await.unwrap();
        db.add_to_plan(g, id).await.unwrap();
        db.shop_add("eggs", "eggs", "2", "Crêpes", false).await.unwrap();
        db.set_units(id, "metric").await.unwrap();
        let gone = db.insert_ready(&Draft { title: "Old".into(), ..Default::default() }).await.unwrap();
        db.delete(gone).await.unwrap();
        id
    }

    fn files(dir: &Path) -> usize {
        std::fs::read_dir(dir).map(|d| d.count()).unwrap_or(0)
    }

    #[tokio::test]
    async fn a_new_database_and_one_that_is_up_to_date() {
        for (_, db, dir) in databases("fresh").await {
            let b = dir.join("backups");
            let gate = Gate { steps: STEPS, backups: &b, ask: NO };
            assert!(run(&db, &gate).await.unwrap().is_none());
            fill(&db).await;
            assert!(run(&db, &gate).await.unwrap().is_none());
            // One from before versions were kept, with everything in it already: no backup needed.
            Work::new(&db).await.unwrap().exec("DELETE FROM settings").await.unwrap();
            assert!(run(&db, &gate).await.unwrap().is_none());
            let mut w = Work::new(&db).await.unwrap();
            assert_eq!((w.state().await.unwrap().version, files(&b)), (Some(BASE), 0));
            // Every table is in TABLES, or backups would miss it.
            let sql = match db.kind {
                Kind::Sqlite => "SELECT COUNT(*) AS n FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
                _ => "SELECT COUNT(*) AS n FROM information_schema.tables WHERE table_schema = current_schema()",
            };
            assert_eq!(w.number(sql).await.unwrap(), TABLES.len() as i64);
        }
    }

    #[tokio::test]
    async fn very_old_databases() {
        for (_, db, dir) in databases("old").await {
            run(&db, &Gate { steps: STEPS, backups: &dir, ask: NO }).await.unwrap();
            let id = fill(&db).await;
            let mut w = Work::new(&db).await.unwrap();
            // Back to about version 3.
            for c in ["units", "original_hash", "deleted_at", "prev_status", "stub"] {
                w.exec(&format!("ALTER TABLE recipes DROP COLUMN {c}")).await.unwrap();
            }
            w.exec("ALTER TABLE photos DROP COLUMN step").await.unwrap();
            w.exec("UPDATE recipes SET uid = ''").await.unwrap();
            w.exec("DROP TABLE shopping").await.unwrap();
            w.exec("DELETE FROM settings").await.unwrap();
            drop(w);
            let b = dir.join("backups");
            let saved = run(&db, &Gate { steps: STEPS, backups: &b, ask: NO }).await.unwrap().expect("backed up first");
            let r = db.get(id).await.unwrap().unwrap();
            assert_eq!((r.draft.title.as_str(), r.stub, r.photos.len()), ("Crêpes", false, 1));
            assert!(!db.export_recipe(id).await.unwrap().unwrap().meta.uid.is_empty());
            // The old backup can be opened, or restored, and is upgraded then.
            restore(&db, &saved, STEPS, &b).await.unwrap();
            run(&db, &Gate { steps: STEPS, backups: &b, ask: NO }).await.unwrap();
            assert_eq!(db.get(id).await.unwrap().unwrap().draft.title, "Crêpes");
        }
    }

    #[tokio::test]
    async fn converting_data() {
        for (_, db, dir) in databases("convert").await {
            run(&db, &Gate { steps: STEPS, backups: &dir, ask: NO }).await.unwrap();
            let id = fill(&db).await;
            let b = dir.join("backups");
            let asked = std::sync::Mutex::new(vec![]);
            let steps = step(split_categories);

            // A server's people are asked first; saying no changes nothing.
            if db.kind != Kind::Sqlite {
                let e = run(&db, &Gate { steps: &steps, backups: &b, ask: NO }).await.unwrap_err().to_string();
                assert!(e.contains("nothing was changed"), "{e}");
                assert_eq!((files(&b), db.get(id).await.unwrap().unwrap().draft.category.as_str()), (0, "Desserts"));
            }
            let ask = |q: &str| { asked.lock().unwrap().push(q.to_string()); true };
            let saved = run(&db, &Gate { steps: &steps, backups: &b, ask: &ask }).await.unwrap().unwrap();
            assert_eq!(asked.lock().unwrap().len(), (db.kind != Kind::Sqlite) as usize, "a local file just gets upgraded");
            if let Some(q) = asked.lock().unwrap().first() {
                assert!(q.contains("Courses replace categories.") && q.contains("web viewer"), "{q}");
            }
            let mut w = Work::new(&db).await.unwrap();
            let rows = w.rows("SELECT course FROM recipes WHERE id = ?", vec![Val::Int(id)]).await.unwrap();
            assert_eq!(db::s(&rows[0], "course"), "Desserts");
            drop(w);

            // Copies that don't know version 9 stop, and change nothing.
            let e = run(&db, &Gate { steps: STEPS, backups: &b, ask: NO }).await.unwrap_err();
            assert!(e.is::<TooOld>());
            assert!(look(&db).await.is_err());

            // Going back: the backup from before has the old structure and all the data.
            restore(&db, &saved, &steps, &b).await.unwrap();
            run(&db, &Gate { steps: STEPS, backups: &b, ask: NO }).await.unwrap();
            let r = db.get(id).await.unwrap().unwrap();
            assert_eq!((r.draft.category.as_str(), r.units.as_str()), ("Desserts", "metric"));
            assert_eq!(db.photo(r.photos[0].id).await.unwrap().unwrap(), vec![0, 255, 7, 39]);
            assert_eq!((db.deleted().await.unwrap().len(), db.shopping().await.unwrap().len()), (1, 1));
            let g = db.plans().await.unwrap()[0].0;
            assert_eq!(db.plan_list(g).await.unwrap()[0].0.id, id);
            // New recipes get new numbers.
            assert!(db.insert_ready(&Draft { title: "New".into(), ..Default::default() }).await.unwrap() > id + 1);
        }
    }

    #[tokio::test]
    async fn failing_half_way() {
        for (_, db, dir) in databases("fail").await {
            run(&db, &Gate { steps: STEPS, backups: &dir, ask: NO }).await.unwrap();
            let id = fill(&db).await;
            let b = dir.join("backups");
            for (bad, why) in [(half_way as Run, "the power went out"), (loses_a_photo as Run, "photos: there were 1, and 0")] {
                let e = format!("{:#}", run(&db, &Gate { steps: &step(bad), backups: &b, ask: &|_| true }).await.unwrap_err());
                assert!(e.contains(why) && e.contains("left as it was") && e.contains("before upgrade"), "{e}");
                let r = db.get(id).await.unwrap().unwrap();
                assert_eq!((r.draft.category.as_str(), r.photos.len()), ("Desserts", 1));
                assert!(run(&db, &Gate { steps: STEPS, backups: &b, ask: NO }).await.unwrap().is_none(), "still works with this version");
            }
            // No backup, no upgrade.
            let blocked = dir.join("not-a-folder");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(&blocked, "x").unwrap();
            let e = format!("{:#}", run(&db, &Gate { steps: &step(split_categories), backups: &blocked, ask: &|_| true }).await.unwrap_err());
            assert!(e.contains("nothing was changed"), "{e}");
            assert_eq!(db.get(id).await.unwrap().unwrap().draft.category, "Desserts");
        }
    }

    #[tokio::test]
    async fn two_at_once() {
        for (url, db, dir) in databases("twice").await {
            run(&db, &Gate { steps: STEPS, backups: &dir, ask: NO }).await.unwrap();
            fill(&db).await;
            let b = dir.join("backups");
            let other = Db::open(&url).await.unwrap();
            let (s1, s2) = (step(split_categories), step(split_categories));
            let (g1, g2) = (Gate { steps: &s1, backups: &b, ask: &|_| true }, Gate { steps: &s2, backups: &b, ask: &|_| true });
            let (x, y) = tokio::join!(run(&db, &g1), run(&other, &g2));
            if db.kind == Kind::Sqlite {
                assert!(x.is_ok() || y.is_ok()); // (two copies on one computer can't run at once anyway)
            } else {
                assert_eq!(x.unwrap().is_some() as u8 + y.unwrap().is_some() as u8, 1, "one upgrades, the other finds it done");
            }
        }
    }

    #[tokio::test]
    async fn backups_move_between_kinds_and_strangers_are_refused() {
        let dbs = databases("move").await;
        for (_, db, dir) in &dbs {
            run(db, &Gate { steps: STEPS, backups: dir, ask: NO }).await.unwrap();
        }
        let id = fill(&dbs[0].1).await;
        let file = dbs[0].2.join("mine.db");
        back_up_now(&dbs[0].1, &file).await.unwrap();
        for (_, db, dir) in &dbs {
            let b = dir.join("backups");
            restore(db, &file, STEPS, &b).await.unwrap();
            assert_eq!(db.get(id).await.unwrap().unwrap().photos.len(), 1);
            let junk = dbs[0].2.join("junk.db");
            std::fs::write(&junk, "hello").unwrap();
            assert!(restore(db, &junk, STEPS, &b).await.unwrap_err().to_string().contains("isn't a Recipe Box backup"));
            assert!(restore(db, &dbs[0].2.join("nothing.db"), STEPS, &b).await.is_err());
            assert_eq!(db.get(id).await.unwrap().unwrap().photos.len(), 1, "still there");
            for _ in 0..KEEP + 2 {
                restore(db, &file, STEPS, &b).await.unwrap();
            }
            assert_eq!(files(&b), KEEP);
        }
    }
}

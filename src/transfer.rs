//! Moving recipes between Recipe Boxes and databases.
//!
//! A recipe file (`recipebox.export`, `recipebox.import`) is a zip:
//!   manifest.json             format name and version
//!   recipes.json              every recipe's text fields
//!   photos/<uid>-<n>.jpg      photos
//!   originals/<uid>/<name>    the document each recipe came from
//!
//! Every recipe has a permanent id (uid). Importing a recipe you already have
//! replaces your copy only if the incoming one was changed more recently, so
//! files can go back and forth without duplicates.

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::Path;

use crate::db::Db;
use crate::model::Fact;

const FORMAT: &str = "recipebox";
const VERSION: u32 = 1;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RecipeMeta {
    pub uid: String,
    pub title: String,
    pub description: String,
    pub category: String,
    pub cuisine: String,
    pub tags: Vec<String>,
    pub source: String,
    pub source_url: String,
    pub facts: Vec<Fact>,
    pub ingredients: String,
    pub instructions: String,
    pub notes: String,
    pub raw_text: String,
    pub original_name: String,
    pub original_mime: String,
    pub parsed_by: String,
    pub created_at: String,
    pub updated_at: String,
    pub status: String,
    pub error: String,
    pub origin: String,
    /// In the file only: photo file names, main photo first.
    pub photos: Vec<PhotoRef>,
    /// In the file only: where the original document is stored.
    pub original_file: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PhotoRef {
    pub file: String,
    pub main: bool,
    /// The step it illustrates (0 = an ordinary photo). Older files lack it.
    #[serde(default)]
    pub step: i64,
}

/// One recipe with its photos (main flag, step, JPEG bytes) and original document.
pub struct Item {
    pub meta: RecipeMeta,
    pub photos: Vec<(bool, i64, Vec<u8>)>,
    pub original: Option<Vec<u8>>,
}

#[derive(Default, Debug)]
pub struct ImportResult {
    pub added: usize,
    pub updated: usize,
    pub skipped: usize,
    /// Recipes that were added or updated.
    pub ids: Vec<i64>,
}

impl ImportResult {
    pub fn summary(&self) -> String {
        let mut parts = vec![];
        if self.added > 0 { parts.push(format!("{} added", self.added)); }
        if self.updated > 0 { parts.push(format!("{} updated", self.updated)); }
        if self.skipped > 0 { parts.push(format!("{} already up to date", self.skipped)); }
        if parts.is_empty() { "Nothing to import".into() } else { parts.join(", ") }
    }
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    format: String,
    version: u32,
    exported_at: String,
    recipes: usize,
}

/// Read recipes from a database (all of them, or just `ids`).
pub async fn collect(db: &Db, ids: Option<&[i64]>) -> Result<Vec<Item>> {
    let ids = match ids {
        Some(i) => i.to_vec(),
        None => db.all_ids().await?,
    };
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(item) = db.export_recipe(id).await? {
            out.push(item);
        }
    }
    Ok(out)
}

/// Write a recipe file.
pub fn write_file(path: &Path, items: &[Item]) -> Result<()> {
    let tmp = path.with_extension("partial");
    let file = std::fs::File::create(&tmp).with_context(|| format!("couldn't create {}", tmp.display()))?;
    let mut zip = zip::ZipWriter::new(file);
    let text = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);

    let mut metas = Vec::with_capacity(items.len());
    for item in items {
        let mut m = item.meta.clone();
        m.photos.clear();
        for (n, (main, step, data)) in item.photos.iter().enumerate() {
            let name = format!("photos/{}-{}.jpg", m.uid, n + 1);
            zip.start_file(&name, stored)?; // JPEGs don't compress further
            zip.write_all(data)?;
            m.photos.push(PhotoRef { file: name, main: *main, step: *step });
        }
        m.original_file = None;
        if let Some(orig) = &item.original {
            let base = if m.original_name.is_empty() { "original".to_string() } else { safe_name(&m.original_name) };
            let name = format!("originals/{}/{}", m.uid, base);
            zip.start_file(&name, text)?;
            zip.write_all(orig)?;
            m.original_file = Some(name);
        }
        metas.push(m);
    }
    let manifest = Manifest {
        format: FORMAT.into(),
        version: VERSION,
        exported_at: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        recipes: metas.len(),
    };
    zip.start_file("manifest.json", text)?;
    zip.write_all(serde_json::to_string_pretty(&manifest)?.as_bytes())?;
    zip.start_file("recipes.json", text)?;
    zip.write_all(serde_json::to_string_pretty(&metas)?.as_bytes())?;
    zip.finish()?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Read a recipe file.
pub fn read_file(path: &Path) -> Result<Vec<Item>> {
    let file = std::fs::File::open(path).with_context(|| format!("couldn't open {}", path.display()))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|_| anyhow!("That isn't a Recipe Box file."))?;
    let manifest: Manifest = {
        let mut s = String::new();
        zip.by_name("manifest.json").map_err(|_| anyhow!("That isn't a Recipe Box file."))?.read_to_string(&mut s)?;
        serde_json::from_str(&s)?
    };
    if manifest.format != FORMAT {
        bail!("That isn't a Recipe Box file.");
    }
    if manifest.version > VERSION {
        bail!("That file was made by a newer Recipe Box. Update this copy first.");
    }
    let metas: Vec<RecipeMeta> = {
        let mut s = String::new();
        zip.by_name("recipes.json")?.read_to_string(&mut s)?;
        serde_json::from_str(&s)?
    };
    let mut read = |name: &str| -> Option<Vec<u8>> {
        let mut f = zip.by_name(name).ok()?;
        let mut v = Vec::new();
        f.read_to_end(&mut v).ok()?;
        Some(v)
    };
    let mut items = Vec::with_capacity(metas.len());
    for mut m in metas {
        if m.uid.is_empty() {
            m.uid = uuid::Uuid::new_v4().to_string();
        }
        let photos = m.photos.iter().filter_map(|p| read(&p.file).map(|d| (p.main, p.step, d))).collect();
        let original = m.original_file.as_deref().and_then(&mut read);
        items.push(Item { meta: m, photos, original });
    }
    Ok(items)
}

/// Merge recipes into a database: new ones are added; ones we already have
/// are replaced only if the incoming copy is newer.
pub async fn import(db: &Db, items: &[Item]) -> Result<ImportResult> {
    let mut res = ImportResult::default();
    for item in items {
        match db.find_uid(&item.meta.uid).await? {
            None => {
                res.ids.push(db.put_recipe(None, item).await?);
                res.added += 1;
            }
            Some((id, updated)) if item.meta.updated_at > updated => {
                db.put_recipe(Some(id), item).await?;
                res.ids.push(id);
                res.updated += 1;
            }
            Some(_) => res.skipped += 1,
        }
    }
    Ok(res)
}

fn safe_name(s: &str) -> String {
    let n: String = s.chars().map(|c| if c.is_alphanumeric() || " .-_()".contains(c) { c } else { '_' }).collect();
    if n.trim().is_empty() { "original".into() } else { n }
}

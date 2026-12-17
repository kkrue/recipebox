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
//!
//! Picked recipes (Export Recipe) go in a plain .zip instead, one folder each:
//!   Meatloaf/recipe.json      the recipe's text fields
//!   Meatloaf/main.jpg, photo-2.jpg, step-3.jpg ...
//! Each folder stands on its own. These are added one by one, with the usual
//! duplicate check, and never replace anything.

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
    pub stub: bool,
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
#[derive(Debug)]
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

const RECIPE_FORMAT: &str = "recipebox-recipe";
const RECIPE_VERSION: u32 = 1;

/// recipe.json
#[derive(Serialize, Deserialize)]
struct RecipeFile {
    format: String,
    version: u32,
    #[serde(flatten)]
    recipe: RecipeMeta,
}

/// Write picked recipes to a zip, each in a folder named after it.
pub fn write_recipes(path: &Path, items: &[Item]) -> Result<()> {
    let tmp = path.with_extension("partial");
    let file = std::fs::File::create(&tmp).with_context(|| format!("couldn't create {}", tmp.display()))?;
    let mut zip = zip::ZipWriter::new(file);
    let text = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let mut used = std::collections::HashSet::new();
    for item in items {
        let base = crate::gui::safe_filename(&item.meta.title);
        let mut dir = base.clone();
        let mut n = 2;
        while !used.insert(dir.to_lowercase()) {
            dir = format!("{base} ({n})");
            n += 1;
        }
        let mut m = item.meta.clone();
        m.status = "ready".into();
        m.error.clear(); // notes are about this copy
        m.original_file = None;
        m.photos.clear();
        let mut names = std::collections::HashSet::new();
        for (i, (main, step, data)) in item.photos.iter().enumerate() {
            let base = match (main, step) {
                (true, _) => "main".to_string(),
                (_, 0) => format!("photo-{}", i + 1),
                (_, s) => format!("step-{s}"),
            };
            let mut name = format!("{base}.jpg");
            let mut n = 2;
            while !names.insert(name.clone()) {
                name = format!("{base}-{n}.jpg");
                n += 1;
            }
            zip.start_file(format!("{dir}/{name}"), stored)?;
            zip.write_all(data)?;
            m.photos.push(PhotoRef { file: name, main: *main, step: *step });
        }
        zip.start_file(format!("{dir}/recipe.json"), text)?;
        let f = RecipeFile { format: RECIPE_FORMAT.into(), version: RECIPE_VERSION, recipe: m };
        zip.write_all(serde_json::to_string_pretty(&f)?.as_bytes())?;
    }
    zip.finish()?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Read a zip made by `write_recipes` (also after being unpacked and zipped again).
pub fn read_recipes(path: &Path) -> Result<Vec<Item>> {
    const NOT_OURS: &str = "That file wasn't made by Export Recipe.";
    // Far more than any real recipe; a damaged or hostile file can't fill the memory.
    const MAX_FILE: u64 = 50 * 1024 * 1024;
    let file = std::fs::File::open(path).with_context(|| format!("couldn't open {}", path.display()))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|_| anyhow!(NOT_OURS))?;
    if zip.by_name("manifest.json").is_ok() {
        bail!("That file holds a whole recipe box. To bring it in, use Settings \u{2192} Recipe files \u{2192} Import Recipes.");
    }
    let found: Vec<String> = zip
        .file_names()
        .filter(|n| (*n == "recipe.json" || n.ends_with("/recipe.json")) && !n.starts_with("__MACOSX/"))
        .map(String::from)
        .collect();
    let mut read = |name: &str| -> Option<Vec<u8>> {
        let f = zip.by_name(name).ok()?;
        let mut v = Vec::new();
        f.take(MAX_FILE + 1).read_to_end(&mut v).ok()?;
        (v.len() as u64 <= MAX_FILE).then_some(v)
    };
    let mut items = vec![];
    for name in found {
        let dir = name.strip_suffix("recipe.json").unwrap_or("");
        let json = read(&name).ok_or_else(|| anyhow!("{name} in that file is damaged."))?;
        // Other programs' recipe.json files aren't ours.
        let Ok(head) = serde_json::from_slice::<serde_json::Value>(&json) else { continue };
        if head["format"] != RECIPE_FORMAT {
            continue;
        }
        if head["version"].as_u64().unwrap_or(0) > RECIPE_VERSION as u64 {
            bail!("That file was made by a newer Recipe Box. Update this copy first.");
        }
        let mut m = serde_json::from_value::<RecipeFile>(head).with_context(|| format!("{name} in that file is damaged"))?.recipe;
        if m.title.trim().is_empty() {
            m.title = "Untitled recipe".into();
        }
        let photos = m
            .photos
            .iter()
            .filter_map(|p| {
                let d = read(&format!("{dir}{}", p.file))?;
                // Ours are JPEGs already; anything else must at least be a picture.
                let jpeg = matches!(image25::guess_format(&d), Ok(image25::ImageFormat::Jpeg));
                let d = if jpeg { d } else { crate::engine::normalize_photo(&d).ok()? };
                Some((p.main, p.step.max(0), d))
            })
            .collect();
        items.push(Item { meta: m, photos, original: None });
    }
    if items.is_empty() {
        bail!(NOT_OURS);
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

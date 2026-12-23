//! The non-GUI half of the app: database, Ollama, and the import queue worker.
//! The GUI holds an `Arc<Engine>` and runs async calls on the engine's tokio
//! runtime. The worker processes one queued item at a time in the background
//! and pokes the GUI when something changes.

use anyhow::{anyhow, Result};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

use crate::ai::{self, Ai, ModelInfo};
use crate::cloud::{Cloud, Provider};
use crate::config::Config;
use crate::db::{domain_of, Db, Identity};
use crate::model::{Draft, RecipeUpdate};
use crate::{extract, web};

#[derive(Clone, Default)]
pub struct AiStatus {
    pub reachable: bool,
    pub checked: bool,
    pub model: Option<String>,
    pub vision_model: Option<String>,
    pub text_models: Vec<String>,
    pub vision_models: Vec<String>,
    /// (model, percent, status text, finished)
    pub pull: Option<(String, u8, String, bool)>,
    /// Set when a cloud AI (Gemini, Claude) is chosen instead of Ollama.
    pub provider: Option<Provider>,
    /// Why the cloud AI isn't usable (bad key, offline...).
    pub error: Option<String>,
}

pub struct Engine {
    pub db: Db,
    ai: Mutex<Ai>,
    cfg: Mutex<Config>,
    pub rt: tokio::runtime::Handle,
    wake: Notify,
    /// Bumped whenever data changes in the background; the GUI watches it.
    pub generation: AtomicU64,
    /// What the worker is doing right now (for the status line).
    pub working_on: Mutex<Option<String>>,
    pub ai_status: Mutex<AiStatus>,
    repaint: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    /// "Process recipes for someone": recipes to finish, then the file to write.
    batch: Mutex<Option<(Vec<i64>, PathBuf, Vec<String>)>>,
    /// Messages for the GUI to show (text, is_error, file to reveal).
    pub notices: Mutex<Vec<(String, bool, Option<PathBuf>)>>,
    /// Documents that turned out to hold several recipes, waiting for an answer.
    pub several: Mutex<Vec<Several>>,
}

/// One document, several recipes: what should become of them?
#[derive(Clone, Debug)]
pub struct Several {
    /// The recipe they're all in now.
    pub id: i64,
    /// Each one, already read.
    pub recipes: Vec<Draft>,
    text: String,
    parsed_by: String,
    photos: Vec<PagePhoto>,
}

#[derive(Clone, Debug)]
struct PagePhoto {
    id: i64,
    /// The words printed by it.
    words: String,
    /// All the text of the page it was on.
    page: String,
}

impl Engine {
    pub fn new(db: Db, cfg: Config, rt: tokio::runtime::Handle) -> Arc<Self> {
        Arc::new(Self {
            ai: Mutex::new(Ai::new(&cfg.ollama_url)),
            db,
            cfg: Mutex::new(cfg),
            rt,
            wake: Notify::new(),
            generation: AtomicU64::new(1),
            working_on: Mutex::new(None),
            ai_status: Mutex::new(AiStatus::default()),
            repaint: Mutex::new(None),
            batch: Mutex::new(None),
            notices: Mutex::new(vec![]),
            several: Mutex::new(vec![]),
        })
    }

    pub fn cfg(&self) -> Config {
        self.cfg.lock().unwrap().clone()
    }

    pub fn ai(&self) -> Ai {
        self.ai.lock().unwrap().clone()
    }

    /// The cloud AI, if one is chosen in Settings (instead of Ollama).
    /// Its key is read from the password store the first time it's needed
    /// (never for Ollama), then kept in memory.
    pub fn cloud(&self) -> Option<Cloud> {
        let provider = Provider::from_setting(&self.cfg().ai_provider)?;
        if provider == Provider::Local {
            // The key is optional here: only open the password store if one was saved.
            let (url, saved, mut key) = { let c = self.cfg.lock().unwrap(); (c.local_url.clone(), c.local_key_saved, c.local_key.clone()) };
            if saved && key.is_empty() {
                key = crate::secrets::get("local");
                self.cfg.lock().unwrap().local_key = key.clone();
            }
            return Some(Cloud::local(&url, &key));
        }
        let (name, key) = {
            let c = self.cfg.lock().unwrap();
            match provider {
                Provider::Gemini => ("gemini", c.gemini_key.clone()),
                Provider::OpenAI => ("openai", c.openai_key.clone()),
                Provider::Claude | Provider::Local => ("claude", c.claude_key.clone()),
            }
        };
        let key = if key.is_empty() {
            let k = crate::secrets::get(name);
            let mut guard = self.cfg.lock().unwrap();
            let c = &mut *guard;
            let (slot, saved) = match provider {
                Provider::Gemini => (&mut c.gemini_key, &mut c.gemini_key_saved),
                Provider::OpenAI => (&mut c.openai_key, &mut c.openai_key_saved),
                Provider::Claude | Provider::Local => (&mut c.claude_key, &mut c.claude_key_saved),
            };
            *slot = k.clone();
            if *saved != !k.is_empty() {
                *saved = !k.is_empty();
                let _ = c.save();
            }
            k
        } else {
            key
        };
        Some(Cloud::new(provider, &key))
    }

    /// Choose the AI: "ollama", "gemini" or "claude", with its key and model
    /// (empty model = pick automatically). Saved right away.
    /// The local server's address (Settings), then re-check it.
    pub async fn set_local_url(&self, url: &str) -> Result<()> {
        {
            let mut c = self.cfg.lock().unwrap();
            c.local_url = url.trim().to_string();
            c.save()?;
        }
        self.ai_status.lock().unwrap().checked = false;
        self.refresh_ai_status().await;
        self.changed();
        self.kick();
        Ok(())
    }

    pub async fn set_provider(&self, provider: &str, key: Option<&str>, model: Option<&str>) -> Result<()> {
        {
            let mut c = self.cfg.lock().unwrap();
            c.ai_provider = provider.to_string();
            match provider {
                "gemini" => {
                    if let Some(k) = key {
                        crate::secrets::set("gemini", k)?;
                        c.gemini_key = k.trim().to_string();
                        c.gemini_key_saved = !c.gemini_key.is_empty();
                    }
                    if let Some(m) = model { c.gemini_model = m.to_string(); }
                }
                "claude" => {
                    if let Some(k) = key {
                        crate::secrets::set("claude", k)?;
                        c.claude_key = k.trim().to_string();
                        c.claude_key_saved = !c.claude_key.is_empty();
                    }
                    if let Some(m) = model { c.claude_model = m.to_string(); }
                }
                "openai" => {
                    if let Some(k) = key {
                        crate::secrets::set("openai", k)?;
                        c.openai_key = k.trim().to_string();
                        c.openai_key_saved = !c.openai_key.is_empty();
                    }
                    if let Some(m) = model { c.openai_model = m.to_string(); }
                }
                "local" => {
                    if let Some(k) = key {
                        crate::secrets::set("local", k)?;
                        c.local_key = k.trim().to_string();
                        c.local_key_saved = !c.local_key.is_empty();
                    }
                    if let Some(m) = model { c.local_model = m.to_string(); }
                }
                _ => {}
            }
            c.save()?;
        }
        self.ai_status.lock().unwrap().checked = false;
        self.refresh_ai_status().await;
        self.changed();
        self.kick();
        Ok(())
    }

    /// Change AI settings (saved to recipebox.toml right away).
    pub async fn set_ai(&self, ollama_url: &str, model: &str, vision: &str) -> Result<()> {
        {
            let mut c = self.cfg.lock().unwrap();
            if !ollama_url.trim().is_empty() && ollama_url.trim() != c.ollama_url {
                c.ollama_url = ollama_url.trim().trim_end_matches('/').to_string();
                *self.ai.lock().unwrap() = Ai::new(&c.ollama_url);
            }
            if !model.is_empty() { c.model = model.to_string(); }
            if !vision.is_empty() { c.vision_model = vision.to_string(); }
            c.save()?;
        }
        self.refresh_ai_status().await;
        self.kick();
        Ok(())
    }

    pub fn set_measurements(&self, m: &str) -> Result<()> {
        let mut c = self.cfg.lock().unwrap();
        c.measurements = m.to_string();
        c.save()
    }

    /// Change the scanning settings.
    pub fn set_scan(&self, change: impl FnOnce(&mut Config)) -> Result<()> {
        let mut c = self.cfg.lock().unwrap();
        change(&mut c);
        c.save()
    }

    /// Save a new database address (takes effect after restart).
    pub fn set_database_url(&self, url: &str) -> Result<()> {
        let mut c = self.cfg.lock().unwrap();
        c.database_url = url.to_string();
        c.save()
    }

    /// The GUI registers a callback so background work can trigger a redraw.
    pub fn set_repaint(&self, f: impl Fn() + Send + Sync + 'static) {
        *self.repaint.lock().unwrap() = Some(Box::new(f));
    }

    pub fn changed(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        if let Some(f) = self.repaint.lock().unwrap().as_ref() {
            f();
        }
    }

    // ---------- adding things to the queue (fast; called from the GUI) ----------

    pub async fn add_file(&self, path: &Path) -> Result<i64> {
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "file".into());
        let bytes = tokio::fs::read(path).await.map_err(|e| anyhow!("Couldn't read {name}: {e}"))?;
        // Links dragged out of a browser arrive as .webloc / .url files.
        if let Some(url) = link_file_url(&name, &bytes) {
            return self.add_url(&url).await;
        }
        let title = path.file_stem().map(|n| n.to_string_lossy().replace('_', " ")).unwrap_or(name.clone());
        let id = self.db.enqueue("upload", &title, "", &name, Some(bytes), "").await?;
        self.kick();
        Ok(id)
    }

    /// Something about to be added that looks like a recipe already in the box.
    /// Returns the existing recipe's title. Checked before anything is queued.
    pub async fn suspect_duplicate(&self, item: &Incoming) -> Result<Option<String>> {
        let known = self.db.identities().await?;
        match item {
            Incoming::File(path) => {
                let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                let bytes = tokio::fs::read(path).await.unwrap_or_default();
                if let Some(url) = link_file_url(&name, &bytes) {
                    return Ok(same_url(&known, &url));
                }
                // The very same file added before (by fingerprint, so it works
                // after the original itself was thrown away, and under any name).
                let hash = crate::db::file_hash(&bytes);
                if let Some(k) = known.iter().find(|k| k.hash == hash) {
                    return Ok(Some(k.title.clone()));
                }
                // The same recipe text, from any file (no AI needed to pull text).
                let n = name.clone();
                let b = bytes.clone();
                if let Ok(Ok(extract::Extracted::Text(t))) = tokio::task::spawn_blocking(move || extract::extract(&n, &b)).await {
                    let (t, from) = extract::strip_print_marks(&t);
                    // A web page printed to PDF that's already in the box from its address.
                    if let Some(title) = from.as_deref().and_then(|u| same_url(&known, u)) {
                        return Ok(Some(title));
                    }
                    if let Some(title) = same_text(&known, &t) {
                        return Ok(Some(title));
                    }
                }
                let stem = path.file_stem().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                Ok(same_title(&known, &stem))
            }
            Incoming::Url(url) => Ok(same_url(&known, url)),
            Incoming::Spread { name, pdf } => {
                let hash = crate::db::file_hash(pdf);
                Ok(known.iter().find(|k| k.hash == hash).map(|k| k.title.clone()).or_else(|| same_title(&known, name)))
            }
            Incoming::Recipe(item) => {
                let m = &item.meta;
                if let Some((id, _)) = self.db.find_uid(&m.uid).await? {
                    if let Some(k) = known.iter().find(|k| k.id == id) {
                        return Ok(Some(k.title.clone()));
                    }
                }
                let url = if m.source_url.is_empty() { None } else { same_url(&known, &m.source_url) };
                Ok(url.or_else(|| same_title(&known, &m.title)).or_else(|| same_text(&known, &m.raw_text)))
            }
            Incoming::Text(text) => {
                if let Some(title) = same_text(&known, &extract::tidy(text)) {
                    return Ok(Some(title));
                }
                let first = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
                let first = first.trim_start_matches("Title:").trim();
                Ok(same_title(&known, first))
            }
        }
    }

    pub async fn add_url(&self, url: &str) -> Result<i64> {
        let url = url.trim();
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err(anyhow!("That doesn't look like a web address (needs http:// or https://)."));
        }
        let title = format!("Web page from {}", domain_of(url));
        let id = self.db.enqueue("web", &title, url, "", None, "").await?;
        self.kick();
        Ok(id)
    }

    pub async fn add_text(&self, text: &str) -> Result<i64> {
        let text = extract::tidy(text);
        if text.len() < 20 {
            return Err(anyhow!("That's too short to be a recipe."));
        }
        let title: String = text.lines().next().unwrap_or("Pasted recipe").chars().take(80).collect();
        let id = self.db.enqueue("text", &title, "", "pasted.txt", Some(text.clone().into_bytes()), &text).await?;
        self.kick();
        Ok(id)
    }

    /// Two flattened pages of a cookbook, as one item.
    pub async fn add_spread(&self, name: &str, pdf: &[u8]) -> Result<i64> {
        let id = self.db.enqueue("upload", &name.replace('_', " "), "", &format!("{name}.pdf"), Some(pdf.to_vec()), "").await?;
        self.kick();
        Ok(id)
    }

    /// Give each chosen recipe of a document (by position) its own entry. The
    /// first takes over the one that's there.
    pub async fn separate(&self, s: &Several, chosen: &[usize]) -> Result<Vec<i64>> {
        let r = self.db.get(s.id).await?.ok_or_else(|| anyhow!("That recipe isn't there any more."))?;
        let mut done: Vec<(i64, &Draft)> = vec![];
        for d in chosen.iter().filter_map(|i| s.recipes.get(*i)) {
            let raw = ai::only(&d.title, &s.text);
            let id = if done.is_empty() { s.id } else { self.db.enqueue_as("processing", &r.origin, &d.title, &r.source_url, &r.original_name, None, &raw).await? };
            self.db.finish(id, d, &raw, &s.parsed_by).await?;
            done.push((id, d));
        }
        if done.is_empty() {
            return Ok(vec![]);
        }
        // Each photo goes to the recipe on its page, at the step it's printed
        // by. If the page doesn't settle it, the best-matching step anywhere does.
        for p in &s.photos {
            let page = title_key(&p.page);
            let here: Vec<_> = done.iter().filter(|(_, d)| page.contains(&title_key(&d.title))).collect();
            let among = if here.len() == 1 { here.clone() } else { done.iter().collect() };
            let best = among
                .iter()
                .filter_map(|(id, d)| crate::photos::step_match(&p.words, &ai::steps(&d.instructions)).map(|(i, fit)| (*id, i as i64 + 1, fit)))
                .max_by(|a, b| a.2.total_cmp(&b.2));
            let (id, step) = match best {
                Some((id, step, _)) => (id, step),
                None if here.len() == 1 => (here[0].0, 0),
                None => (s.id, 0),
            };
            self.db.move_photo(p.id, id, step).await.ok(); // it may have been deleted meanwhile
        }
        for (id, d) in &done {
            self.flag_duplicate(*id, &d.title).await?;
        }
        self.changed();
        Ok(done.into_iter().map(|d| d.0).collect())
    }

    /// The recipes in a document, each read on its own, if there's more than
    /// one. Nothing if there's just one, or it can't tell.
    async fn read_several(&self, text: &str, file_name: &str) -> Option<(Vec<Draft>, String)> {
        if ai::is_only(text) || text.split_whitespace().count() < 30 {
            return None;
        }
        let titles = if let Some(cloud) = self.cloud() {
            cloud.list(&self.cloud_model().await.ok()?, text).await
        } else {
            let m = Ai::pick(&self.wanted_models().await.0, &self.ai().models().await.ok()?, false)?;
            self.ai().list(&m, text).await
        };
        let titles = titles.map_err(|e| eprintln!("listing the recipes failed: {e}")).ok()?;
        if titles.len() < 2 {
            return None;
        }
        let (mut all, mut by) = (vec![], String::new());
        for t in titles.iter().take(12) {
            let (d, b) = self.ask_ai(&ai::only(t, text), file_name).await.ok()?;
            by = b;
            // A title with no recipe to it (a chapter name, say) doesn't count.
            if !d.ingredients.trim().is_empty() {
                all.push(Draft { title: t.clone(), ..d });
            }
        }
        (all.len() > 1).then_some((all, by))
    }

    /// Save these recipes to a zip (see transfer.rs). Returns how many.
    pub async fn export_recipes(&self, ids: &[i64], path: &Path) -> Result<usize> {
        let items = crate::transfer::collect(&self.db, Some(ids)).await?;
        if items.is_empty() {
            return Err(anyhow!("Those recipes aren't there any more."));
        }
        let (n, p) = (items.len(), path.to_path_buf());
        tokio::task::spawn_blocking(move || crate::transfer::write_recipes(&p, &items)).await??;
        Ok(n)
    }

    /// Add the recipes in such a zip. Returns how many, and the ones held
    /// back as possible duplicates, with the title each one resembles.
    pub async fn import_recipes(&self, path: &Path) -> Result<(usize, Vec<(Incoming, String)>)> {
        let p = path.to_path_buf();
        let items = tokio::task::spawn_blocking(move || crate::transfer::read_recipes(&p)).await??;
        let (mut added, mut held) = (0, vec![]);
        for item in items {
            let item = Arc::new(item);
            let incoming = Incoming::Recipe(item.clone());
            match self.suspect_duplicate(&incoming).await? {
                Some(title) => held.push((incoming, title)),
                None => {
                    self.add_recipe(&item).await?;
                    added += 1;
                }
            }
        }
        Ok((added, held))
    }

    /// Add one recipe from a file, as a recipe of its own: it never replaces one.
    pub async fn add_recipe(&self, item: &crate::transfer::Item) -> Result<i64> {
        let mut meta = item.meta.clone();
        if meta.uid.is_empty() || self.db.find_uid(&meta.uid).await?.is_some() {
            meta.uid = uuid::Uuid::new_v4().to_string();
        }
        let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        meta.created_at = now.clone(); // "Added" is when it came into this box
        meta.updated_at = now;
        meta.status = "ready".into();
        meta.error.clear();
        let id = self.db.put_recipe(None, &crate::transfer::Item { meta, photos: item.photos.clone(), original: None }).await?;
        self.changed();
        Ok(id)
    }

    pub async fn requeue(&self, id: i64) -> Result<()> {
        self.db.requeue(id).await?;
        self.kick();
        Ok(())
    }

    fn kick(&self) {
        self.changed();
        self.wake.notify_one();
    }

    pub async fn save(&self, id: i64, u: &RecipeUpdate) -> Result<()> {
        self.db.update(id, u).await?;
        self.changed();
        Ok(())
    }

    /// Save a recipe typed into the New Recipe form, with its photos (already
    /// normalized). It shows at once, as typed, and goes in the queue for the
    /// AI to read like any other recipe (see `process`). A stub stays as typed:
    /// with little more than a title, the AI could make a recipe up.
    pub async fn add_manual(&self, d: Draft, stub: bool, photos: Vec<Vec<u8>>, step_photos: Vec<(i64, Vec<u8>)>) -> Result<i64> {
        let id = self.db.insert_ready(&d).await?;
        for p in photos {
            self.db.add_photo(id, "image/jpeg", p).await?;
        }
        for (step, p) in step_photos {
            self.db.add_step_photo(id, p, step).await?;
        }
        if stub {
            self.db.set_stub(id, true).await?;
            self.changed();
            return Ok(id);
        }
        self.requeue(id).await?; // last, so the AI doesn't start before the photos are in
        Ok(id)
    }

    pub async fn add_photo_file(&self, recipe_id: i64, path: &Path) -> Result<()> {
        let bytes = tokio::fs::read(path).await?;
        let jpg = tokio::task::spawn_blocking(move || normalize_photo(&bytes)).await??;
        self.db.add_photo(recipe_id, "image/jpeg", jpg).await?;
        self.changed();
        Ok(())
    }

    // ---------- recipe files ----------

    fn notice(&self, msg: impl Into<String>, error: bool, reveal: Option<PathBuf>) {
        self.notices.lock().unwrap().push((msg.into(), error, reveal));
        self.changed();
    }

    pub async fn export_all(&self, path: &Path) -> Result<usize> {
        let items = crate::transfer::collect(&self.db, None).await?;
        let n = items.len();
        let p = path.to_path_buf();
        tokio::task::spawn_blocking(move || crate::transfer::write_file(&p, &items)).await??;
        Ok(n)
    }

    pub async fn import_file(&self, path: &Path) -> Result<crate::transfer::ImportResult> {
        let p = path.to_path_buf();
        let items = tokio::task::spawn_blocking(move || crate::transfer::read_file(&p)).await??;
        let res = crate::transfer::import(&self.db, &items).await?;
        self.db.drop_processed_originals().await?;
        self.kick(); // imported items that were still queued get processed
        Ok(res)
    }

    /// Import someone's recipes, run everything that only got the basic
    /// parser through the AI, then write the results to `out`.
    pub async fn process_for_someone(&self, input: &Path, out: &Path) -> Result<String> {
        if self.ai_status.lock().unwrap().model.is_none() {
            return Err(anyhow!("This needs the AI, and none is working right now (see the AI section of Settings)."));
        }
        let p = input.to_path_buf();
        let items = tokio::task::spawn_blocking(move || crate::transfer::read_file(&p)).await??;
        let total = items.len();
        // Import every recipe (even ones we already have), so the result file is complete.
        let mut ids = vec![];
        let mut sent_times = vec![];
        for item in &items {
            sent_times.push(item.meta.updated_at.clone());
            let existing = self.db.find_uid(&item.meta.uid).await?;
            let id = match existing {
                Some((id, updated)) if item.meta.updated_at <= updated => id,
                Some((id, _)) => self.db.put_recipe(Some(id), item).await?,
                None => self.db.put_recipe(None, item).await?,
            };
            ids.push(id);
        }
        let todo = self.db.needing_ai(&ids).await?;
        for id in &todo {
            self.db.requeue(*id).await?;
        }
        *self.batch.lock().unwrap() = Some((ids, out.to_path_buf(), sent_times));
        self.kick();
        self.check_batch().await;
        Ok(format!("Imported {total} recipes; {} need the AI. The file will be written when they're done.", todo.len()))
    }

    /// Write the batch file once all its recipes are done.
    async fn check_batch(&self) {
        let Some((ids, out, sent_times)) = self.batch.lock().unwrap().clone() else { return };
        match self.db.pending_among(&ids).await {
            Ok(0) => {}
            _ => return,
        }
        *self.batch.lock().unwrap() = None;
        let res = async {
            let mut items = crate::transfer::collect(&self.db, Some(&ids)).await?;
            // The returned copies must count as newer than what was sent, even
            // if the other computer's clock runs ahead of this one.
            for (item, sent) in items.iter_mut().zip(&sent_times) {
                if item.meta.updated_at <= *sent {
                    item.meta.updated_at = one_second_after(sent);
                }
            }
            let p = out.clone();
            tokio::task::spawn_blocking(move || crate::transfer::write_file(&p, &items)).await??;
            anyhow::Ok(())
        }
        .await;
        match res {
            Ok(()) => self.notice(
                format!("Done: {} recipes written to {}", ids.len(), out.file_name().unwrap_or_default().to_string_lossy()),
                false,
                Some(out),
            ),
            Err(e) => self.notice(format!("Couldn't write the processed file: {e}"), true, None),
        }
    }

    pub fn batch_active(&self) -> bool {
        self.batch.lock().unwrap().is_some()
    }

    // ---------- models ----------

    async fn wanted_models(&self) -> (String, String) {
        let c = self.cfg();
        (c.model, c.vision_model)
    }

    /// Use imported settings, except the database (switched separately, since
    /// it may need a password) and the API keys this computer already has.
    pub async fn import_settings(&self, mut new: Config) -> Result<()> {
        {
            let mut cfg = self.cfg.lock().unwrap();
            new.database_url = cfg.database_url.clone();
            new.gemini_key = std::mem::take(&mut cfg.gemini_key);
            new.claude_key = std::mem::take(&mut cfg.claude_key);
            new.openai_key = std::mem::take(&mut cfg.openai_key);
            new.local_key = std::mem::take(&mut cfg.local_key);
            new.gemini_key_saved = cfg.gemini_key_saved;
            new.claude_key_saved = cfg.claude_key_saved;
            new.openai_key_saved = cfg.openai_key_saved;
            new.local_key_saved = cfg.local_key_saved;
            *cfg = new;
            cfg.save()?;
        }
        self.refresh_ai_status().await;
        self.changed();
        Ok(())
    }

    /// Remember not to ask about updates before `day`.
    pub fn set_update_later(&self, day: &str) {
        let mut cfg = self.cfg.lock().unwrap();
        cfg.update_later = day.to_string();
        let _ = cfg.save();
    }

    pub async fn refresh_ai_status(&self) {
        if let Some(cloud) = self.cloud() {
            let c = self.cfg();
            let want = match cloud.provider {
                Provider::Gemini => c.gemini_model,
                Provider::Claude => c.claude_model,
                Provider::OpenAI => c.openai_model,
                Provider::Local => c.local_model,
            };
            let res = cloud.models().await;
            let mut st = self.ai_status.lock().unwrap();
            st.checked = true;
            st.provider = Some(cloud.provider);
            match res {
                Ok(list) if !list.is_empty() => {
                    let m = if list.contains(&want) { want } else { list[0].clone() };
                    st.reachable = true;
                    st.error = None;
                    st.model = Some(m.clone());
                    st.vision_model = Some(m);
                    st.text_models = list.clone();
                    st.vision_models = list;
                }
                other => {
                    st.reachable = false;
                    st.error = Some(match other {
                        Err(e) => e.to_string(),
                        _ if cloud.provider == Provider::Local => "The local server has no model loaded.".into(),
                        _ => "This key has no models that can read recipes.".into(),
                    });
                    st.model = None;
                    st.vision_model = None;
                    st.text_models.clear();
                    st.vision_models.clear();
                }
            }
            return;
        }
        {
            let mut st = self.ai_status.lock().unwrap();
            st.provider = None;
            st.error = None;
        }
        let (want, want_v) = self.wanted_models().await;
        let models = self.ai().models().await;
        let mut st = self.ai_status.lock().unwrap();
        st.checked = true;
        match models {
            Ok(installed) => {
                st.reachable = true;
                st.model = Ai::pick(&want, &installed, false);
                st.vision_model = Ai::pick(&want_v, &installed, true);
                st.text_models = names(&installed, |m| m.has("completion"));
                st.vision_models = names(&installed, |m| m.has("completion") && m.has("vision"));
            }
            Err(_) => {
                st.reachable = false;
                st.model = None;
                st.vision_model = None;
                st.text_models.clear();
                st.vision_models.clear();
            }
        }
    }

    /// Download a model through Ollama in the background.
    pub fn start_pull(self: &Arc<Self>, model: String) {
        {
            let mut st = self.ai_status.lock().unwrap();
            if matches!(&st.pull, Some((_, _, _, false))) {
                return;
            }
            st.pull = Some((model.clone(), 0, "starting".into(), false));
        }
        let eng = self.clone();
        self.rt.spawn(async move {
            let e2 = eng.clone();
            let m2 = model.clone();
            let res = eng
                .ai()
                .pull(&model, move |pct, st| {
                    e2.ai_status.lock().unwrap().pull = Some((m2.clone(), pct, st.to_string(), false));
                    e2.changed();
                })
                .await;
            let msg = match res {
                Ok(()) => "done".to_string(),
                Err(e) => format!("failed: {e}"),
            };
            eng.ai_status.lock().unwrap().pull = Some((model, 100, msg, true));
            eng.refresh_ai_status().await;
            eng.kick(); // anything waiting on the AI can go now
        });
    }

    /// Have the AI organize a recipe's text. Returns (draft, parsed_by), or
    /// why it couldn't.
    async fn ask_ai(&self, text: &str, file_name: &str) -> std::result::Result<(Draft, String), String> {
        if let Some(cloud) = self.cloud() {
            let name = cloud.provider.name();
            let m = self.cloud_model().await.map_err(|e| format!("{name} isn't working: {e} Check Settings."))?;
            let d = cloud.structure(&m, text, file_name).await.map_err(|e| format!("{name} couldn't organize this ({e})."))?;
            return Ok((d, format!("AI ({name} {m})")));
        }
        let (want, _) = self.wanted_models().await;
        let installed = self
            .ai()
            .models()
            .await
            .map_err(|_| "No AI was available on this computer. If you have Ollama, start it.".to_string())?;
        let m = Ai::pick(&want, &installed, false).ok_or("None of the installed Ollama models can read text.")?;
        let d = self.ai().structure(&m, text, file_name).await.map_err(|e| format!("The AI step failed ({e})."))?;
        Ok((d, format!("AI ({m})")))
    }

    /// The cloud model to use, checking the key if it hasn't been yet.
    async fn cloud_model(&self) -> Result<String> {
        let need = { let st = self.ai_status.lock().unwrap(); !st.checked || st.provider.is_none() || st.model.is_none() };
        if need {
            self.refresh_ai_status().await;
        }
        let st = self.ai_status.lock().unwrap();
        st.model.clone().ok_or_else(|| anyhow!("{}", st.error.clone().unwrap_or_else(|| "No model available.".into())))
    }

    async fn read_image(&self, bytes: &[u8]) -> Result<String> {
        if let Some(cloud) = self.cloud() {
            let m = self.cloud_model().await.map_err(|e| anyhow!("Reading a photo of a recipe needs {}: {e}", cloud.provider.name()))?;
            return cloud.transcribe_image(&m, bytes).await;
        }
        let (_, want) = self.wanted_models().await;
        let installed = self
            .ai()
            .models()
            .await
            .map_err(|_| anyhow!("Reading a photo of a recipe needs Ollama running with a vision model."))?;
        let m = Ai::pick(&want, &installed, true).ok_or_else(|| anyhow!("No vision model is installed in Ollama (see AI settings)."))?;
        self.ai().transcribe_image(&m, bytes).await
    }

    // ---------- the worker ----------

    /// Process the queue forever. Call once at startup.
    /// Recipes in the recycle bin for more than 30 days go for good (checked
    /// at start-up; nothing runs in the background for it).
    pub async fn empty_old_deleted(&self) {
        let cutoff = (chrono::Local::now() - chrono::Duration::days(30)).format("%Y-%m-%d %H:%M:%S").to_string();
        if let Err(e) = self.db.purge_deleted(Some(&cutoff)).await {
            eprintln!("emptying the recycle bin failed: {e}");
        }
    }

    pub fn start_worker(self: &Arc<Self>) {
        let eng = self.clone();
        self.rt.spawn(async move {
            let _ = eng.db.reset_processing().await;
            loop {
                match eng.db.next_queued().await {
                    Ok(Some(item)) => {
                        let label = if item.origin == "web" {
                            domain_of(&item.source_url)
                        } else if item.origin == "manual" {
                            eng.db.get(item.id).await.ok().flatten().map(|r| r.draft.title).unwrap_or_default()
                        } else if item.origin == "text" || item.original_name.is_empty() {
                            "pasted text".into()
                        } else {
                            item.original_name.clone()
                        };
                        *eng.working_on.lock().unwrap() = Some(label);
                        eng.changed();
                        let id = item.id;
                        if let Err(e) = eng.process(item).await {
                            eprintln!("import {id} failed: {e}");
                            // A recipe that's already there stays as it is.
                            let there = matches!(eng.db.get(id).await, Ok(Some(r)) if r.draft.has_recipe());
                            let _ = if there { eng.db.keep(id, &unchanged(&e.to_string())).await } else { eng.db.fail(id, &e.to_string()).await };
                        }
                        *eng.working_on.lock().unwrap() = None;
                        eng.changed();
                        eng.check_batch().await;
                    }
                    Ok(None) => {
                        eng.check_batch().await;
                        // Sleep until something is added (or check again in a while).
                        let _ = tokio::time::timeout(Duration::from_secs(30), eng.wake.notified()).await;
                    }
                    Err(e) => {
                        eprintln!("queue error: {e}");
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    }
                }
            }
        });
    }

    async fn process(&self, item: crate::db::QueuedItem) -> Result<()> {
        // What's in the recipe already: typed in, or from an earlier run.
        let Some(before) = self.db.get(item.id).await? else { return Ok(()) };
        let typed = item.origin == "manual" || (item.raw_text.trim().is_empty() && item.origin != "web" && item.original.is_none() && before.draft.has_recipe());
        if typed {
            return self.process_typed(&before).await;
        }
        let mut photo: Option<Vec<u8>> = None;
        // Scanned pages and their text: kept until the end to cut the photos out.
        let mut pages: Vec<(Vec<u8>, String)> = vec![];
        // The web page a printed PDF came from, read off its footer.
        let mut found_source: Option<String> = None;
        // A file to read: dropped in, or what a web address turned out to be.
        let mut file: Option<(Vec<u8>, String)> = None;
        let text = if !item.raw_text.trim().is_empty() {
            // Re-run AI, or pasted text: the text is already here.
            item.raw_text.clone()
        } else if item.origin == "web" {
            match web::fetch(&item.source_url).await? {
                web::Fetched::Page(page) => {
                    if let Some(u) = &page.image_url {
                        photo = web::fetch_bytes(u).await.ok();
                    }
                    page.text
                }
                // The address was a PDF or a picture (a "Print recipe" link, say):
                // read it like a dropped file.
                web::Fetched::File { bytes, name } => {
                    file = Some((bytes, name));
                    String::new()
                }
            }
        } else {
            let bytes = item.original.clone().ok_or_else(|| anyhow!("The original file is missing."))?;
            file = Some((bytes, item.original_name.clone()));
            String::new()
        };
        let text = if let Some((bytes, name)) = file {
            // Photos inside a PDF (e.g. a recipe page saved from a browser).
            let is_pdf = extract::ext_of(&name) == "pdf";
            let pdf_photos = if is_pdf {
                let b = bytes.clone();
                tokio::task::spawn_blocking(move || extract::pdf_photos(&b)).await.unwrap_or_default()
            } else {
                vec![]
            };
            let original = bytes.clone();
            let text = tokio::task::spawn_blocking(move || extract::extract(&name, &bytes)).await?;
            // A PDF with (almost) no text but a page-sized picture is a scan:
            // read it like a photo of the page.
            let scanned = match &text {
                Ok(extract::Extracted::Text(t)) => t.split_whitespace().count() < 15,
                Ok(_) => false,
                Err(_) => true,
            };
            let text = match (scanned, pdf_photos.first()) {
                (true, Some((w, h, img))) if *w >= 800 || *h >= 800 => {
                    let found = tokio::task::spawn_blocking(move || extract::pdf_scans(&original)).await.unwrap_or_default();
                    if found.len() > 1 {
                        pages = self.read_pages(found).await?;
                        let all: Vec<&str> = pages.iter().map(|p| p.1.as_str()).filter(|t| !t.is_empty()).collect();
                        Ok(extract::Extracted::Text(all.join("\n\n")))
                    } else {
                        Ok(extract::Extracted::Image { bytes: img.clone(), mime: "image/png".into() })
                    }
                }
                _ => {
                    // Otherwise the biggest picture is the dish: the main photo.
                    if let Some((_, _, img)) = pdf_photos.into_iter().next() {
                        photo = Some(img);
                    }
                    text
                }
            };
            match text? {
                extract::Extracted::Text(t) if is_pdf => {
                    let (clean, from) = extract::strip_print_marks(&t);
                    found_source = from;
                    clean
                }
                extract::Extracted::Text(t) => t,
                extract::Extracted::Image { bytes, .. } => {
                    // Plain JPEG for the vision model, whatever the original format.
                    let b = bytes.clone();
                    let jpg = tokio::task::spawn_blocking(move || normalize_photo(&b)).await??;
                    let t = self.read_image(&jpg).await?;
                    pages = vec![(bytes, t.clone())];
                    t
                }
            }
        } else {
            text
        };

        let several = self.read_several(&text, &item.original_name).await;
        let read = match &several {
            Some((all, by)) => Ok((ai::together(all), by.clone())),
            None => self.ask_ai(&text, &item.original_name).await,
        };
        let (draft, parsed_by, warning) = match read {
            Ok((d, by)) => (d, by, None),
            // Running the AI again on a recipe that's fine mustn't make it worse.
            Err(why) if before.draft.has_recipe() => return self.db.keep(item.id, &unchanged(&why)).await,
            Err(why) => (
                ai::basic_parse(&text, &item.original_name),
                "basic parser".into(),
                Some(format!("{why} The basic parser was used instead. Try Re-run AI.")),
            ),
        };
        // Step photos go in before the recipe is marked ready, so it never
        // shows up without them.
        let mut photos = vec![];
        // A full-page picture goes in first, so it's the main photo.
        pages.sort_by_key(|p| !p.1.is_empty());
        for (bytes, words) in &pages {
            photos.extend(self.save_page_photos(item.id, bytes, words, &draft.instructions, parsed_by.starts_with("AI")).await);
        }
        self.db.finish(item.id, &draft, &text, &parsed_by).await?;
        if let Some(u) = &found_source {
            self.db.set_found_source(item.id, u).await?;
        }
        if let Some(w) = warning {
            // Keep the recipe, but show why it's rough.
            self.db.set_warning(item.id, &w).await?;
        }
        self.several.lock().unwrap().retain(|s| s.id != item.id);
        if let Some((recipes, by)) = several {
            if photos.is_empty() {
                // Read before: the photos are at their steps already.
                let steps = ai::steps(&before.draft.instructions);
                photos = before.photos.iter().filter(|p| p.step > 0).map(|p| PagePhoto { id: p.id, words: steps.get(p.step as usize - 1).cloned().unwrap_or_default(), page: String::new() }).collect();
            }
            if self.batch_active() {
                let names: Vec<&str> = recipes.iter().map(|d| d.title.as_str()).collect();
                self.db.set_warning(item.id, &format!("There are {} recipes here: {}. Re-run AI to separate them.", names.len(), names.join(", "))).await?;
            } else {
                // The user decides. Meanwhile they're together, so nothing is
                // lost if there's no answer; Re-run AI asks again.
                self.several.lock().unwrap().push(Several { id: item.id, recipes, text: text.clone(), parsed_by: by, photos });
            }
        }
        self.flag_duplicate(item.id, &draft.title).await?;
        if let Some(p) = photo.and_then(|p| normalize_photo(&p).ok()) {
            self.db.add_photo(item.id, "image/jpeg", p).await?;
        }
        Ok(())
    }

    /// Read each scanned page. Full-page pictures have no text (and mustn't be
    /// "read": the AI would make some up). One bad page doesn't spoil the rest.
    async fn read_pages(&self, found: Vec<Vec<u8>>) -> Result<Vec<(Vec<u8>, String)>> {
        let mut out = vec![];
        let mut trouble = None;
        for bytes in found.into_iter().take(30) {
            let b = bytes.clone();
            let (jpg, picture) = tokio::task::spawn_blocking(move || -> Result<(Vec<u8>, bool)> {
                let img = image25::load_from_memory(&b).map_err(|e| anyhow!("Couldn't read that page: {e}"))?;
                let picture = flatterscan::is_picture(&img.to_rgb8(), None);
                Ok((normalize_image(img)?, picture))
            })
            .await??;
            let text = if picture {
                String::new()
            } else {
                match self.read_image(&jpg).await {
                    Ok(t) => t,
                    Err(e) => {
                        trouble = Some(e);
                        String::new()
                    }
                }
            };
            out.push((bytes, text));
        }
        if out.iter().all(|p| p.1.is_empty()) {
            return Err(trouble.unwrap_or_else(|| anyhow!("There's no text on those pages, only pictures.")));
        }
        Ok(out)
    }

    /// A typed-in recipe is its own document: the AI reads what's in it now.
    /// Its title stays, its details always end up in the tan box, and step
    /// photos stay with their steps even if the AI merges or splits steps.
    async fn process_typed(&self, r: &crate::model::Recipe) -> Result<()> {
        let text = r.draft.as_text();
        if text.is_empty() {
            return self.db.keep(r.id, "There's nothing here for the AI to read yet. Add the recipe with Edit, then use Re-run AI.").await;
        }
        let (mut d, parsed_by) = match self.ask_ai(&text, "").await {
            Ok(x) => x,
            Err(why) => return self.db.keep(r.id, &unchanged(&why)).await,
        };
        if self.db.updated_at(r.id).await? != r.updated_at {
            return self.db.keep(r.id, "").await; // edited meanwhile: the edits win
        }
        keep_typed(&mut d, &r.draft);
        let (old, new) = (ai::steps(&r.draft.instructions), ai::steps(&d.instructions));
        for p in r.photos.iter().filter(|p| p.step > 0) {
            let text = old.get(p.step as usize - 1).cloned().unwrap_or_default();
            let step = crate::photos::step_for_text(&text, &new).map(|i| i as i64 + 1).unwrap_or_else(|| p.step.min(new.len().max(1) as i64));
            if step != p.step {
                self.db.set_photo_step(p.id, step).await?;
            }
        }
        // No duplicate note: the New Recipe form warned about the title already.
        self.db.finish(r.id, &d, "", &parsed_by).await
    }

    /// Backstop for duplicates the up-front check couldn't see (e.g. a scan
    /// with an unhelpful file name): flag it once the real title is known.
    async fn flag_duplicate(&self, id: i64, title: &str) -> Result<()> {
        let others: Vec<_> = self.db.identities().await?.into_iter().filter(|k| k.id != id).collect();
        if let Some(t) = same_title(&others, title) {
            let mut msg = format!("This might be a duplicate of \u{201c}{t}\u{201d}. If so, you can delete one with the trash can.");
            if let Some(w) = self.db.get(id).await?.map(|r| r.error).filter(|e| !e.is_empty()) {
                msg = format!("{w}\n{msg}");
            }
            self.db.set_warning(id, &msg).await?;
        }
        Ok(())
    }

    /// Cut the photos out of a scanned page and file each under the step it
    /// shows. Without the AI (or if it can't tell) they're ordinary photos,
    /// and can be moved to their steps by hand. Never fails the import.
    async fn save_page_photos(&self, id: i64, bytes: &[u8], page: &str, instructions: &str, ai_ok: bool) -> Vec<PagePhoto> {
        let mut saved = vec![];
        if page.is_empty() {
            // The whole page is the picture.
            if let Ok(jpg) = normalize_photo(bytes) {
                if let Ok(pid) = self.db.add_photo(id, "image/jpeg", jpg).await {
                    saved.push(PagePhoto { id: pid, words: String::new(), page: String::new() });
                }
            }
            return saved;
        }
        let b = bytes.to_vec();
        // For each photo: the photo, and the text bands below and above it.
        let found = tokio::task::spawn_blocking(move || -> Vec<(Vec<u8>, Option<Vec<u8>>, Option<Vec<u8>>)> {
            let Ok(page) = image25::load_from_memory(&b) else { return vec![] };
            let regions = crate::photos::find(&page);
            let band = |r, above| {
                crate::photos::text_band(&page, r, &regions, above).and_then(|t| crate::photos::to_jpeg(&crate::photos::crop(&page, t), 1400).ok())
            };
            regions
                .iter()
                .filter_map(|r| {
                    let crop = crate::photos::to_jpeg(&crate::photos::crop(&page, *r), 1600).ok()?;
                    Some((crop, band(*r, false), band(*r, true)))
                })
                .collect()
        })
        .await
        .unwrap_or_default();
        let steps = crate::ai::steps(instructions);
        let ask = ai_ok && !steps.is_empty();
        for (jpg, below, above) in found {
            // The step printed right under the photo (that's where cookbooks put
            // it); failing that, the one just above.
            let mut step = 0;
            let mut words = String::new();
            if ask {
                for band in [below, above].into_iter().flatten() {
                    match self.read_image(&band).await {
                        Ok(text) => {
                            let at = crate::photos::step_for_text(&text, &steps);
                            if at.is_some() || words.is_empty() {
                                words = text;
                            }
                            if let Some(i) = at {
                                step = i as i64 + 1;
                                break;
                            }
                        }
                        Err(e) => eprintln!("reading the text by a photo failed: {e}"),
                    }
                }
            }
            let res = if step > 0 { self.db.add_step_photo(id, jpg, step).await } else { self.db.add_photo(id, "image/jpeg", jpg).await };
            match res {
                Ok(pid) => saved.push(PagePhoto { id: pid, words, page: page.to_string() }),
                Err(e) => eprintln!("couldn't save a photo from the page: {e}"),
            }
        }
        saved
    }


    /// Check Ollama now and every 30 seconds; download a text model if none can read.
    pub fn start_ai_monitor(self: &Arc<Self>) {
        let eng = self.clone();
        self.rt.spawn(async move {
            let mut first = true;
            let mut tick = 0u32;
            loop {
                // Cloud AI: check the key now and then (every 10 minutes), not every 30 s.
                let cloud = eng.cloud().is_some();
                if !cloud || tick % 20 == 0 || !eng.ai_status.lock().unwrap().checked {
                    eng.refresh_ai_status().await;
                }
                tick = tick.wrapping_add(1);
                let (reachable, has_text) = {
                    let st = eng.ai_status.lock().unwrap();
                    (st.reachable, st.model.is_some())
                };
                if first && !cloud && reachable && !has_text {
                    eng.start_pull(eng.cfg().model);
                }
                first = false;
                eng.changed();
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        });
    }
}

/// The note on a recipe the AI couldn't process.
fn unchanged(why: &str) -> String {
    format!("{why} The recipe is unchanged. Try Re-run AI.")
}

/// What the user typed that the AI's version must not lose.
fn keep_typed(ai: &mut Draft, typed: &Draft) {
    ai.title = typed.title.clone();
    keep_details(&mut ai.facts, &typed.facts);
    for (new, old) in [
        (&mut ai.ingredients, &typed.ingredients),
        (&mut ai.instructions, &typed.instructions),
        (&mut ai.notes, &typed.notes),
        (&mut ai.description, &typed.description),
        (&mut ai.category, &typed.category),
        (&mut ai.cuisine, &typed.cuisine),
    ] {
        if new.trim().is_empty() {
            *new = old.clone();
        }
    }
    if ai.tags.is_empty() {
        ai.tags = typed.tags.clone();
    }
}

fn one_second_after(t: &str) -> String {
    chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%d %H:%M:%S")
        .map(|d| (d + chrono::Duration::seconds(1)).format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|_| format!("{t}~")) // still sorts after the original
}

fn names(models: &[ModelInfo], f: impl Fn(&ModelInfo) -> bool) -> Vec<String> {
    models.iter().filter(|m| f(m)).map(|m| m.name.clone()).collect()
}

/// A Safari/Chrome link dragged to the desktop or dropped as a file.
/// Something the user is about to add, for the duplicate check.
#[derive(Clone, Debug)]
pub enum Incoming {
    File(PathBuf),
    Url(String),
    Text(String),
    /// Scans of an open book, already made into flat pages (see spreads.rs).
    Spread { name: String, pdf: Arc<Vec<u8>> },
    /// One from an Export Recipe file.
    Recipe(Arc<crate::transfer::Item>),
}

/// Words that don't distinguish one recipe from another.
const FILLER: &[&str] = &["recipe", "recipes", "the", "a", "an", "my", "of", "copy", "final", "new"];

/// Lowercase words of a title, without punctuation or filler.
pub fn title_key(t: &str) -> String {
    let t = t.to_lowercase().replace(['\u{2019}', '\''], "");
    t.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty() && !FILLER.contains(w))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Do two titles look like the same recipe? Same words, or one title's words
/// contained in the other's when the shorter one is specific enough.
pub fn titles_match(a: &str, b: &str) -> bool {
    let (a, b) = (title_key(a), title_key(b));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b {
        return true;
    }
    let (short, long) = if a.len() <= b.len() { (&a, &b) } else { (&b, &a) };
    short.split(' ').count() >= 2 && format!(" {long} ").contains(&format!(" {short} "))
}

fn same_title(known: &[Identity], title: &str) -> Option<String> {
    known.iter().find(|k| titles_match(&k.title, title)).map(|k| k.title.clone())
}

fn same_url(known: &[Identity], url: &str) -> Option<String> {
    let norm = |u: &str| u.trim().trim_end_matches('/').replacen("http://", "https://", 1).replacen("://www.", "://", 1).to_lowercase();
    let u = norm(url);
    known.iter().find(|k| !k.source_url.is_empty() && norm(&k.source_url) == u).map(|k| k.title.clone())
}

/// A recipe whose stored text is (nearly) the same as this text: at least 85%
/// of the distinct words shared, so small edits or a re-saved copy still count.
fn same_text(known: &[Identity], text: &str) -> Option<String> {
    let mine = word_set(text);
    if mine.len() < 15 {
        return None;
    }
    known
        .iter()
        .filter(|k| !k.text.is_empty())
        .map(|k| (k, similarity(&mine, &word_set(&k.text))))
        .filter(|(_, sim)| *sim >= 0.85)
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(k, _)| k.title.clone())
}

fn word_set(t: &str) -> std::collections::HashSet<String> {
    t.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect()
}

fn similarity(a: &std::collections::HashSet<String>, b: &std::collections::HashSet<String>) -> f64 {
    let common = a.intersection(b).count() as f64;
    let total = a.union(b).count() as f64;
    if total == 0.0 { 0.0 } else { common / total }
}

#[cfg(test)]
mod dupe_tests {
    use super::titles_match;
    #[test]
    fn titles() {
        assert!(titles_match("cinnamon favorites recipe", "Cinnamon Favorites"));
        assert!(titles_match("cinnamon_favorites_recipe".replace('_', " ").as_str(), "Cinnamon Favorites"));
        assert!(titles_match("Nonna's Lasagna", "nonnas lasagna"));
        assert!(titles_match("Laurie's Stuffed Manicotti", "stuffed manicotti"));
        assert!(!titles_match("Egg Bread", "Banana Bread"));
        assert!(!titles_match("Bread", "Egg Bread"));
        assert!(titles_match("Chocolate Chip Cookies", "1965 Chocolate Chip Cookies (Salted Butter Edition)"));
        assert!(!titles_match("scan 2", "scan 3"));
    }
}

fn link_file_url(name: &str, bytes: &[u8]) -> Option<String> {
    let ext = extract::ext_of(name);
    let text = String::from_utf8_lossy(bytes);
    match ext.as_str() {
        "webloc" => {
            // XML plist: <key>URL</key><string>https://...</string>
            let start = text.find("<string>")? + 8;
            let end = text[start..].find("</string>")? + start;
            Some(text[start..end].trim().to_string())
        }
        "url" => text.lines().find_map(|l| l.trim().strip_prefix("URL=").map(|u| u.trim().to_string())),
        _ => None,
    }
}

/// Make sure everything typed for the tan box is in it: add back any typed
/// detail the AI's version doesn't cover.
fn keep_details(facts: &mut Vec<crate::model::Fact>, typed: &[crate::model::Fact]) {
    let norm = |s: &str| s.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ");
    for t in typed {
        let tv = norm(&t.value);
        let covered = facts.iter().any(|f| {
            let fv = norm(&f.value);
            !fv.is_empty() && (tv.contains(&fv) || fv.contains(&tv))
        });
        if !covered && !tv.is_empty() {
            facts.push(t.clone());
        }
    }
}

#[cfg(test)]
mod keep_details_tests {
    use super::keep_details;
    use crate::model::Fact;
    fn f(l: &str, v: &str) -> Fact {
        Fact { label: l.into(), value: v.into() }
    }
    #[test]
    fn typed_details_survive() {
        let mut ai = vec![f("Yield", "2 quarts"), f("Chill", "1 hour")];
        keep_details(&mut ai, &[f("", "makes 2 quarts"), f("Serve", "over ice")]);
        assert_eq!(ai.len(), 3);
        assert_eq!(ai[2].value, "over ice");
    }
}

/// Shrink big photos and store as JPEG so the database stays small.
/// Uses the newer image library: the old one decodes WebP in black and white.
pub fn normalize_photo(bytes: &[u8]) -> Result<Vec<u8>> {
    let img = image25::load_from_memory(bytes).map_err(|e| anyhow!("Couldn't read that picture: {e}"))?;
    normalize_image(img)
}

/// The same, for a picture already in memory (one pasted from the clipboard).
pub fn normalize_image(mut img: image25::DynamicImage) -> Result<Vec<u8>> {
    if img.width() > 1600 || img.height() > 1600 {
        img = img.thumbnail(1600, 1600);
    }
    let rgb = image25::DynamicImage::ImageRgb8(img.to_rgb8());
    let mut out = std::io::Cursor::new(Vec::new());
    image25::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85).encode_image(&rgb)?;
    Ok(out.into_inner())
}

#[cfg(test)]
mod typed_tests {
    use super::*;
    use crate::model::Fact;

    fn meatloaf() -> Draft {
        Draft {
            title: "Meatloaf".into(),
            facts: vec![Fact { label: "Oven".into(), value: "350°F".into() }],
            ingredients: "- 2 lb ground beef\n- 1 egg".into(),
            instructions: "1. Mix everything.\n2. Bake for an hour.".into(),
            ..Default::default()
        }
    }

    /// An Ollama that answers with one recipe. Returns its address.
    async fn mock_ai(answer: Option<&'static str>) -> String {
        mock_ai_with(move |_| answer.map(String::from)).await
    }

    /// The same, with an answer that depends on what was asked.
    async fn mock_ai_with(answer: impl Fn(&str) -> Option<String> + Send + Sync + 'static) -> String {
        let answer = Arc::new(answer);
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let answer = answer.clone();
                tokio::spawn(async move {
                    let mut req = Vec::new();
                    let mut buf = [0u8; 8192];
                    loop {
                        let n = s.read(&mut buf).await.unwrap_or(0);
                        req.extend_from_slice(&buf[..n]);
                        let t = String::from_utf8_lossy(&req).to_string();
                        let Some((head, body)) = t.split_once("\r\n\r\n") else { if n == 0 { return } else { continue } };
                        let len = head.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok())).unwrap_or(0);
                        if n == 0 || body.len() >= len { break }
                    }
                    let req = String::from_utf8_lossy(&req).to_string();
                    let (code, body) = if req.starts_with("GET") {
                        (200, serde_json::json!({"models": [{"name": "m", "model": "m", "capabilities": ["completion"]}]}).to_string())
                    } else if req.starts_with("POST /api/show") {
                        (200, serde_json::json!({"capabilities": ["completion"]}).to_string())
                    } else {
                        match answer(&req) {
                            Some(a) => (200, serde_json::json!({"message": {"role": "assistant", "content": a}, "done": true}).to_string()),
                            None => (500, "{\"error\":\"out of memory\"}".into()),
                        }
                    };
                    let _ = s.write_all(format!("HTTP/1.1 {code} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
                });
            }
        });
        url
    }

    async fn engine(name: &str, ollama: &str) -> (Arc<Engine>, PathBuf) {
        sqlx::any::install_default_drivers();
        let path = std::env::temp_dir().join(format!("rb-typed-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let db = Db::connect(&format!("sqlite://{}?mode=rwc", path.display())).await.unwrap();
        let cfg = Config { ollama_url: ollama.into(), ai_provider: "ollama".into(), model: "m".into(), ..Config::default() };
        (Engine::new(db, cfg, tokio::runtime::Handle::current()), path)
    }

    async fn done(eng: &Engine, id: i64) -> crate::model::Recipe {
        for _ in 0..200 {
            let r = eng.db.get(id).await.unwrap().unwrap();
            if !crate::model::is_busy(&r.status) {
                return r;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("never finished");
    }

    const TWO: &str = "Lemon Rice\\n\\n- 1 cup rice\\n- 1 lemon\\n\\n1. Boil the rice in plenty of salted water.\\n\\nMint Chutney\\n\\n- 1 bunch mint\\n\\n1. Grind the mint leaves with green chilies. Serve both of them together with plenty of hot bread and butter.";

    fn two_recipes(req: &str) -> Option<String> {
        let (t, i, s) = if req.contains("ignore the others: Lemon Rice") {
            ("Lemon Rice", "- 1 cup rice\\n- 1 lemon", "1. Boil the rice in plenty of salted water.")
        } else if req.contains("ignore the others: Index") {
            ("Index of Chutneys", "", "")
        } else if req.contains("ignore the others: Mint Chutney") {
            ("Mint Chutney", "- 1 bunch mint", "1. Grind the mint leaves with green chilies.")
        } else {
            return Some(r#"{"titles": ["Lemon Rice", "Mint Chutney", "Index of Chutneys"]}"#.into());
        };
        Some(format!(r#"{{"title":"{t}","category":"Side Dishes","facts":[],"ingredients":"{i}","instructions":"{s}"}}"#))
    }

    #[tokio::test]
    async fn several_recipes_are_asked_about_and_separated() {
        let url = mock_ai_with(two_recipes).await;
        let (eng, path) = engine("several", &url).await;
        let id = eng.add_text(&TWO.replace("\\n", "\n")).await.unwrap();
        eng.start_worker();
        let r = done(&eng, id).await;
        assert!(r.draft.ingredients.contains("rice") && r.draft.ingredients.contains("mint"), "together until answered");
        tokio::time::sleep(Duration::from_millis(100)).await;
        let asks = std::mem::take(&mut *eng.several.lock().unwrap());
        assert_eq!(asks.len(), 1);
        let mut s = asks[0].clone();
        assert_eq!(s.recipes.iter().map(|d| d.title.as_str()).collect::<Vec<_>>(), ["Lemon Rice", "Mint Chutney"], "a title without a recipe doesn't count");
        // Two step photos and a picture of the dish, as a scanned spread would have.
        let rice = eng.db.add_step_photo(id, vec![1], 1).await.unwrap();
        let mint = eng.db.add_step_photo(id, vec![2], 2).await.unwrap();
        let dish = eng.db.add_photo(id, "image/jpeg", vec![3]).await.unwrap();
        // On the chutney's page, but worded like a step of the rice.
        let lure = eng.db.add_step_photo(id, vec![4], 1).await.unwrap();
        s.photos = vec![
            PagePhoto { id: rice, words: "1 Boil the rice in plenty of".into(), page: "Lemon Rice 1 cup rice".into() },
            PagePhoto { id: mint, words: "1 Grind the mint leaves with green".into(), page: "Mint Chutney 1 bunch mint".into() },
            PagePhoto { id: dish, words: String::new(), page: "Mint Chutney 1 bunch mint".into() },
            PagePhoto { id: lure, words: "1 Boil the rice in plenty of".into(), page: "Mint Chutney 1 bunch mint".into() },
        ];
        let ids = eng.separate(&s, &[0, 1]).await.unwrap();
        assert_eq!((ids.len(), ids[0]), (2, id));
        let (a, b) = (done(&eng, ids[0]).await, done(&eng, ids[1]).await);
        assert_eq!((a.draft.title.as_str(), a.draft.ingredients.as_str()), ("Lemon Rice", "- 1 cup rice\n- 1 lemon"));
        assert_eq!((b.draft.title.as_str(), b.draft.ingredients.as_str()), ("Mint Chutney", "- 1 bunch mint"));
        assert_eq!(a.photos.iter().map(|p| (p.id, p.step)).collect::<Vec<_>>(), [(rice, 1)]);
        let mut p: Vec<_> = b.photos.iter().map(|p| (p.id, p.step, p.is_cover)).collect();
        p.sort();
        assert_eq!(p, [(mint, 1, false), (dish, 0, true), (lure, 0, false)]);
        assert!(eng.several.lock().unwrap().is_empty(), "settled: not asked again");
        // Re-run AI on one of them takes the same recipe, without asking.
        eng.requeue(b.id).await.unwrap();
        assert_eq!(done(&eng, b.id).await.draft.title, "Mint Chutney");
        assert!(eng.several.lock().unwrap().is_empty());
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn keeping_only_one_drops_the_other() {
        let url = mock_ai_with(two_recipes).await;
        let (eng, path) = engine("one", &url).await;
        let id = eng.add_text(&TWO.replace("\\n", "\n")).await.unwrap();
        eng.start_worker();
        done(&eng, id).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        let s = eng.several.lock().unwrap().remove(0);
        eng.separate(&s, &[1]).await.unwrap();
        let r = done(&eng, id).await;
        assert_eq!((r.draft.title.as_str(), r.draft.ingredients.as_str()), ("Mint Chutney", "- 1 bunch mint"));
        assert_eq!(eng.db.all_ids().await.unwrap().len(), 1);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn ai_reads_typed_recipes() {
        let url = mock_ai(Some(r#"{"title":"Best Meatloaf","category":"Main Dish","facts":[],"ingredients":"- 2 lb ground beef\n- 1 egg","instructions":"1. Mix.\n2. Bake."}"#)).await;
        let (eng, path) = engine("ok", &url).await;
        let id = eng.add_manual(meatloaf(), false, vec![], vec![]).await.unwrap();
        assert_eq!(eng.db.get(id).await.unwrap().unwrap().status, "queued", "saving puts it in line for the AI");
        eng.start_worker();
        let r = done(&eng, id).await;
        assert_eq!((r.status.as_str(), r.error.as_str(), r.parsed_by.as_str()), ("ready", "", "AI (m)"));
        assert_eq!((r.draft.title.as_str(), r.draft.category.as_str()), ("Meatloaf", "Main Dish"));
        assert_eq!(r.draft.facts[0].value, "350°F", "typed details stay");

        // One that failed under 0.2.0 ("The original file is missing.") works with Re-run AI.
        eng.db.fail(id, "The original file is missing.").await.unwrap();
        eng.requeue(id).await.unwrap();
        let r = done(&eng, id).await;
        assert_eq!((r.status.as_str(), r.error.as_str()), ("ready", ""));
        let _ = std::fs::remove_file(path);
    }

    /// With the real Ollama: cargo test --release real_ollama -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn real_ollama_reads_a_typed_recipe() {
        let (eng, path) = engine("real", "http://localhost:11434").await;
        eng.cfg.lock().unwrap().model = "gemma4:12b".into();
        eng.start_worker();
        let id = eng.add_manual(meatloaf(), false, vec![], vec![]).await.unwrap();
        let start = std::time::Instant::now();
        let r = loop {
            let r = eng.db.get(id).await.unwrap().unwrap();
            if !crate::model::is_busy(&r.status) || start.elapsed().as_secs() > 150 { break r }
            tokio::time::sleep(Duration::from_millis(200)).await;
        };
        println!("{:?}: {} [{}] {}\n{:#?}", start.elapsed(), r.status, r.parsed_by, r.error, r.draft);
        assert!(r.parsed_by.starts_with("AI"));
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn failed_ai_leaves_the_recipe_alone() {
        let url = mock_ai(None).await;
        let (eng, path) = engine("bad", &url).await;
        eng.start_worker();
        let id = eng.add_manual(meatloaf(), false, vec![], vec![]).await.unwrap();
        let r = done(&eng, id).await;
        assert_eq!(r.status, "ready");
        assert!(r.error.contains("unchanged"), "says so: {}", r.error);
        assert_eq!(r.draft.ingredients, meatloaf().ingredients);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn failed_is_only_a_flag() {
        let (eng, path) = engine("flag", "http://127.0.0.1:9").await;
        let id = eng.db.insert_ready(&meatloaf()).await.unwrap();
        eng.db.fail(id, "broken").await.unwrap();
        eng.db.clear_note(id).await.unwrap();
        let r = eng.db.get(id).await.unwrap().unwrap();
        assert_eq!((r.status.as_str(), r.error.as_str()), ("ready", ""));

        eng.db.fail(id, "broken").await.unwrap();
        let mut d = meatloaf();
        d.notes = "Use the glass pan.".into();
        eng.save(id, &RecipeUpdate { draft: d, source: "Mom".into(), stub: false }).await.unwrap();
        let r = eng.db.get(id).await.unwrap().unwrap();
        assert_eq!((r.status.as_str(), r.error.as_str(), r.draft.notes.as_str()), ("ready", "", "Use the glass pan."));
        let _ = std::fs::remove_file(path);
    }

    fn jpeg(shade: u8) -> Vec<u8> {
        normalize_image(image25::DynamicImage::ImageRgb8(image25::RgbImage::from_pixel(8, 8, image25::Rgb([shade, 0, 0])))).unwrap()
    }

    #[tokio::test]
    async fn export_and_import_recipes() {
        let (a, pa) = engine("xa", "http://127.0.0.1:9").await;
        let (b, pb) = engine("xb", "http://127.0.0.1:9").await;
        let zip = std::env::temp_dir().join(format!("rb-x-{}.zip", std::process::id()));
        let mut d = meatloaf();
        d.tags = vec!["beef".into(), "dinner".into()];
        d.notes = "Crème fraîche, ½ cup".into();
        let one = a.db.insert_ready(&d).await.unwrap();
        a.db.add_photo(one, "image/jpeg", jpeg(10)).await.unwrap();
        a.db.add_photo(one, "image/jpeg", jpeg(20)).await.unwrap();
        a.db.add_step_photo(one, jpeg(30), 2).await.unwrap();
        a.db.add_step_photo(one, jpeg(40), 2).await.unwrap();
        let two = a.db.insert_ready(&meatloaf()).await.unwrap();
        let mut pie = meatloaf();
        pie.title = "AC/DC Pie".into();
        let three = a.db.insert_ready(&pie).await.unwrap();

        assert_eq!(a.export_recipes(&[one, two, three], &zip).await.unwrap(), 3);
        let names: std::collections::BTreeSet<String> =
            zip::ZipArchive::new(std::fs::File::open(&zip).unwrap()).unwrap().file_names().map(String::from).collect();
        let want = [
            "AC DC Pie/recipe.json", "Meatloaf (2)/recipe.json", "Meatloaf/main.jpg", "Meatloaf/photo-2.jpg",
            "Meatloaf/recipe.json", "Meatloaf/step-2-2.jpg", "Meatloaf/step-2.jpg",
        ];
        assert_eq!(names.iter().map(String::as_str).collect::<Vec<_>>(), want);

        // Into another box: the second Meatloaf is held back, not dropped or merged.
        let (added, held) = b.import_recipes(&zip).await.unwrap();
        assert_eq!((added, held.len(), held[0].1.as_str()), (2, 1, "Meatloaf"));
        let same = |x: &crate::transfer::Item, y: &crate::transfer::Item| {
            let key = |i: &crate::transfer::Item| {
                let m = &i.meta;
                (m.title.clone(), m.tags.clone(), m.notes.clone(), m.ingredients.clone(), m.instructions.clone(), m.facts[0].value.clone(), m.source.clone(), m.origin.clone(), i.photos.clone())
            };
            assert_eq!(key(x), key(y));
        };
        let ids = b.db.all_ids().await.unwrap();
        same(&a.db.export_recipe(one).await.unwrap().unwrap(), &b.db.export_recipe(ids[0]).await.unwrap().unwrap());

        // Again: everything is a duplicate. Adding one anyway makes a copy and leaves the first alone.
        let (added, held) = b.import_recipes(&zip).await.unwrap();
        assert_eq!((added, held.len()), (0, 3));
        let Incoming::Recipe(item) = &held[0].0 else { panic!() };
        let copy = b.add_recipe(item).await.unwrap();
        assert_eq!(b.db.all_ids().await.unwrap().len(), 3);
        assert_ne!(b.db.export_recipe(copy).await.unwrap().unwrap().meta.uid, b.db.export_recipe(ids[0]).await.unwrap().unwrap().meta.uid);

        // One in the recycle bin isn't a duplicate, and stays in the bin.
        b.db.delete(ids[1]).await.unwrap();
        assert_eq!(b.import_recipes(&zip).await.unwrap().0, 1);
        assert_eq!(b.db.deleted().await.unwrap().len(), 1);

        // Files that belong elsewhere.
        a.export_all(&zip).await.unwrap();
        assert!(b.import_recipes(&zip).await.unwrap_err().to_string().contains("whole recipe box"));
        std::fs::write(&zip, "not a zip").unwrap();
        assert!(b.import_recipes(&zip).await.is_err());
        for p in [pa, pb, zip] {
            let _ = std::fs::remove_file(p);
        }
    }

    #[tokio::test]
    async fn stubs() {
        let (eng, path) = engine("stubs", "http://127.0.0.1:9").await;
        let d = Draft { title: "Tacos".into(), category: "Main Dishes".into(), ingredients: "- 1 lb ground beef".into(), ..Default::default() };
        let id = eng.add_manual(d, true, vec![], vec![]).await.unwrap();
        let r = eng.db.get(id).await.unwrap().unwrap();
        assert_eq!((r.status.as_str(), r.stub), ("ready", true), "the AI leaves stubs alone");
        assert!(eng.db.search("", "", "", false).await.unwrap().is_empty());
        assert!(eng.db.facet("category", false).await.unwrap().is_empty());
        assert!(eng.db.search("taco", "", "", true).await.unwrap()[0].stub);
        assert!(eng.db.needing_ai(&[id]).await.unwrap().is_empty());
        // Always in its groups, with its ingredients.
        let plan = eng.db.create_plan("Week").await.unwrap();
        eng.db.add_to_plan(plan, id).await.unwrap();
        let list = eng.db.plan_list(plan).await.unwrap();
        assert!(list[0].0.stub && list[0].1.contains("ground beef"));
        // Still counts as a duplicate, and travels as a stub.
        assert_eq!(eng.suspect_duplicate(&Incoming::Text("Tacos\n1 lb beef and other things".into())).await.unwrap().as_deref(), Some("Tacos"));
        let item = eng.db.export_recipe(id).await.unwrap().unwrap();
        let copy = eng.add_recipe(&item).await.unwrap();
        assert!(eng.db.get(copy).await.unwrap().unwrap().stub);
        // Filled in and unchecked in Edit: an ordinary recipe.
        eng.save(id, &RecipeUpdate { draft: r.draft, source: String::new(), stub: false }).await.unwrap();
        assert_eq!(eng.db.search("", "", "", false).await.unwrap().len(), 1);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn combining_shopping_items() {
        let (eng, path) = engine("shop", "http://127.0.0.1:9").await;
        eng.db.shop_add("sugar", "sugar", "1 cup", "Cake, Pie", false).await.unwrap();
        eng.db.shop_add("caster sugar", "caster sugar", "½ cup + 100 g", "Pie, Scones", false).await.unwrap();
        let find = |v: &[crate::db::ShopItem], n: &str| v.iter().find(|x| x.name == n).cloned();
        let list = eng.db.shopping().await.unwrap();
        let (from, into) = (find(&list, "caster sugar").unwrap(), find(&list, "sugar").unwrap());
        eng.db.shop_merge(&from, &into).await.unwrap();
        let now = eng.db.shopping().await.unwrap();
        assert_eq!(now.len(), 1);
        assert_eq!((now[0].name.as_str(), now[0].quantity.as_str(), now[0].sources.as_str()), ("sugar", "1 ½ cups + 100 g", "Cake, Pie, Scones"));
        eng.db.shop_unmerge(&from, &into).await.unwrap();
        let back = eng.db.shopping().await.unwrap();
        assert_eq!(find(&back, "sugar").unwrap().quantity, "1 cup");
        assert_eq!(find(&back, "caster sugar").unwrap().quantity, "½ cup + 100 g");
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn renaming_shopping_items() {
        let (eng, path) = engine("rename", "http://127.0.0.1:9").await;
        let rind = crate::units::parse("rind of 1 large orange").unwrap();
        eng.db.shop_add(&rind.name, &rind.key, "1", "Cake", false).await.unwrap();
        let id = eng.db.shopping().await.unwrap()[0].id;
        eng.db.shop_rename(id, "Orange").await.unwrap();
        // From the same recipe again, or a plain orange from another: the same line.
        eng.db.shop_add(&rind.name, &rind.key, "1", "Cake", false).await.unwrap();
        eng.db.shop_add("orange", "orange", "2", "Salad", false).await.unwrap();
        let list = eng.db.shopping().await.unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].name.as_str(), list[0].quantity.as_str(), list[0].sources.as_str()), ("Orange", "4", "Cake, Salad"));
        assert!(list[0].is(&rind.key, &rind.name) && list[0].is("x", "orange") && !list[0].is("lemon", "lemon"));
        let _ = std::fs::remove_file(path);
    }
}

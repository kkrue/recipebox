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
    /// normalized). Then, in the background, let the AI suggest a category,
    /// cuisine, tags and a description, without touching what was typed.
    /// Save a recipe typed into the New Recipe form. It shows at once, as
    /// typed; then the AI reads it like any other document and the recipe is
    /// replaced with its version (unless it was edited meanwhile). What was
    /// typed in `details` always ends up in the tan box, and step photos stay
    /// with their steps even if the AI merges or splits steps.
    pub async fn add_manual(self: &Arc<Self>, d: Draft, details: &str, photos: Vec<Vec<u8>>, step_photos: Vec<(i64, Vec<u8>)>) -> Result<i64> {
        let id = self.db.insert_ready(&d).await?;
        for p in photos {
            self.db.add_photo(id, "image/jpeg", p).await?;
        }
        let typed_steps = ai::steps(&d.instructions);
        let mut placed = Vec::new(); // (photo id, the step's text as typed, step number)
        for (step, p) in step_photos {
            let pid = self.db.add_step_photo(id, p, step).await?;
            let text = typed_steps.get((step - 1).max(0) as usize).cloned().unwrap_or_default();
            placed.push((pid, text, step));
        }
        self.changed();
        let eng = self.clone();
        let details = details.to_string();
        tokio::spawn(async move {
            let saved_at = eng.db.updated_at(id).await.unwrap_or_default();
            let mut text = format!("{}\n\n", d.title);
            if !details.is_empty() {
                text.push_str(&format!("Details (oven, times, yield…):\n{details}\n\n"));
            }
            text.push_str(&format!("Ingredients:\n{}\n\nInstructions:\n{}\n\n{}", d.ingredients, d.instructions, d.notes));
            let (mut ai_draft, parsed_by, _) = eng.structure(&text, "").await;
            if !parsed_by.starts_with("AI") {
                return; // no AI: the recipe stays as typed
            }
            ai_draft.title = d.title.clone(); // the title is the user's
            keep_details(&mut ai_draft.facts, &d.facts);
            if !matches!(eng.db.replace_if_untouched(id, &ai_draft, &parsed_by, &saved_at).await, Ok(true)) {
                return; // edited meanwhile: leave it alone
            }
            let ai_steps = ai::steps(&ai_draft.instructions);
            for (pid, typed, step) in placed {
                let new = crate::photos::step_for_text(&typed, &ai_steps)
                    .map(|i| i as i64 + 1)
                    .unwrap_or_else(|| step.min(ai_steps.len().max(1) as i64));
                if new != step {
                    let _ = eng.db.set_photo_step(pid, new).await;
                }
            }
            eng.changed();
        });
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

    /// Structure text with Ollama if possible, otherwise the basic parser.
    /// Returns (draft, parsed_by, warning).
    async fn structure(&self, text: &str, file_name: &str) -> (Draft, String, Option<String>) {
        if let Some(cloud) = self.cloud() {
            let name = cloud.provider.name();
            let model = self.cloud_model().await;
            return match model {
                Ok(m) => match cloud.structure(&m, text, file_name).await {
                    Ok(d) => (d, format!("AI ({name} {m})"), None),
                    Err(e) => (
                        ai::basic_parse(text, file_name),
                        "basic parser".into(),
                        Some(format!("{name} couldn't organize this ({e}), so the basic parser was used. Try Re-run AI.")),
                    ),
                },
                Err(e) => (
                    ai::basic_parse(text, file_name),
                    "basic parser".into(),
                    Some(format!("Organized with the basic parser because {name} isn't working: {e} Check Settings, then use Re-run AI.")),
                ),
            };
        }
        let (want, _) = self.wanted_models().await;
        match self.ai().models().await {
            Ok(installed) => match Ai::pick(&want, &installed, false) {
                Some(m) => match self.ai().structure(&m, text, file_name).await {
                    Ok(d) => (d, format!("AI ({m})"), None),
                    Err(e) => (
                        ai::basic_parse(text, file_name),
                        "basic parser".into(),
                        Some(format!("The AI step failed ({e}), so the basic parser was used. Try Re-run AI.")),
                    ),
                },
                None => (
                    ai::basic_parse(text, file_name),
                    "basic parser".into(),
                    Some("None of the installed Ollama models can read text, so the basic parser was used.".into()),
                ),
            },
            Err(_) => (
                ai::basic_parse(text, file_name),
                "basic parser".into(),
                Some("Organized with the basic parser because no AI was available on this computer. If you have Ollama, start it and use Re-run AI.".into()),
            ),
        }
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
                            let _ = eng.db.fail(id, &e.to_string()).await;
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
        let mut photo: Option<Vec<u8>> = None;
        // A scanned page: kept until the end to cut its step-by-step photos out.
        let mut page: Option<Vec<u8>> = None;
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
            let text = tokio::task::spawn_blocking(move || extract::extract(&name, &bytes)).await?;
            // A PDF with (almost) no text but a page-sized picture is a scan:
            // read it like a photo of the page.
            let scanned = match &text {
                Ok(extract::Extracted::Text(t)) => t.split_whitespace().count() < 15,
                Ok(_) => false,
                Err(_) => true,
            };
            let text = match (scanned, pdf_photos.first()) {
                (true, Some((w, h, img))) if *w >= 800 || *h >= 800 => Ok(extract::Extracted::Image { bytes: img.clone(), mime: "image/png".into() }),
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
                    page = Some(bytes.clone());
                    // Plain JPEG for the vision model, whatever the original format.
                    let jpg = tokio::task::spawn_blocking(move || normalize_photo(&bytes)).await??;
                    self.read_image(&jpg).await?
                }
            }
        } else {
            text
        };

        let (draft, parsed_by, warning) = self.structure(&text, &item.original_name).await;
        // Step photos go in before the recipe is marked ready, so it never
        // shows up without them.
        if let Some(bytes) = page {
            self.save_page_photos(item.id, &bytes, &draft.instructions, parsed_by.starts_with("AI")).await;
        }
        self.db.finish(item.id, &draft, &text, &parsed_by).await?;
        if let Some(u) = &found_source {
            self.db.set_found_source(item.id, u).await?;
        }
        if let Some(w) = warning {
            // Keep the recipe, but show why it's rough.
            self.db.set_warning(item.id, &w).await?;
        }
        // Backstop for duplicates the up-front check couldn't see (e.g. a scan
        // with an unhelpful file name): flag it once the real title is known.
        let others: Vec<_> = self.db.identities().await?.into_iter().filter(|k| k.id != item.id).collect();
        if let Some(t) = same_title(&others, &draft.title) {
            let mut msg = format!("This might be a duplicate of \u{201c}{t}\u{201d}. If so, you can delete one with the trash can.");
            if let Some(w) = self.db.get(item.id).await?.map(|r| r.error).filter(|e| !e.is_empty()) {
                msg = format!("{w}\n{msg}");
            }
            self.db.set_warning(item.id, &msg).await?;
        }
        if let Some(p) = photo.and_then(|p| normalize_photo(&p).ok()) {
            self.db.add_photo(item.id, "image/jpeg", p).await?;
        }
        Ok(())
    }

    /// Cut the photos out of a scanned page and file each under the step it
    /// shows. Without the AI (or if it can't tell) they're ordinary photos,
    /// and can be moved to their steps by hand. Never fails the import.
    async fn save_page_photos(&self, id: i64, bytes: &[u8], instructions: &str, ai_ok: bool) {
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
            if ask {
                for band in [below, above].into_iter().flatten() {
                    match self.read_image(&band).await {
                        Ok(text) => {
                            if let Some(i) = crate::photos::step_for_text(&text, &steps) {
                                step = i as i64 + 1;
                                break;
                            }
                        }
                        Err(e) => eprintln!("reading the text by a photo failed: {e}"),
                    }
                }
            }
            let res = if step > 0 { self.db.add_step_photo(id, jpg, step).await } else { self.db.add_photo(id, "image/jpeg", jpg).await };
            if let Err(e) = res {
                eprintln!("couldn't save a photo from the page: {e}");
            }
        }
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

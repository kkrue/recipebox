//! The native window (egui). Database work runs on the engine's tokio runtime;
//! quick lookups block briefly, slow work (AI, PDFs, photo decoding) runs in
//! the background and reports back through a channel.

use eframe::egui::{
    self, text::LayoutJob, Align, Align2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Frame, Layout, Margin, RichText, Sense,
    Pos2, Stroke, TextFormat, TextureHandle, TextureOptions, Vec2,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::db::domain_of;
use crate::units::{self, System};
use crate::engine::{Engine, Incoming};
use crate::model::{is_busy, Draft, Fact, Recipe, RecipeSummary, RecipeUpdate};

const INK: Color32 = Color32::from_rgb(42, 38, 34);
const MUTED: Color32 = Color32::from_rgb(122, 112, 104);
const BROWN: Color32 = Color32::from_rgb(138, 75, 42);
const PAPER: Color32 = Color32::from_rgb(251, 248, 243);
const CREAM: Color32 = Color32::from_rgb(246, 239, 228);
const LINE: Color32 = Color32::from_rgb(230, 220, 205);
const OK: Color32 = Color32::from_rgb(79, 122, 58);
const WARN: Color32 = Color32::from_rgb(181, 119, 43);
const ERR: Color32 = Color32::from_rgb(163, 58, 42);

fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

enum Msg {
    Texture(i64, bool, Option<egui::ColorImage>),
    Toast(String, bool),
    DbTest(Result<String, String>),
    DbSwitched(Result<String, String>),
    Reveal(PathBuf),
    /// A PDF ready to print (printing has to start on the main thread).
    Print(PathBuf),
    /// A newer version is on GitHub.
    UpdateAvailable(crate::update::Release),
    /// The new version is in place: restart into it.
    UpdateInstalled,
    UpdateFailed(String),
    /// A system dialog was answered: what to do with the answer.
    Answer(Box<dyn FnOnce(&mut App, &egui::Context) + Send>),
}

/// Show a system dialog once this frame is done (see dialogs.rs), then hand
/// its answer to `then`. Nothing happens if it was cancelled.
fn ask<T: Send + 'static>(
    tx: &Sender<Msg>,
    ctx: &egui::Context,
    dialog: impl FnOnce() -> Option<T> + 'static,
    then: impl FnOnce(&mut App, &egui::Context, T) + Send + 'static,
) {
    let (tx, ctx) = (tx.clone(), ctx.clone());
    crate::dialogs::after_frame(move || {
        if let Some(answer) = dialog() {
            let _ = tx.send(Msg::Answer(Box::new(move |app, ctx| then(app, ctx, answer))));
        }
        ctx.request_repaint();
    });
}

/// Where to save a PDF.
fn pick_pdf(name: &str) -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_file_name(name)
        .set_directory(dirs::document_dir().unwrap_or_default())
        .add_filter("PDF", &["pdf"])
        .save_file()
}

/// The picker for adding photos.
fn pick_pictures() -> Option<Vec<PathBuf>> {
    rfd::FileDialog::new().add_filter("Pictures", &["jpg", "jpeg", "png", "webp", "gif"]).pick_files()
}

/// A right-click menu choice on a text box, carried out at the start of the next frame.
#[derive(Clone, Copy, Default, PartialEq)]
enum EditAct {
    #[default]
    None,
    Cut,
    Copy,
    Paste,
    SelectAll,
}

const EDIT_ACT: &str = "rb-edit-act";
const EDIT_TARGET: &str = "rb-edit-target";

/// Adds a Cut / Copy / Paste / Select All menu to a text box's right click.
fn edit_menu(r: egui::Response) -> egui::Response {
    let id = r.id;
    // A right-click moves the text cursor, which would lose the selection that
    // Cut and Copy need. Remember the selection, and put it back on a right-click.
    let ctx = r.ctx.clone();
    let key = id.with("rb-selection");
    let right_press = r.hovered() && ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Secondary));
    if let Some(mut state) = egui::TextEdit::load_state(&ctx, id) {
        if right_press {
            if let Some(saved) = ctx.data(|d| d.get_temp::<egui::text::CCursorRange>(key)) {
                state.cursor.set_char_range(Some(saved));
                state.store(&ctx, id);
            }
        } else if let Some(range) = state.cursor.char_range() {
            ctx.data_mut(|d| d.insert_temp(key, range));
        }
    }
    r.context_menu(|ui| {
        let mut act = None;
        if ui.button("Cut").clicked() {
            act = Some(EditAct::Cut);
        }
        if ui.button("Copy").clicked() {
            act = Some(EditAct::Copy);
        }
        if ui.button("Paste").clicked() {
            act = Some(EditAct::Paste);
        }
        ui.separator();
        if ui.button("Select All").clicked() {
            act = Some(EditAct::SelectAll);
        }
        if let Some(a) = act {
            // The box gets its focus back, then the action arrives as if typed (see raw_input_hook).
            ui.ctx().memory_mut(|m| m.request_focus(id));
            ui.ctx().data_mut(|d| {
                d.insert_temp(egui::Id::new(EDIT_ACT), a);
                d.insert_temp(egui::Id::new(EDIT_TARGET), id);
            });
            ui.ctx().request_repaint();
            ui.close_menu();
        }
    });
    r
}

/// What the Settings window is editing.
struct SettingsForm {
    /// "ollama", "gemini" or "claude"
    provider: String,
    /// A new API key being typed (the saved one is never shown).
    key_input: String,
    cloud_model: String,
    /// The local OpenAI-style server's address, as typed.
    local_url: String,
    ollama_url: String,
    model: String,
    vision: String,
    db_kind: usize, // 0 = this computer (SQLite), 1 = PostgreSQL, 2 = MySQL
    sqlite_path: String,
    host: String,
    port: String,
    dbname: String,
    user: String,
    password: String,
    copy: bool,
    /// Show what's typed in password and key fields.
    show_pw: bool,
    test: Option<Result<String, String>>,
    busy: Option<String>,
}

impl SettingsForm {
    fn new(cfg: &crate::config::Config, model: Option<String>, vision: Option<String>) -> Self {
        let mut f = SettingsForm {
            provider: if cfg.ai_provider.is_empty() { "ollama".into() } else { cfg.ai_provider.clone() },
            key_input: String::new(),
            local_url: cfg.local_url.clone(),
            cloud_model: model.clone().unwrap_or_default(),
            ollama_url: cfg.ollama_url.clone(),
            model: model.unwrap_or_else(|| cfg.model.clone()),
            vision: vision.unwrap_or_else(|| cfg.vision_model.clone()),
            db_kind: 0,
            sqlite_path: crate::config::data_dir().join("recipes.db").display().to_string(),
            host: String::new(),
            port: String::new(),
            dbname: "recipes".into(),
            user: String::new(),
            password: String::new(),
            copy: true,
            show_pw: false,
            test: None,
            busy: None,
        };
        let url = &cfg.database_url;
        if let Some(path) = crate::config::sqlite_path(url) {
            f.sqlite_path = path;
        } else if let Ok(u) = reqwest::Url::parse(url) {
            f.db_kind = if u.scheme().starts_with("postgres") { 1 } else { 2 };
            f.host = u.host_str().unwrap_or("").to_string();
            f.port = u.port().map(|p| p.to_string()).unwrap_or_default();
            f.dbname = u.path().trim_start_matches('/').to_string();
            f.user = crate::config::url_unpart(u.username());
            f.password = crate::config::url_unpart(u.password().unwrap_or(""));
        }
        f
    }

    fn url(&self) -> String {
        use crate::config::url_part;
        match self.db_kind {
            0 => crate::config::sqlite_url(&self.sqlite_path),
            k => {
                let scheme = if k == 1 { "postgres" } else { "mysql" };
                let port = if self.port.trim().is_empty() { String::new() } else { format!(":{}", self.port.trim()) };
                let creds = if self.user.trim().is_empty() {
                    String::new()
                } else if self.password.is_empty() {
                    format!("{}@", url_part(self.user.trim()))
                } else {
                    format!("{}:{}@", url_part(self.user.trim()), url_part(&self.password))
                };
                format!("{scheme}://{creds}{}{port}/{}", self.host.trim(), self.dbname.trim())
            }
        }
    }

    /// What still needs filling in before connecting.
    fn missing(&self) -> String {
        let mut m = Vec::new();
        if self.db_kind == 0 {
            m.push("the file");
        } else {
            if self.host.trim().is_empty() { m.push("the Server"); }
            if self.dbname.trim().is_empty() { m.push("the Database"); }
        }
        format!("Fill in {} first.", m.join(" and "))
    }

    fn complete(&self) -> bool {
        match self.db_kind {
            0 => !self.sqlite_path.trim().is_empty(),
            _ => !self.host.trim().is_empty() && !self.dbname.trim().is_empty(),
        }
    }
}

enum Tex {
    Loading,
    Ready(TextureHandle),
    Failed,
}

#[derive(Default)]
/// Crop window: the photo, the box (as fractions of the picture, 0..1) and
/// where a drag started.
struct CropState {
    id: i64,
    sel: Option<egui::Rect>,
    anchor: Option<Pos2>,
}

struct EditState {
    title: String,
    description: String,
    category: String,
    cuisine: String,
    source: String,
    tags: String,
    facts: Vec<(String, String)>,
    ingredients: String,
    instructions: String,
    notes: String,
    stub: bool,
}

impl EditState {
    fn from(r: &Recipe) -> Self {
        Self {
            title: r.draft.title.clone(),
            description: r.draft.description.clone(),
            category: r.draft.category.clone(),
            cuisine: r.draft.cuisine.clone(),
            source: r.source.clone(),
            tags: r.draft.tags.join(", "),
            facts: r.draft.facts.iter().map(|f| (f.label.clone(), f.value.clone())).collect(),
            ingredients: r.draft.ingredients.clone(),
            instructions: r.draft.instructions.clone(),
            notes: r.draft.notes.clone(),
            stub: r.stub,
        }
    }
    fn to_update(&self) -> RecipeUpdate {
        RecipeUpdate {
            draft: Draft {
                title: self.title.trim().into(),
                description: self.description.trim().into(),
                category: self.category.trim().into(),
                cuisine: self.cuisine.trim().into(),
                tags: self.tags.split(',').map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect(),
                facts: self
                    .facts
                    .iter()
                    .filter(|(l, v)| !l.trim().is_empty() && !v.trim().is_empty())
                    .map(|(l, v)| Fact { label: l.trim().into(), value: v.trim().into() })
                    .collect(),
                ingredients: self.ingredients.trim().into(),
                instructions: self.instructions.trim().into(),
                notes: self.notes.trim().into(),
            },
            source: self.source.trim().into(),
            stub: self.stub,
        }
    }
}

/// Something that can be taken back for a few seconds.
#[derive(Clone)]
enum Undo {
    /// A recipe was deleted: its id and title.
    Delete(i64, String),
    /// Two shopping items were combined: both as they were.
    Merge { from: crate::db::ShopItem, into: crate::db::ShopItem },
    /// A photo was changed in Edit: what the notice says, and how to put it back.
    Photo(String, PhotoUndo),
}

/// How to take back a photo change.
#[derive(Clone)]
enum PhotoUndo {
    /// Moved to another step: its step and main-photo flag before.
    Step { id: i64, step: i64, was_cover: bool },
    /// Removed: everything needed to add it again.
    Removed { recipe_id: i64, mime: String, data: Vec<u8>, step: i64, is_cover: bool },
    /// Made the main photo: the main photo before, and the step this one had.
    Main { id: i64, prev: Option<i64>, step: i64 },
    /// Cropped: the picture before.
    Cropped { id: i64, mime: String, data: Vec<u8> },
}

/// A shopping item being dragged onto another.
#[derive(Clone, Copy)]
struct ShopDrag(i64);

/// A group's recipes and their combined ingredients, kept until something changes.
#[derive(Clone)]
struct Group {
    id: i64,
    generation: u64,
    recipes: Vec<RecipeSummary>,
    system: System,
    rows: Vec<units::ShoppingRow>,
}

pub struct App {
    eng: Arc<Engine>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,

    search: String,
    category: String,
    cuisine: String,
    list: Vec<RecipeSummary>,
    categories: Vec<(String, i64)>,
    cuisines: Vec<(String, i64)>,
    total_ready: i64,
    queue_len: i64,
    seen_generation: u64,
    filters_changed: bool,

    selected: Option<i64>,
    recipe: Option<Recipe>,
    editing: Option<EditState>,

    textures: HashMap<(i64, bool), Tex>,
    /// Is there a web address on the clipboard? Checked when the Actions menu opens.
    clip_url: Arc<std::sync::atomic::AtomicBool>,
    actions_open: bool,
    /// Recipes checked in list view, for exporting. Kept while searching.
    checked: std::collections::BTreeSet<i64>,
    /// "Include stubs" by the search box. Off each time the app starts.
    include_stubs: bool,
    /// The open group's contents, and whether its ingredients are showing.
    group: Option<Group>,
    group_ingredients: bool,
    /// Ingredients checked in it (by key).
    ing_checked: std::collections::HashSet<String>,
    paste_text: Option<String>,
    /// The New Recipe form, while open.
    new_recipe: Option<NewRecipe>,
    /// A newer version waiting for an answer, and whether it's being installed.
    update: Option<crate::update::Release>,
    updating: bool,
    /// A picture pasted with a text box's right-click menu, and that box.
    pending_image: Option<(egui::Id, image25::DynamicImage)>,
    settings: Option<SettingsForm>,
    /// The Help window: open, and the section to scroll to.
    help: Option<Option<String>>,
    /// What was just done, for the Undo in its notification.
    undo: Option<(Undo, Instant)>,
    /// The recycle bin: how many are in it, and its window's list while open.
    bin_count: usize,
    bin: Option<Vec<(i64, String, String)>>,
    drop_choice: Option<Vec<PathBuf>>,
    /// The Scan window, and whether it's showing (closing it keeps its pages).
    scan: Option<crate::scan_window::ScanWindow>,
    scan_open: bool,
    /// Which recipes of a document with several are checked: (recipe id, checks).
    several_pick: (i64, Vec<bool>),
    /// Things held back for a "might be a duplicate" confirmation: (item, existing title).
    dupes: Vec<(Incoming, String)>,
    /// The photo shown full size (by id).
    lightbox: Option<i64>,
    /// The photo being cropped, and the box drawn so far.
    crop: Option<CropState>,
    toast: Option<(String, Instant, bool)>,
    logo: Option<TextureHandle>,
    list_mode: bool,
    /// List view column widths as fractions: (title, category); ingredients get the rest.
    cols: (f32, f32),
    plans: Vec<(i64, String, i64)>,
    plan: Option<i64>,
    /// New/rename plan dialog: (plan being renamed, name typed, recipe to add after creating)
    plan_dialog: Option<(Option<i64>, String, Option<i64>)>,
    confirm_delete_plan: Option<(i64, String)>,
    shopping_open: bool,
    shop: Vec<crate::db::ShopItem>,
    /// Quantity being typed, per shopping item.
    shop_edits: HashMap<i64, String>,
    /// The shopping item being renamed: its id, the name so far, and whether
    /// the box was just opened.
    shop_rename: Option<(i64, String, bool)>,
    confirm_clear: bool,
    /// The backup to restore, once confirmed; and whether that's going on.
    confirm_restore: Option<PathBuf>,
    restoring: bool,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, eng: Arc<Engine>) -> Self {
        setup_style(&cc.egui_ctx);
        let ctx = cc.egui_ctx.clone();
        eng.set_repaint(move || ctx.request_repaint());
        let (tx, rx) = channel();
        Self {
            eng,
            tx,
            rx,
            search: String::new(),
            category: String::new(),
            cuisine: String::new(),
            list: vec![],
            categories: vec![],
            cuisines: vec![],
            total_ready: 0,
            queue_len: 0,
            seen_generation: 0,
            filters_changed: true,
            selected: None,
            recipe: None,
            editing: None,
            textures: HashMap::new(),
            clip_url: Default::default(),
            actions_open: false,
            checked: Default::default(),
            include_stubs: false,
            group: None,
            group_ingredients: false,
            ing_checked: Default::default(),
            paste_text: None,
            new_recipe: None,
            pending_image: None,
            settings: None,
            help: None,
            undo: None,
            bin_count: 0,
            bin: None,
            drop_choice: None,
            scan: None,
            scan_open: false,
            several_pick: (0, vec![]),
            dupes: Vec::new(),
            lightbox: None,
            crop: None,
            toast: None,
            logo: decode(include_bytes!("../packaging/icon-1024.png"), 96)
                .map(|img| cc.egui_ctx.load_texture("logo", img, TextureOptions::LINEAR)),
            list_mode: cc.storage.and_then(|st| st.get_string("view")).is_some_and(|v| v == "list"),
            cols: cc
                .storage
                .and_then(|st| st.get_string("cols"))
                .and_then(|v| {
                    let (a, b) = v.split_once(',')?;
                    Some((a.parse().ok()?, b.parse().ok()?))
                })
                .unwrap_or(DEFAULT_COLS),
            plans: vec![],
            plan: None,
            plan_dialog: None,
            confirm_delete_plan: None,
            shopping_open: false,
            shop: vec![],
            shop_edits: HashMap::new(),
            shop_rename: None,
            confirm_clear: false,
            confirm_restore: None,
            restoring: false,
            update: None,
            updating: false,
        }
        .check_for_update()
    }

    /// Look for a newer version on GitHub (quietly; at most one question).
    fn check_for_update(self) -> Self {
        let later = self.eng.cfg().update_later;
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        if crate::update::enabled() && later.as_str() <= today.as_str() {
            let tx = self.tx.clone();
            self.eng.rt.spawn(async move {
                if let Ok(Some(rel)) = crate::update::check().await {
                    let _ = tx.send(Msg::UpdateAvailable(rel));
                }
            });
        }
        self
    }

    /// The one question: update now?
    fn update_dialog(&mut self, ctx: &egui::Context) {
        let Some(rel) = self.update.clone() else { return };
        let mut update = false;
        let mut later = false;
        egui::Window::new("Update")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_width(380.0);
                ui.add_space(6.0);
                ui.label(RichText::new(format!("Recipe Box {} is available", rel.version)).font(bold(16.0)).color(INK));
                ui.label(RichText::new(format!("You have version {}. Recipe Box will restart when it's done.", crate::update::VERSION)).color(MUTED));
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if self.updating {
                        ui.add(egui::Spinner::new().size(14.0).color(BROWN));
                        ui.label(RichText::new("Updating…").color(MUTED));
                    } else {
                        update = ui.add(egui::Button::new(RichText::new("Update Now").color(Color32::WHITE)).fill(BROWN)).clicked();
                        later = ui.button("Not Now").clicked();
                    }
                });
                ui.add_space(4.0);
            });
        if later {
            self.update = None;
            let tomorrow = (chrono::Local::now() + chrono::Duration::days(1)).format("%Y-%m-%d").to_string();
            self.eng.set_update_later(&tomorrow);
        }
        if update {
            self.updating = true;
            let tx = self.tx.clone();
            self.eng.rt.spawn(async move {
                let _ = tx.send(match crate::update::install(&rel).await {
                    Ok(()) => Msg::UpdateInstalled,
                    Err(e) => Msg::UpdateFailed(format!("Couldn't update: {e:#}")),
                });
            });
        }
    }

    fn block<T>(&self, f: impl std::future::Future<Output = T>) -> T {
        self.eng.rt.block_on(f)
    }

    fn toast(&mut self, msg: impl Into<String>, error: bool) {
        self.toast = Some((msg.into(), Instant::now(), error));
    }

    // ---------- data ----------

    fn refresh(&mut self) {
        let eng = self.eng.clone();
        let (q, c, k, stubs) = (self.search.clone(), self.category.clone(), self.cuisine.clone(), self.include_stubs);
        let res = self.block(async move {
            let list = eng.db.search(&q, &c, &k, stubs).await?;
            let cats = eng.db.facet("category", stubs).await?;
            let cuis = eng.db.facet("cuisine", stubs).await?;
            let total = eng.db.search("", "", "", stubs).await?.iter().filter(|r| r.status == "ready").count() as i64;
            let queue = eng.db.queue_count().await?;
            let plans = eng.db.plans().await?;
            let shop = eng.db.shopping().await?;
            let bin = eng.db.deleted().await?.len();
            anyhow::Ok((list, cats, cuis, total, queue, plans, shop, bin))
        });
        match res {
            Ok((list, cats, cuis, total, queue, plans, shop, bin)) => {
                self.shop = shop;
                self.bin_count = bin;
                if self.plan.is_some_and(|p| !plans.iter().any(|x| x.0 == p)) {
                    self.plan = None;
                }
                self.plans = plans;
                self.list = list;
                if !self.category.is_empty() && !cats.iter().any(|c| c.0 == self.category) {
                    self.category.clear();
                    self.filters_changed = true;
                }
                if !self.cuisine.is_empty() && !cuis.iter().any(|c| c.0 == self.cuisine) {
                    self.cuisine.clear();
                    self.filters_changed = true;
                }
                self.categories = cats;
                self.cuisines = cuis;
                self.total_ready = total;
                self.queue_len = queue;
            }
            Err(e) => self.toast(format!("Database error: {e}"), true),
        }
        // Read again while editing too: photos are changed in Edit right away.
        if let Some(id) = self.selected {
            let eng = self.eng.clone();
            match self.block(async move { eng.db.get(id).await }) {
                Ok(Some(r)) => self.recipe = Some(r),
                Ok(None) => {
                    self.selected = None;
                    self.recipe = None;
                    self.editing = None;
                }
                Err(e) => self.toast(format!("Database error: {e}"), true),
            }
        }
    }

    fn open(&mut self, id: i64) {
        self.lightbox = None;
        self.selected = Some(id);
        self.editing = None;
        let eng = self.eng.clone();
        self.recipe = self.block(async move { eng.db.get(id).await }).ok().flatten();
    }

    /// The usual categories plus any already in use, sorted.
    fn category_choices(&self) -> Vec<String> {
        let mut v: Vec<String> = STANDARD_CATEGORIES.iter().map(|s| s.to_string()).collect();
        for (c, _) in &self.categories {
            if !v.iter().any(|x| x.eq_ignore_ascii_case(c)) {
                v.push(c.clone());
            }
        }
        v.sort_by_key(|x| x.to_lowercase());
        v
    }

    /// Change one recipe's category (or cuisine). "Other…" opens the editor.
    fn set_facet(&mut self, id: i64, category: bool, value: Option<String>) {
        let Some(orig) = self.recipe.clone().filter(|r| r.id == id) else { return };
        let mut e = EditState::from(&orig);
        let Some(v) = value else {
            self.editing = Some(e);
            return;
        };
        if category { e.category = v } else { e.cuisine = v }
        let u = e.to_update();
        let eng = self.eng.clone();
        match self.block(async move { eng.save(id, &u).await }) {
            Ok(()) => {
                let eng = self.eng.clone();
                self.recipe = self.block(async move { eng.db.get(id).await }).ok().flatten();
                self.eng.changed();
            }
            Err(e) => self.toast(e.to_string(), true),
        }
    }

    fn back(&mut self) {
        self.back_keep_plan();
        self.plan = None;
        self.shopping_open = false;
    }

    /// Is this ingredient on the shopping list, under any name?
    fn in_shop(&self, key: &str, name: &str) -> bool {
        self.shop.iter().any(|i| i.is(key, name))
    }

    fn shop_label(&self, key: &str, name: &str) -> &'static str {
        if self.in_shop(key, name) { "Add another to the shopping list" } else { "Add to the shopping list" }
    }

    fn add_to_shop(&mut self, name: String, key: String, quantity: String, source: String, liquid: bool) {
        let eng = self.eng.clone();
        let n = name.clone();
        match self.block(async move { eng.db.shop_add(&name, &key, &quantity, &source, liquid).await }) {
            Ok(()) => self.toast(format!("Added {n} to the shopping list"), false),
            Err(e) => self.toast(e.to_string(), true),
        }
        self.eng.changed();
    }

    /// Leave the recipe; stay on the meal plan if we came from one.
    fn back_keep_plan(&mut self) {
        self.lightbox = None;
        self.selected = None;
        self.recipe = None;
        self.editing = None;
    }

    /// Measurement system to show a recipe in (None = as written).
    fn recipe_system(&self, r: &Recipe) -> Option<System> {
        match r.units.as_str() {
            "metric" => Some(System::Metric),
            "us" => Some(System::Us),
            "written" => None,
            _ => match self.eng.cfg().measurements.as_str() {
                "metric" => Some(System::Metric),
                "us" => Some(System::Us),
                _ => None,
            },
        }
    }

    /// Texture for a photo; starts loading it in the background if needed.
    fn texture(&mut self, ctx: &egui::Context, id: i64, thumb: bool) -> Option<TextureHandle> {
        match self.textures.get(&(id, thumb)) {
            Some(Tex::Ready(t)) => return Some(t.clone()),
            Some(_) => return None,
            None => {}
        }
        self.textures.insert((id, thumb), Tex::Loading);
        let eng = self.eng.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        self.eng.rt.spawn(async move {
            let bytes = eng.db.photo(id).await.ok().flatten();
            let img = tokio::task::spawn_blocking(move || bytes.and_then(|b| decode(&b, if thumb { 520 } else { 1600 })))
                .await
                .ok()
                .flatten();
            let _ = tx.send(Msg::Texture(id, thumb, img));
            ctx.request_repaint();
        });
        None
    }

    fn handle_messages(&mut self, ctx: &egui::Context) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Texture(id, thumb, Some(img)) => {
                    let t = ctx.load_texture(format!("photo-{id}-{thumb}"), img, TextureOptions::LINEAR);
                    self.textures.insert((id, thumb), Tex::Ready(t));
                }
                Msg::Texture(id, thumb, None) => {
                    self.textures.insert((id, thumb), Tex::Failed);
                }
                Msg::Toast(s, e) => self.toast(s, e),
                Msg::UpdateAvailable(rel) => self.update = Some(rel),
                Msg::UpdateInstalled => restart(ctx),
                Msg::UpdateFailed(e) => {
                    self.update = None;
                    self.updating = false;
                    self.toast(e, true);
                }
                Msg::Print(p) => ask(&self.tx, ctx, move || Some(crate::print::print_pdf(&p)), |app, _, res| match res {
                    Ok(crate::print::Printed::Dialog) => {}
                    Ok(crate::print::Printed::Opened) => app.toast("Opened the PDF. Print it from there.", false),
                    Err(e) => app.toast(format!("Couldn't print: {e}"), true),
                }),
                Msg::Answer(then) => then(self, ctx),
                Msg::Reveal(p) => reveal(&p),
                Msg::DbTest(r) => {
                    if let Some(f) = self.settings.as_mut() {
                        f.busy = None;
                        f.test = Some(r);
                    }
                }
                Msg::DbSwitched(Ok(summary)) => {
                    self.toast(summary, false);
                    restart(ctx);
                }
                Msg::DbSwitched(Err(e)) => {
                    if let Some(f) = self.settings.as_mut() {
                        f.busy = None;
                        f.test = Some(Err(e));
                    }
                }
            }
        }
        let notices: Vec<_> = std::mem::take(&mut *self.eng.notices.lock().unwrap());
        for (msg, err, path) in notices {
            self.toast(msg, err);
            if let Some(p) = path {
                reveal(&p);
            }
        }
    }

    /// Use a settings file from another computer. Everything applies at once
    /// except the database: that is filled in below, ready to Switch.
    fn import_settings(&mut self, path: &std::path::Path) {
        let imported = match crate::config::Config::read_exported(path) {
            Ok(c) => c,
            Err(e) => return self.toast(e.to_string(), true),
        };
        let db = imported.database_url.clone();
        let eng = self.eng.clone();
        if let Err(e) = self.block(async move { eng.import_settings(imported).await }) {
            return self.toast(format!("Couldn't import the settings: {e}"), true);
        }
        self.open_settings();
        let current = crate::config::split_password(&self.eng.cfg().database_url).0;
        if db == current {
            return self.toast("Settings imported", false);
        }
        // Fill in the database from the file; the user adds any password and Switches.
        let mut from = self.eng.cfg();
        from.database_url = db;
        let st = self.eng.ai_status.lock().unwrap().clone();
        let other = SettingsForm::new(&from, st.model, st.vision_model);
        if let Some(f) = self.settings.as_mut() {
            f.db_kind = other.db_kind;
            f.sqlite_path = other.sqlite_path;
            f.host = other.host;
            f.port = other.port;
            f.dbname = other.dbname;
            f.user = other.user;
            f.password.clear();
            f.copy = false;
        }
        self.toast("Settings imported. The database from that computer is filled in under Recipe database: add its password if it has one, then click Switch.", false);
    }

    /// Delete at once (into the recycle bin), with an Undo in the notification.
    fn delete_recipe(&mut self, id: i64, title: &str) {
        let eng = self.eng.clone();
        if let Err(e) = self.block(async move { eng.db.delete(id).await }) {
            return self.toast(format!("Couldn't delete: {e}"), true);
        }
        self.checked.remove(&id);
        if self.selected == Some(id) {
            self.selected = None;
            self.recipe = None;
        }
        self.toast = None;
        self.undo = Some((Undo::Delete(id, title.to_string()), Instant::now()));
        self.eng.changed();
    }

    fn restore_recipe(&mut self, id: i64) {
        let eng = self.eng.clone();
        match self.block(async move { eng.db.restore(id).await }) {
            Ok(()) => {
                self.eng.changed();
                self.open(id);
            }
            Err(e) => self.toast(format!("Couldn't restore: {e}"), true),
        }
    }

    /// "Deleted …  Undo", for a few seconds after a delete (or combining shopping items).
    fn undo_notice(&mut self, ctx: &egui::Context) {
        let Some((what, at)) = self.undo.clone() else { return };
        if at.elapsed() > Duration::from_secs(8) {
            self.undo = None;
            return;
        }
        let mut undo = false;
        egui::Area::new(egui::Id::new("undo-notice")).anchor(Align2::CENTER_BOTTOM, [0.0, -40.0]).order(egui::Order::Foreground).show(ctx, |ui| {
            Frame::new().fill(INK).corner_radius(CornerRadius::same(8)).inner_margin(Margin::symmetric(16, 8)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let short = |t: &str| t.chars().take(50).collect::<String>();
                    let text = match &what {
                        Undo::Delete(_, title) => format!("Deleted \u{201c}{}\u{201d}", short(title)),
                        Undo::Merge { from, into } => format!("Combined {} into {}", short(&from.name), short(&into.name)),
                        Undo::Photo(text, _) => text.clone(),
                    };
                    ui.label(RichText::new(text).color(Color32::WHITE).size(14.0));
                    ui.add_space(10.0);
                    undo = ui.add(egui::Button::new(RichText::new("Undo").color(Color32::WHITE).strong()).fill(BROWN)).clicked();
                });
            });
        });
        if undo {
            self.undo = None;
            match what {
                Undo::Delete(id, _) => self.restore_recipe(id),
                Undo::Merge { from, into } => {
                    let eng = self.eng.clone();
                    if let Err(e) = self.block(async move { eng.db.shop_unmerge(&from, &into).await }) {
                        self.toast(format!("Couldn't undo: {e}"), true);
                    }
                    self.eng.changed();
                }
                Undo::Photo(_, how) => self.undo_photo(how),
            }
        }
        ctx.request_repaint_after(Duration::from_millis(250));
    }

    fn open_bin(&mut self) {
        let eng = self.eng.clone();
        self.bin = Some(self.block(async move { eng.db.deleted().await }).unwrap_or_default());
    }

    /// The recycle bin: restore, or empty it. Recipes leave it on their own
    /// after 30 days.
    fn bin_window(&mut self, ctx: &egui::Context) {
        let items = self.bin.clone().unwrap_or_default();
        let mut open = true;
        let mut restore = None;
        let mut empty = false;
        egui::Window::new("Recycle Bin")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(460.0)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(RichText::new("Deleted recipes stay here for 30 days, then go for good.").size(12.5).color(MUTED));
                ui.add_space(6.0);
                if items.is_empty() {
                    ui.label(RichText::new("The recycle bin is empty.").color(MUTED));
                }
                egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                    for (id, title, at) in &items {
                        ui.horizontal(|ui| {
                            ui.set_min_width(440.0);
                            ui.vertical(|ui| {
                                ui.label(RichText::new(title).color(INK));
                                ui.label(RichText::new(bin_age(at)).size(12.0).color(MUTED));
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.button("Restore").clicked() {
                                    restore = Some(*id);
                                }
                            });
                        });
                        ui.separator();
                    }
                });
                if !items.is_empty() {
                    ui.add_space(4.0);
                    empty = ui.button("Empty Recycle Bin").on_hover_text("Delete everything here for good, now").clicked();
                }
            });
        if let Some(id) = restore {
            self.bin = None;
            self.restore_recipe(id);
            return;
        }
        if empty {
            let eng = self.eng.clone();
            match self.block(async move { eng.db.purge_deleted(None).await }) {
                Ok(n) => self.toast(format!("Emptied the recycle bin ({n} recipe{})", if n == 1 { "" } else { "s" }), false),
                Err(e) => self.toast(format!("Couldn't empty the recycle bin: {e}"), true),
            }
            self.eng.changed();
            self.bin = None;
            return;
        }
        if !open || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.bin = None;
        }
    }

    fn open_settings(&mut self) {
        let st = self.eng.ai_status.lock().unwrap().clone();
        self.settings = Some(SettingsForm::new(&self.eng.cfg(), st.model, st.vision_model));
    }

    /// Run a background job that ends in a toast (and maybe showing a file).
    fn background(&self, job: impl std::future::Future<Output = anyhow::Result<(String, Option<PathBuf>)>> + Send + 'static) {
        let tx = self.tx.clone();
        let eng = self.eng.clone();
        self.eng.rt.spawn(async move {
            match job.await {
                Ok((msg, reveal)) => {
                    let _ = tx.send(Msg::Toast(msg, false));
                    if let Some(p) = reveal {
                        let _ = tx.send(Msg::Reveal(p));
                    }
                }
                Err(e) => {
                    let _ = tx.send(Msg::Toast(e.to_string(), true));
                }
            }
            eng.changed();
        });
    }

    /// Make a PDF in the background, then show the print dialog for it.
    fn print_job(&self, name: &str, job: impl std::future::Future<Output = anyhow::Result<Vec<u8>>> + Send + 'static) {
        let dir = std::env::temp_dir().join("Recipe Box");
        let path = dir.join(format!("{}.pdf", safe_filename(name)));
        let tx = self.tx.clone();
        self.eng.rt.spawn(async move {
            let res = async {
                let bytes = job.await?;
                std::fs::create_dir_all(&dir)?;
                std::fs::write(&path, bytes)?;
                anyhow::Ok(())
            }
            .await;
            let _ = tx.send(match res {
                Ok(()) => Msg::Print(path),
                Err(e) => Msg::Toast(format!("Couldn't make the page to print: {e}"), true),
            });
        });
    }

    // ---------- adding ----------

    fn add_paths(&mut self, paths: Vec<PathBuf>) {
        let (pictures, files): (Vec<_>, Vec<_>) = paths.into_iter().partition(|p| crate::extract::is_image(&p.to_string_lossy()));
        if !files.is_empty() {
            self.offer_all(files.into_iter().map(Incoming::File).collect());
        }
        if pictures.is_empty() {
            return;
        }
        // Scans of an open book are flattened and paired first, in the background.
        let (tx, eng) = (self.tx.clone(), self.eng.clone());
        self.eng.rt.spawn(async move {
            let p = pictures.clone();
            let items = tokio::task::spawn_blocking(move || crate::spreads::sort(p)).await;
            let items = items.unwrap_or_else(|_| pictures.into_iter().map(Incoming::File).collect());
            let _ = tx.send(Msg::Answer(Box::new(move |app, _| app.offer_all(items))));
            eng.changed();
        });
    }

    fn offer_all(&mut self, items: Vec<Incoming>) {
        let mut n = 0;
        for i in items {
            if self.offer(i) {
                n += 1;
            }
        }
        if n > 0 {
            self.toast(format!("Added {n} item{} to the queue", if n == 1 { "" } else { "s" }), false);
        }
    }

    fn scan_window(&mut self, ctx: &egui::Context) {
        use crate::scan_window::Outcome;
        let Some(w) = self.scan.as_mut().filter(|_| self.scan_open) else { return };
        match w.show(ctx, &self.eng) {
            Outcome::Nothing => {}
            Outcome::Close => self.scan_open = false,
            Outcome::Add(pages, dpi) => {
                self.scan_open = false;
                self.toast("Adding your scan…", false);
                let (tx, eng) = (self.tx.clone(), self.eng.clone());
                self.eng.rt.spawn(async move {
                    let copy = pages.clone();
                    let made = tokio::task::spawn_blocking(move || crate::spreads::combine(copy.iter().map(|p| (**p).clone()).collect(), Some(dpi)))
                    .await;
                    let name = chrono::Local::now().format("Scan %Y-%m-%d %H.%M.%S").to_string();
                    let res = match made {
                        Ok(Ok(pdf)) => eng.add_spread(&name, &pdf).await.map(|_| ()),
                        Ok(Err(e)) => Err(e),
                        Err(e) => Err(e.into()),
                    };
                    let _ = tx.send(match res {
                        Ok(()) => Msg::Toast("Added to the queue".into(), false),
                        // The pages go back in the window, to try again.
                        Err(e) => Msg::Answer(Box::new(move |app, _| {
                            app.toast(format!("Couldn't add the scan: {e}"), true);
                            if let Some(w) = &mut app.scan {
                                w.put_back(pages, dpi);
                                app.scan_open = true;
                            }
                        })),
                    });
                    eng.changed();
                });
            }
        }
    }

    fn several_window(&mut self, ctx: &egui::Context, s: crate::engine::Several) {
        if self.several_pick.0 != s.id || self.several_pick.1.len() != s.recipes.len() {
            self.several_pick = (s.id, vec![true; s.recipes.len()]);
        }
        let mut choice = 0;
        let picks = &mut self.several_pick.1;
        modal(ctx, "More than one recipe", |ui| {
            ui.label(RichText::new(format!("There are {} recipes here. What would you like to do?", s.recipes.len())).font(bold(14.5)));
            ui.add_space(6.0);
            for (d, on) in s.recipes.iter().zip(picks.iter_mut()) {
                ui.checkbox(on, &d.title);
            }
            ui.add_space(8.0);
            let n = picks.iter().filter(|p| **p).count();
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = if n == 1 { "Keep Only That One".to_string() } else { format!("Make {n} Recipes") };
                    if ui.add_enabled(n > 0, egui::Button::new(RichText::new(label).color(Color32::WHITE)).fill(BROWN)).clicked() {
                        choice = 1;
                    }
                    if ui.button("Keep Together as One").clicked() {
                        choice = 2;
                    }
                });
            });
        });
        if choice == 0 && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            choice = 2;
        }
        if choice == 0 {
            return;
        }
        self.eng.several.lock().unwrap().retain(|x| x.id != s.id);
        if choice == 1 {
            let chosen: Vec<usize> = (0..s.recipes.len()).filter(|i| self.several_pick.1[*i]).collect();
            let eng = self.eng.clone();
            if let Err(e) = self.block(async move { eng.separate(&s, &chosen).await }) {
                self.toast(e.to_string(), true);
            }
        }
        self.several_pick = (0, vec![]);
    }

    fn add_url(&mut self, url: String) {
        if self.offer(Incoming::Url(url)) {
            self.toast("Added to the queue", false);
        }
    }

    /// Queue something new, unless it looks like a recipe already in the box;
    /// then hold it for confirmation. True if it was queued now.
    fn offer(&mut self, item: Incoming) -> bool {
        let eng = self.eng.clone();
        let it = item.clone();
        match self.block(async move { eng.suspect_duplicate(&it).await }) {
            Ok(Some(existing)) => {
                self.dupes.push((item, existing));
                false
            }
            _ => self.add_now(item),
        }
    }

    fn add_now(&mut self, item: Incoming) -> bool {
        let eng = self.eng.clone();
        let res = self.block(async move {
            match &item {
                Incoming::File(p) => eng.add_file(p).await,
                Incoming::Url(u) => eng.add_url(u).await,
                Incoming::Text(t) => eng.add_text(t).await,
                Incoming::Spread { name, pdf } => eng.add_spread(name, pdf).await,
                Incoming::Recipe(r) => eng.add_recipe(r).await,
            }
        });
        match res {
            Ok(_) => true,
            Err(e) => {
                self.toast(e.to_string(), true);
                false
            }
        }
    }

    fn add_photos(&mut self, recipe_id: i64, paths: Vec<PathBuf>) {
        let eng = self.eng.clone();
        let tx = self.tx.clone();
        self.eng.rt.spawn(async move {
            let mut ok = 0;
            for p in &paths {
                match eng.add_photo_file(recipe_id, p).await {
                    Ok(()) => ok += 1,
                    Err(e) => {
                        let _ = tx.send(Msg::Toast(format!("Couldn't add photo: {e}"), true));
                    }
                }
            }
            if ok > 0 {
                let _ = tx.send(Msg::Toast(format!("Added {ok} photo{}", if ok == 1 { "" } else { "s" }), false));
            }
        });
    }

    fn handle_drops(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if !dropped.is_empty() && self.new_recipe.is_some() {
            self.drop_on_new_recipe(ctx, dropped);
            return;
        }
        if !dropped.is_empty() {
            let all_images = dropped.iter().all(|p| crate::extract::is_image(&p.to_string_lossy()));
            if all_images && self.editing.is_some() {
                if let Some(id) = self.selected {
                    self.add_photos(id, dropped);
                }
            } else if all_images && self.recipe.is_some() {
                self.drop_choice = Some(dropped); // photos for this recipe (in Edit), or new recipes?
            } else {
                let (zips, files): (Vec<_>, Vec<_>) =
                    dropped.into_iter().partition(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")));
                for z in zips {
                    self.import_recipes(ctx, z);
                }
                self.add_paths(files);
            }
        }
        // Pasting a web address while no text box is active imports it.
        let typing = ctx.memory(|m| m.focused().is_some());
        if !typing {
            let pasted: Vec<String> = ctx.input(|i| {
                i.events
                    .iter()
                    .filter_map(|e| if let egui::Event::Paste(s) = e { Some(s.trim().to_string()) } else { None })
                    .collect()
            });
            for p in pasted {
                if p.starts_with("http://") || p.starts_with("https://") {
                    self.add_url(p);
                }
            }
        }
    }

    // ---------- top bar ----------

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if let Some(logo) = &self.logo {
                // The icon file has macOS's standard margin; show just the tile.
                let m = 100.0 / 1024.0;
                ui.add(egui::Image::new(logo).uv(egui::Rect::from_min_max(egui::pos2(m, m), egui::pos2(1.0 - m, 1.0 - m))).fit_to_exact_size(Vec2::splat(30.0)));
            }
            ui.label(RichText::new("Recipe").font(bold(19.0)).color(BROWN));
            ui.label(RichText::new("Box").font(bold(19.0)).color(INK));
            ui.add_space(-2.0);
            ui.label(RichText::new(concat!("v", env!("CARGO_PKG_VERSION"))).size(13.0).color(MUTED));
            ui.add_space(14.0);
            let s = edit_menu(ui.add(egui::TextEdit::singleline(&mut self.search).hint_text("Search recipes, ingredients…").desired_width(240.0)));
            if s.changed() {
                self.filters_changed = true;
                // Searching always shows the recipe list.
                self.back();
            }
            if !self.search.is_empty() && ui.small_button("×").clicked() {
                self.search.clear();
                self.filters_changed = true;
            }
            ui.add_space(4.0);
            let stubs = text_checkbox(ui, &mut self.include_stubs, "Include stubs");
            if stubs.on_hover_text("Show recipe stubs too. Their titles are in italics.").changed() {
                self.filters_changed = true;
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Help").on_hover_text("How to use Recipe Box (F1)").clicked() {
                    self.help = Some(None);
                }
                if ui.button("Settings").clicked() {
                    self.open_settings();
                }
                ui.add_space(10.0);
                let mut open = false; // the contents only run while it's open
                ui.menu_button("Actions ▼", |ui| {
                    open = true;
                    self.actions_menu(ui);
                });
                if open && !self.actions_open {
                    let (found, ctx) = (self.clip_url.clone(), ui.ctx().clone());
                    crate::clipboard::check(move |yes| {
                        found.store(yes, Ordering::SeqCst);
                        ctx.request_repaint();
                    });
                }
                self.actions_open = open;
            });
        });
    }

    fn actions_menu(&mut self, ui: &mut egui::Ui) {
        ui.set_min_width(170.0);
        if ui.button("New Recipe").on_hover_text("Type in a recipe yourself").clicked() {
            self.recipe = None;
            self.editing = None;
            self.new_recipe = Some(NewRecipe::default());
            ui.close_menu();
        }
        if ui.button("Add Files…").clicked() {
            let dialog = || {
                rfd::FileDialog::new()
                    .add_filter("Recipes", &["pdf", "docx", "doc", "odt", "rtf", "txt", "md", "html", "htm", "jpg", "jpeg", "png", "webp", "gif"])
                    .pick_files()
            };
            ask(&self.tx, ui.ctx(), dialog, |app, _, files| app.add_paths(files));
            ui.close_menu();
        }
        if self.eng.cfg().scan_menu && ui.button("Scan…").on_hover_text("Scan a recipe on your scanner").clicked() {
            match &mut self.scan {
                Some(s) => s.reopened(&self.eng),
                None => self.scan = Some(crate::scan_window::ScanWindow::new(&self.eng)),
            }
            self.scan_open = true;
            ui.close_menu();
        }
        let url = ui
            .add_enabled(self.clip_url.load(Ordering::SeqCst), egui::Button::new("Add URL"))
            .on_hover_text("Add the recipe at the web address you copied")
            .on_disabled_hover_text("Copy a recipe's web address first, then choose this");
        if url.clicked() {
            match crate::clipboard::read_url() {
                Some(u) => self.add_url(u),
                None => self.toast("There's no web address on the clipboard.", true),
            }
            ui.close_menu();
        }
        if ui.button("Paste Recipe…").clicked() {
            self.paste_text = Some(String::new());
            ui.close_menu();
        }
        ui.separator();
        if ui.button("Import…").on_hover_text("Bring in recipes saved with Export Recipe").clicked() {
            let dialog = || rfd::FileDialog::new().add_filter("Exported recipes", &["zip"]).pick_file();
            ask(&self.tx, ui.ctx(), dialog, |app, ctx, path| app.import_recipes(ctx, path));
            ui.close_menu();
        }
        if !self.checked.is_empty() {
            let n = self.checked.len();
            if ui.button(format!("Export {n} Recipe{}…", if n == 1 { "" } else { "s" })).clicked() {
                let ids: Vec<i64> = self.checked.iter().copied().collect();
                // One recipe's file is named after it.
                let name = match ids[..] {
                    [id] => {
                        let eng = self.eng.clone();
                        self.block(async move { eng.db.get(id).await }).ok().flatten().map(|r| r.draft.title).unwrap_or_default()
                    }
                    _ => "Recipes".into(),
                };
                self.export_recipes(ui.ctx(), ids, &name, true);
                ui.close_menu();
            }
        }
    }

    /// Save recipes to a zip that another Recipe Box can import.
    fn export_recipes(&mut self, ctx: &egui::Context, ids: Vec<i64>, name: &str, uncheck: bool) {
        let file = format!("{}.zip", safe_filename(name));
        let dialog = move || {
            rfd::FileDialog::new()
                .set_file_name(&file)
                .set_directory(dirs::document_dir().unwrap_or_default())
                .add_filter("Zip file", &["zip"])
                .save_file()
        };
        ask(&self.tx, ctx, dialog, move |app, ctx, path| {
            let (eng, tx, ctx) = (app.eng.clone(), app.tx.clone(), ctx.clone());
            app.eng.rt.spawn(async move {
                let res = eng.export_recipes(&ids, &path).await;
                let _ = tx.send(Msg::Answer(Box::new(move |app, _| match res {
                    Ok(n) => {
                        if uncheck {
                            app.checked.clear();
                        }
                        app.toast(format!("Exported {n} recipe{}", if n == 1 { "" } else { "s" }), false);
                    }
                    Err(e) => app.toast(format!("Couldn't export: {e}"), true),
                })));
                ctx.request_repaint();
            });
        });
    }

    /// Bring in a zip made by Export Recipe, asking about possible duplicates.
    fn import_recipes(&mut self, ctx: &egui::Context, path: PathBuf) {
        let (eng, tx, ctx) = (self.eng.clone(), self.tx.clone(), ctx.clone());
        self.eng.rt.spawn(async move {
            let res = eng.import_recipes(&path).await;
            let _ = tx.send(Msg::Answer(Box::new(move |app, _| match res {
                Ok((n, held)) => {
                    app.dupes.extend(held);
                    if n > 0 {
                        app.toast(format!("Imported {n} recipe{}", if n == 1 { "" } else { "s" }), false);
                    }
                }
                Err(e) => app.toast(format!("Couldn't import: {e}"), true),
            })));
            ctx.request_repaint();
        });
    }

    /// What AI is in use, for the status bar. Display only.
    fn ai_status(&self, ui: &mut egui::Ui) {
        let st = self.eng.ai_status.lock().unwrap().clone();
        let cfg = self.eng.cfg();
        let no_key = match st.provider {
            Some(crate::cloud::Provider::Gemini) => cfg.gemini_key.is_empty() && !cfg.gemini_key_saved,
            Some(crate::cloud::Provider::Claude) => cfg.claude_key.is_empty() && !cfg.claude_key_saved,
            Some(crate::cloud::Provider::OpenAI) => cfg.openai_key.is_empty() && !cfg.openai_key_saved,
            Some(crate::cloud::Provider::Local) => false,
            None => false,
        };
        let (color, text) = match (&st.pull, st.checked, st.reachable, &st.model) {
            _ if no_key => (WARN, format!("{}: needs a key", st.provider.unwrap().name())),
            (_, _, true, Some(_)) if st.provider.is_some() => (OK, format!("AI: {}", st.provider.unwrap().name())),
            (Some((m, pct, _, false)), ..) => (WARN, format!("Downloading {m}… {pct}%")),
            (_, false, ..) => (MUTED, "Checking AI…".to_string()),
            (_, _, false, _) if st.provider.is_some() => (ERR, format!("{}: not working", st.provider.unwrap().name())),
            (_, _, false, _) => (MUTED, "No AI".to_string()),
            (_, _, true, None) => (WARN, "AI: no text model".to_string()),
            (_, _, true, Some(m)) => (OK, match st.provider { Some(p) => format!("{}: {m}", p.name()), None => format!("AI: {m}") }),
        };
        let (r, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
        ui.painter().circle_filled(r.center(), 3.5, color);
        let resp = ui.label(RichText::new(text).size(12.5).color(MUTED));
        match (&st.provider, &st.model, &st.error) {
            (Some(_), Some(m), _) => { resp.on_hover_text(format!("Model: {m}")); }
            (_, _, Some(e)) => { resp.on_hover_text(e.clone()); }
            _ => {}
        }
    }

    // ---------- sidebar ----------

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(8.0);
        let all = self.category.is_empty() && self.cuisine.is_empty();
        if facet_row(ui, "All recipes", self.total_ready, all && self.plan.is_none() && !self.shopping_open) {
            self.category.clear();
            self.cuisine.clear();
            self.plan = None;
            self.filters_changed = true;
            self.back();
        }
        if facet_row(ui, "Shopping list", self.shop.len() as i64, self.shopping_open) {
            self.back();
            self.shopping_open = true;
        }
        for (title, key) in [("CATEGORY", 0), ("CUISINE", 1)] {
            ui.add_space(16.0);
            ui.label(RichText::new(title).size(11.0).color(MUTED).font(bold(11.0)));
            ui.add_space(4.0);
            let items = if key == 0 { self.categories.clone() } else { self.cuisines.clone() };
            if items.is_empty() {
                ui.label(RichText::new("None yet").size(13.0).color(MUTED));
            }
            for (name, n) in items {
                let cur = if key == 0 { &mut self.category } else { &mut self.cuisine };
                let sel = *cur == name;
                if facet_row(ui, &name, n, sel) {
                    *cur = if sel { String::new() } else { name.clone() };
                    self.filters_changed = true;
                    self.plan = None;
                    self.back();
                }
            }
        }

        ui.add_space(16.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("GROUPS").size(11.0).color(MUTED).font(bold(11.0)));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.small_button("+ New").on_hover_text("New group").clicked() {
                    self.plan_dialog = Some((None, String::new(), None));
                }
            });
        });
        ui.add_space(4.0);
        if self.plans.is_empty() {
            ui.label(RichText::new("None yet").size(13.0).color(MUTED));
        }
        for (id, name, n) in self.plans.clone() {
            let resp = facet_row_resp(ui, &name, n, self.plan == Some(id));
            if resp.clicked() {
                self.back();
                self.plan = Some(id);
                self.group_ingredients = false;
                self.ing_checked.clear();
            }
            // A recipe dragged here: highlight, and add it on drop.
            if resp.dnd_hover_payload::<i64>().is_some() {
                ui.painter().rect_stroke(resp.rect, CornerRadius::same(6), Stroke::new(2.0_f32, BROWN), egui::StrokeKind::Inside);
            }
            if let Some(rid) = resp.dnd_release_payload::<i64>() {
                let eng = self.eng.clone();
                let rid = *rid;
                match self.block(async move { eng.db.add_to_plan(id, rid).await }) {
                    Ok(true) => self.toast(format!("Added to {name}"), false),
                    Ok(false) => self.toast(format!("Already in {name}"), false),
                    Err(e) => self.toast(e.to_string(), true),
                }
                self.eng.changed();
            }
            resp.context_menu(|ui| {
                if ui.button("Rename…").clicked() {
                    self.plan_dialog = Some((Some(id), name.clone(), None));
                    ui.close_menu();
                }
                if ui.button("Delete Group…").clicked() {
                    self.confirm_delete_plan = Some((id, name.clone()));
                    ui.close_menu();
                }
            });
        }
    }

    /// "Add to Group" menu items for a recipe.
    fn add_to_plan_menu(&mut self, ui: &mut egui::Ui, recipe_id: i64) {
        for (pid, name, _) in self.plans.clone() {
            if ui.button(&name).clicked() {
                let eng = self.eng.clone();
                match self.block(async move { eng.db.add_to_plan(pid, recipe_id).await }) {
                    Ok(true) => self.toast(format!("Added to {name}"), false),
                    Ok(false) => self.toast(format!("Already in {name}"), false),
                    Err(e) => self.toast(e.to_string(), true),
                }
                self.eng.changed();
                ui.close_menu();
            }
        }
        if !self.plans.is_empty() {
            ui.separator();
        }
        if ui.button("New Group…").clicked() {
            self.plan_dialog = Some((None, String::new(), Some(recipe_id)));
            ui.close_menu();
        }
    }

    // ---------- list ----------

    fn list_view(&mut self, ui: &mut egui::Ui) {
        let heading = {
            let f: Vec<&str> = [self.category.as_str(), self.cuisine.as_str()].into_iter().filter(|s| !s.is_empty()).collect();
            if !f.is_empty() {
                f.join(" · ")
            } else if !self.search.is_empty() {
                "Search results".into()
            } else {
                "All recipes".into()
            }
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new(heading).font(bold(22.0)).color(INK));
            let n = self.list.len();
            ui.label(RichText::new(format!("{n} recipe{}", if n == 1 { "" } else { "s" })).color(MUTED));
            self.checked_label(ui);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| self.mode_switch(ui));
        });
        ui.add_space(12.0);

        if self.list.is_empty() {
            ui.add_space(80.0);
            ui.vertical_centered(|ui| {
                if self.search.is_empty() && self.category.is_empty() && self.cuisine.is_empty() {
                    ui.label(RichText::new("Your recipe box is empty").font(bold(18.0)).color(INK));
                    ui.add_space(6.0);
                    ui.label(RichText::new("Drag a PDF, Word file, text file or photo anywhere onto this window,\nor paste a web address.").color(MUTED));
                } else {
                    ui.label(RichText::new("Nothing matches").font(bold(18.0)).color(INK));
                    ui.label(RichText::new("Try fewer words or clear the filters.").color(MUTED));
                }
            });
            return;
        }

        let list = self.list.clone();
        self.recipe_list(ui, &list);
    }

    /// "· 3 checked  Uncheck All", when any recipes are.
    fn checked_label(&mut self, ui: &mut egui::Ui) {
        if !self.checked.is_empty() {
            ui.label(RichText::new(format!("· {} checked", self.checked.len())).color(BROWN));
            if ui.small_button("Uncheck All").clicked() {
                self.checked.clear();
            }
        }
    }

    /// Grid or List (in a right-to-left row).
    fn mode_switch(&mut self, ui: &mut egui::Ui) {
        if ui.selectable_label(self.list_mode, "List").clicked() {
            self.list_mode = true;
        }
        if ui.selectable_label(!self.list_mode, "Grid").clicked() {
            self.list_mode = false;
        }
    }

    /// Right-click on a recipe in a list. Failed and queued ones can't go into
    /// groups, but can be taken out of one.
    fn recipe_menu(&mut self, resp: &egui::Response, r: &RecipeSummary) {
        if r.status != "ready" && self.plan.is_none() {
            return;
        }
        resp.context_menu(|ui| {
            if r.status == "ready" {
                ui.menu_button("Add to Group", |ui| self.add_to_plan_menu(ui, r.id));
            }
            if let Some(pid) = self.plan {
                if ui.button("Remove from Group").clicked() {
                    let (eng, id) = (self.eng.clone(), r.id);
                    match self.block(async move { eng.db.remove_from_plan(pid, id).await }) {
                        Ok(()) => self.toast(format!("Took {} out of the group", r.title), false),
                        Err(e) => self.toast(e.to_string(), true),
                    }
                    self.eng.changed();
                    ui.close_menu();
                }
            }
        });
    }

    /// Recipes as a grid of cards or a list, whichever is chosen.
    fn recipe_list(&mut self, ui: &mut egui::Ui, list: &[RecipeSummary]) {
        if self.list_mode {
            self.list_rows(ui, list);
            return;
        }
        let gap = 16.0;
        let min_w = 210.0;
        egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
            let avail = ui.available_width() - 4.0;
            let cols = ((avail + gap) / (min_w + gap)).floor().max(1.0) as usize;
            let w = (avail - gap * (cols as f32 - 1.0)) / cols as f32;
            for row in list.chunks(cols) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for r in row {
                        self.card(ui, r, w);
                    }
                });
                ui.add_space(gap);
            }
        });
    }

    fn card(&mut self, ui: &mut egui::Ui, r: &RecipeSummary, w: f32) {
        let thumb_h = (w * 0.68).round();
        let h = thumb_h + 82.0;
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click_and_drag());
        let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
        if r.status == "ready" {
            resp.dnd_set_drag_payload(r.id); // drag onto a group in the sidebar
        }
        let p = ui.painter_at(rect.expand(2.0));
        let radius = CornerRadius::same(10);
        p.rect(rect, radius, Color32::WHITE, Stroke::new(1.0_f32, if resp.hovered() { BROWN } else { LINE }), egui::StrokeKind::Inside);

        let thumb = egui::Rect::from_min_size(rect.min, Vec2::new(w, thumb_h)).shrink(1.0);
        let top_radius = CornerRadius { nw: 9, ne: 9, sw: 0, se: 0 };
        let tex = r.cover_photo.and_then(|id| self.texture(ui.ctx(), id, true));
        match tex {
            Some(t) => {
                let uv = cover_uv(t.size_vec2(), thumb.size());
                egui::Image::new(&t).uv(uv).corner_radius(top_radius).paint_at(ui, thumb);
            }
            None => {
                p.rect_filled(thumb, top_radius, CREAM);
                if r.status == "ready" {
                    let letter = r.title.chars().next().unwrap_or('?').to_uppercase().to_string();
                    p.text(thumb.center(), Align2::CENTER_CENTER, letter, bold(44.0), BROWN.gamma_multiply(0.8));
                }
            }
        }
        // Status badge for items still in the queue.
        let busy = is_busy(&r.status);
        if busy || r.status == "failed" {
            let (txt, col) = match r.status.as_str() {
                "queued" => ("Queued", MUTED),
                "processing" => ("Processing…", BROWN),
                _ => ("Failed. Click for details", ERR),
            };
            p.text(thumb.center() + Vec2::new(0.0, 16.0), Align2::CENTER_CENTER, txt, FontId::proportional(13.0), col);
            if busy {
                let c = thumb.center() - Vec2::new(0.0, 12.0);
                draw_spinner(&p, c, 9.0, ui.input(|i| i.time));
                ui.ctx().request_repaint_after(Duration::from_millis(50));
            }
        }

        let text_w = w - 24.0;
        let mut job = title_job(&r.title, r.stub, 15.0, text_w);
        job.wrap.max_rows = 2;
        let galley = ui.fonts(|f| f.layout_job(job));
        let ty = thumb.max.y + 10.0;
        p.galley(egui::pos2(rect.min.x + 12.0, ty), galley.clone(), INK);
        let meta = [r.category.as_str(), r.cuisine.as_str()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
        if !meta.is_empty() {
            p.text(egui::pos2(rect.min.x + 12.0, ty + galley.size().y + 4.0), Align2::LEFT_TOP, meta, FontId::proportional(12.5), MUTED);
        }
        if resp.clicked() {
            self.open(r.id);
        }
        self.recipe_menu(&resp, r);
    }

    /// List view: title, category, ingredient names.
    /// The Export checkboxes go to the left of the rows, partly in the margin.
    fn list_rows(&mut self, ui: &mut egui::Ui, list: &[RecipeSummary]) {
        let mut area = ui.available_rect_before_wrap();
        area.min.x -= CHECK_MARGIN;
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(area), |ui| self.list_rows_in(ui, list));
    }

    fn list_rows_in(&mut self, ui: &mut egui::Ui, list: &[RecipeSummary]) {
        let w = ui.available_width() - 6.0 - CHECK_STRIP;
        // Header, with draggable dividers between the columns (double-click resets).
        let (strip, rect) = row_rects(ui, w, 24.0);
        ui.painter().text(strip.center(), Align2::CENTER_CENTER, "EXPORT", bold(11.0), MUTED);
        for i in 0..2 {
            let frac = if i == 0 { self.cols.0 } else { self.cols.0 + self.cols.1 };
            let x = rect.min.x + w * frac;
            let grip = egui::Rect::from_center_size(egui::pos2(x, rect.center().y), Vec2::new(10.0, 24.0));
            let resp = ui.interact(grip, ui.id().with(("col-grip", i)), Sense::click_and_drag()).on_hover_cursor(CursorIcon::ResizeHorizontal);
            if resp.dragged() {
                let d = resp.drag_delta().x / w;
                let (t, c) = &mut self.cols;
                if i == 0 {
                    // Moving the first divider trades width between title and category.
                    let nt = (*t + d).clamp(0.12, *t + *c - 0.08);
                    *c -= nt - *t;
                    *t = nt;
                } else {
                    // The second trades between category and ingredients.
                    *c = (*c + d).clamp(0.08, 0.85 - *t);
                }
            }
            if resp.double_clicked() {
                self.cols = DEFAULT_COLS;
            }
            let active = resp.hovered() || resp.dragged();
            ui.painter().line_segment(
                [egui::pos2(x, rect.min.y + 4.0), egui::pos2(x, rect.max.y - 4.0)],
                Stroke::new(if active { 2.0_f32 } else { 1.0_f32 }, if active { BROWN } else { LINE }),
            );
        }
        let cols = [w * self.cols.0, w * self.cols.1, w * (1.0 - self.cols.0 - self.cols.1)];
        let p = ui.painter();
        let mut x = rect.min.x + 12.0;
        for (t, cw) in ["TITLE", "CATEGORY", "INGREDIENTS"].iter().zip(cols) {
            p.text(egui::pos2(x, rect.center().y), Align2::LEFT_CENTER, *t, bold(11.0), MUTED);
            x += cw;
        }
        egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (n, r) in list.iter().enumerate() {
                let (strip, rect) = row_rects(ui, w, 34.0);
                if r.status == "ready" {
                    let mut on = self.checked.contains(&r.id);
                    if strip_checkbox(ui, strip, &mut on).changed() {
                        if on { self.checked.insert(r.id); } else { self.checked.remove(&r.id); }
                    }
                }
                let resp = ui.interact(rect, ui.id().with(("row", r.id)), Sense::click_and_drag()).on_hover_cursor(CursorIcon::PointingHand);
                if r.status == "ready" {
                    resp.dnd_set_drag_payload(r.id);
                }
                let p = ui.painter_at(rect);
                let bg = if resp.hovered() { Color32::from_rgb(243, 230, 216) } else if n % 2 == 0 { Color32::WHITE } else { PAPER };
                p.rect_filled(rect, CornerRadius::same(4), bg);
                let (category, cat_color) = match r.status.as_str() {
                    "queued" => ("Queued…".to_string(), MUTED),
                    "processing" => ("Processing…".to_string(), BROWN),
                    "failed" => ("Failed".to_string(), ERR),
                    _ => ([r.category.as_str(), r.cuisine.as_str()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · "), INK),
                };
                let cells: [(LayoutJob, Color32); 3] = [
                    (title_job(&r.title, r.stub, 14.0, cols[0] - 18.0), INK),
                    (LayoutJob::simple(category, FontId::proportional(13.5), cat_color, cols[1] - 18.0), cat_color),
                    (LayoutJob::simple(r.ingredient_names.clone(), FontId::proportional(13.0), MUTED, cols[2] - 18.0), MUTED),
                ];
                let mut x = rect.min.x + 12.0;
                for ((mut job, color), cw) in cells.into_iter().zip(cols) {
                    job.wrap.max_rows = 1;
                    let g = ui.fonts(|f| f.layout_job(job));
                    p.galley(egui::pos2(x, rect.center().y - g.size().y / 2.0), g, color);
                    x += cw;
                }
                if resp.clicked() {
                    self.open(r.id);
                }
                self.recipe_menu(&resp, r);
            }
        });
    }

    // ---------- recipe view ----------

    fn recipe_view(&mut self, ui: &mut egui::Ui) {
        let Some(r) = self.recipe.clone() else {
            self.back_keep_plan();
            return;
        };
        let busy = is_busy(&r.status);
        let system = self.recipe_system(&r);

        // Toolbar
        ui.horizontal(|ui| {
            let esc = self.lightbox.is_none() && self.crop.is_none() && ui.input(|i| i.key_pressed(egui::Key::Escape));
            let back_label = if self.plan.is_some() { "← Back to group" } else { "← All recipes" };
            if ui.button(back_label).clicked() || esc {
                self.back_keep_plan();
            }
            if !busy {
                ui.add_space(12.0);
                // The recipe's own choice, or the app-wide setting if it has none.
                let current = match system {
                    Some(System::Metric) => "metric",
                    Some(System::Us) => "us",
                    None => "written",
                };
                let label = |v: &str| match v { "metric" => "Metric", "us" => "US", _ => "As written" };
                let mut choice = None;
                ui.label(RichText::new("Units").color(MUTED));
                egui::ComboBox::from_id_salt(("units", r.id)).selected_text(label(current)).width(110.0).show_ui(ui, |ui| {
                    for v in ["written", "metric", "us"] {
                        if ui.selectable_label(current == v, label(v)).clicked() && current != v {
                            choice = Some(v);
                        }
                    }
                });
                if let Some(c) = choice {
                    let eng = self.eng.clone();
                    let id = r.id;
                    let _ = self.block(async move { eng.db.set_units(id, c).await });
                    self.eng.changed();
                }
            }
            ui.add_space(12.0);
            // A typed-in recipe can be edited while the AI reads it; the edits win.
            if (!busy || r.origin == "manual") && ui.add(egui::Button::new(RichText::new("Edit").color(Color32::WHITE)).fill(BROWN)).clicked() {
                self.editing = Some(EditState::from(&r));
            }
            if r.status == "ready" {
                ui.menu_button("Add to Group ▼", |ui| self.add_to_plan_menu(ui, r.id));
            }
            if !busy {
                if r.photos.is_empty() {
                    if ui.button("Print…").clicked() {
                        self.print_recipe(&r, false);
                    }
                } else {
                    ui.menu_button("Print ▼", |ui| {
                        if ui.button("With Photos…").clicked() {
                            ui.close_menu();
                            self.print_recipe(&r, true);
                        }
                        if ui.button("Without Photos…").clicked() {
                            ui.close_menu();
                            self.print_recipe(&r, false);
                        }
                    });
                }
                ui.menu_button("Export ▼", |ui| {
                    let pdf: &[(&str, bool)] =
                        if r.photos.is_empty() { &[("PDF…", false)] } else { &[("PDF With Photos…", true), ("PDF Without Photos…", false)] };
                    for (label, photos) in pdf {
                        if ui.button(*label).clicked() {
                            ui.close_menu();
                            self.export_pdf(ui.ctx(), &r, *photos);
                        }
                    }
                    ui.separator();
                    if ui.button("Export Recipe…").on_hover_text("Save it with its photos, to import into another Recipe Box").clicked() {
                        ui.close_menu();
                        self.export_recipes(ui.ctx(), vec![r.id], &r.draft.title, false);
                    }
                });
            }
            if !busy && ui.button("Re-run AI").on_hover_text("Have the AI read the recipe again (keeps photos and source)").clicked() {
                let eng = self.eng.clone();
                if let Err(e) = self.block(async move { eng.requeue(r.id).await }) {
                    self.toast(e.to_string(), true);
                }
            }

        });
        ui.add_space(10.0);

        egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
            let width = ui.available_width().min(820.0);
            let margin = ((ui.available_width() - width) / 2.0).max(0.0);
            ui.horizontal(|ui| {
                ui.add_space(margin);
                ui.vertical(|ui| {
                    ui.set_width(width);
                    Frame::new()
                        .fill(Color32::WHITE)
                        .stroke(Stroke::new(1.0_f32, LINE))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::symmetric(40, 32))
                        .show(ui, |ui| {
                            ui.set_width(width - 80.0);
                            let shown = converted(&r, system);
                            self.recipe_sheet(ui, &shown);
                        });
                    // Trash can in the card's top-left corner.
                    let card = ui.min_rect();
                    let at = egui::Rect::from_min_size(card.min + Vec2::new(12.0, 12.0), Vec2::splat(30.0));
                    let trash = ui
                        .put(at, egui::Button::new(RichText::new("🗑").size(17.0).color(MUTED)).frame(false))
                        .on_hover_text("Delete this recipe");
                    if trash.hovered() {
                        ui.painter().rect_filled(at, CornerRadius::same(6), Color32::from_rgba_unmultiplied(160, 60, 40, 22));
                    }
                    if trash.clicked() {
                        self.delete_recipe(r.id, &r.draft.title);
                    }
                    ui.add_space(30.0);
                });
            });
        });
    }

    /// Clear a recipe's failed flag, or the note on it.
    fn clear_note(&mut self, id: i64) {
        let eng = self.eng.clone();
        if let Err(e) = self.block(async move { eng.db.clear_note(id).await }) {
            self.toast(e.to_string(), true);
        }
        self.eng.changed();
    }

    fn recipe_sheet(&mut self, ui: &mut egui::Ui, r: &Recipe) {
        let w = ui.available_width();
        // Status banners
        match r.status.as_str() {
            "queued" | "processing" => {
                banner(ui, CREAM, BROWN, |ui| {
                    ui.add(egui::Spinner::new().size(14.0).color(BROWN));
                    let t = if r.status == "queued" { "Waiting in the queue…" } else { "Processing this recipe…" };
                    ui.label(RichText::new(t).color(BROWN));
                });
                ui.add_space(12.0);
            }
            "failed" => {
                let mut retry = false;
                let mut del = false;
                let mut clear = false;
                banner(ui, Color32::from_rgb(250, 232, 228), ERR, |ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("This one couldn't be imported").font(bold(14.0)).color(ERR));
                        ui.label(RichText::new(&r.error).color(ERR));
                        ui.horizontal(|ui| {
                            retry = ui.button("Try again").clicked();
                            clear = ui.button("Clear").on_hover_text("Keep it, without the failed flag").clicked();
                            del = ui.button("Delete").clicked();
                        });
                    });
                });
                if retry {
                    let eng = self.eng.clone();
                    let id = r.id;
                    let _ = self.block(async move { eng.requeue(id).await });
                }
                if clear {
                    self.clear_note(r.id);
                }
                if del {
                    self.delete_recipe(r.id, &r.draft.title);
                }
                ui.add_space(12.0);
            }
            _ if !r.error.is_empty() => {
                let mut clear = false;
                banner(ui, Color32::from_rgb(252, 243, 226), WARN, |ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&r.error).color(WARN));
                        clear = ui.button("Dismiss").clicked();
                    });
                });
                if clear {
                    self.clear_note(r.id);
                }
                ui.add_space(12.0);
            }
            _ => {}
        }

        ui.vertical_centered(|ui| {
            let title = RichText::new(&r.draft.title).font(bold(30.0)).color(INK);
            ui.label(if r.stub { title.italics() } else { title });
            if !r.draft.description.is_empty() {
                ui.label(RichText::new(&r.draft.description).size(14.0).color(MUTED));
            }
        });
        ui.add_space(16.0);

        // Photos
        self.photos(ui, r, w);

        // Facts bar
        if !r.draft.facts.is_empty() {
            ui.add_space(6.0);
            let n = r.draft.facts.len().min(5);
            let fw = (w * 0.86).min(130.0 * n as f32);
            ui.horizontal(|ui| {
                ui.add_space((w - fw) / 2.0);
                Frame::new().fill(CREAM).stroke(Stroke::new(1.0_f32, LINE)).corner_radius(CornerRadius::same(4)).show(ui, |ui| {
                    ui.set_width(fw);
                    ui.columns(n, |cols| {
                        for (c, f) in cols.iter_mut().zip(r.draft.facts.iter()) {
                            c.vertical_centered(|ui| {
                                ui.add_space(6.0);
                                ui.label(RichText::new(f.label.to_uppercase()).size(10.5).color(MUTED));
                                ui.label(RichText::new(&f.value).size(14.0).color(INK));
                                ui.add_space(6.0);
                            });
                        }
                    });
                });
            });
            ui.add_space(8.0);
        }

        // Ingredients
        let groups = crate::pdf::groups(&r.draft.ingredients);
        if !groups.is_empty() {
            section(ui, "Ingredients");
            let named = groups.iter().filter(|g| !g.name.is_empty()).count();
            let cols = if named >= 2 { groups.len().min(3) } else if groups.iter().map(|g| g.items.len()).sum::<usize>() > 10 { 2 } else { 1 };
            let on_list = self.shop.clone();
            let mut picked: Option<String> = None;
            if cols == 1 {
                for g in &groups {
                    picked = picked.or(ingredient_group(ui, &g.name, &g.items, &on_list));
                }
            } else if named >= 2 {
                for chunk in groups.chunks(cols) {
                    ui.columns(cols, |c| {
                        for (col, g) in c.iter_mut().zip(chunk) {
                            picked = picked.clone().or(ingredient_group(col, &g.name, &g.items, &on_list));
                        }
                    });
                    ui.add_space(6.0);
                }
            } else {
                let items: Vec<String> = groups.iter().flat_map(|g| g.items.clone()).collect();
                let half = items.len().div_ceil(2);
                ui.columns(2, |c| {
                    picked = ingredient_group(&mut c[0], "", &items[..half], &on_list);
                    picked = picked.clone().or(ingredient_group(&mut c[1], "", &items[half..], &on_list));
                });
            }
            if let Some(line) = picked {
                if let Some(ing) = units::parse(&line) {
                    let qty = units::amount_of(&ing);
                    self.add_to_shop(ing.name.clone(), ing.key.clone(), qty, r.draft.title.clone(), ing.liquid);
                }
            }
        }

        // Instructions
        if !r.draft.instructions.trim().is_empty() {
            section(ui, "Instructions");
            let mut n = 0;
            for line in r.draft.instructions.lines().map(str::trim).filter(|l| !l.is_empty()) {
                if let Some(h) = line.strip_prefix('#') {
                    ui.add_space(4.0);
                    ui.label(RichText::new(h.trim_start_matches('#').trim()).font(bold(15.0)).color(INK));
                    continue;
                }
                n += 1;
                let text = strip_number(line);
                ui.horizontal_top(|ui| {
                    ui.add_sized([26.0, 18.0], egui::Label::new(RichText::new(format!("{n}.")).font(bold(15.0)).color(BROWN)));
                    // Text in a horizontal row doesn't wrap unless asked to.
                    ui.add(egui::Label::new(rich_job(&text, 15.0, ui.available_width())).wrap());
                });
                // This step's photos, under its text.
                let mine: Vec<crate::model::Photo> = r.photos.iter().filter(|p| p.step == n as i64).cloned().collect();
                if !mine.is_empty() {
                    ui.add_space(6.0);
                    self.step_photos(ui, &mine, w);
                }
                ui.add_space(6.0);
            }
        }

        if !r.draft.notes.trim().is_empty() {
            section(ui, "Notes");
            for para in r.draft.notes.split("\n\n") {
                ui.label(rich_job(para.trim(), 14.5, w));
                ui.add_space(6.0);
            }
        }

        // Footer: internal details, shown here only (never printed).
        ui.add_space(20.0);
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            let small = |t: String| RichText::new(t).size(12.5).color(MUTED);
            if !is_busy(&r.status) {
                ui.label(small("Category:".into()));
                let cats = self.category_choices();
                if let Some(v) = pick_menu(ui, &r.draft.category, &cats, false) {
                    self.set_facet(r.id, true, v);
                }
                ui.label(small("·".into()));
                ui.label(small("Cuisine:".into()));
                let cuis: Vec<String> = self.cuisines.iter().map(|c| c.0.clone()).collect();
                if let Some(v) = pick_menu(ui, &r.draft.cuisine, &cuis, true) {
                    self.set_facet(r.id, false, v);
                }
                ui.label(small("·".into()));
            }
            ui.label(small("Source:".into()));
            if r.source.starts_with("http") {
                ui.hyperlink_to(RichText::new(domain_of(&r.source)).size(12.5), &r.source);
            } else {
                ui.label(small(if r.source.is_empty() { "—".into() } else { r.source.clone() }));
            }
            ui.label(small("·".into()));
            ui.label(small(format!("Added {}", r.created_at.get(..10).unwrap_or(""))));
            if !r.parsed_by.is_empty() {
                ui.label(small(format!("· {}", r.parsed_by)));
            }
        });
    }

    /// A step's photos: side by side under the step's text, keeping their shape.
    fn step_photos(&mut self, ui: &mut egui::Ui, photos: &[crate::model::Photo], w: f32) {
        let gap = 8.0;
        let indent = 32.0;
        let per_row = photos.len().min(2);
        let tile_w = ((w - indent - gap * (per_row as f32 - 1.0)) / per_row as f32).min(340.0);
        for chunk in photos.chunks(per_row) {
            ui.horizontal(|ui| {
                ui.add_space(indent);
                ui.spacing_mut().item_spacing.x = gap;
                for p in chunk {
                    let tex = self.texture(ui.ctx(), p.id, false);
                    let aspect = tex.as_ref().map(|t| t.size_vec2().y / t.size_vec2().x.max(1.0)).unwrap_or(0.75);
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(tile_w, tile_w * aspect), Sense::click());
                    let resp = resp.on_hover_cursor(CursorIcon::ZoomIn);
                    match tex {
                        Some(t) => {
                            egui::Image::new(&t).corner_radius(CornerRadius::same(6)).paint_at(ui, rect);
                        }
                        None => {
                            ui.painter().rect_filled(rect, CornerRadius::same(6), CREAM);
                        }
                    }
                    if resp.hovered() {
                        ui.painter().rect_stroke(rect, CornerRadius::same(6), Stroke::new(2.0_f32, BROWN), egui::StrokeKind::Inside);
                    }
                    if resp.clicked() {
                        self.lightbox = Some(p.id);
                    }
                    resp.context_menu(|ui| {
                        if ui.button("Export Photo…").clicked() {
                            self.export_photo(ui.ctx(), p);
                            ui.close_menu();
                        }
                    });
                }
            });
            ui.add_space(gap);
        }
    }

    /// Photos share one area: a single photo fills it, more become a grid.
    /// Click one for the full-size viewer. Read-only: photos are changed in Edit.
    fn photos(&mut self, ui: &mut egui::Ui, r: &Recipe, w: f32) {
        // Step photos are shown with their steps, not here.
        let ordinary: Vec<crate::model::Photo> = r.photos.iter().filter(|p| p.step == 0).cloned().collect();
        let n = ordinary.len();
        if n > 0 {
            let area_h = (w * 0.5).min(380.0);
            let gap = 8.0;
            let cols = n.min(3);
            let rows = n.div_ceil(cols);
            let tile_w = (w - gap * (cols as f32 - 1.0)) / cols as f32;
            let tile_h = if rows == 1 { area_h } else { ((area_h - gap) / 2.0).max(130.0) };
            for chunk in ordinary.chunks(cols) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for p in chunk.iter() {
                        let (rect, resp) = ui.allocate_exact_size(Vec2::new(tile_w, tile_h), Sense::click());
                        let resp = resp.on_hover_cursor(CursorIcon::ZoomIn);
                        match self.texture(ui.ctx(), p.id, n > 1) {
                            Some(t) => {
                                let uv = cover_uv(t.size_vec2(), rect.size());
                                egui::Image::new(&t).uv(uv).corner_radius(CornerRadius::same(8)).paint_at(ui, rect);
                            }
                            None => {
                                ui.painter().rect_filled(rect, CornerRadius::same(8), CREAM);
                            }
                        }
                        if resp.hovered() {
                            ui.painter().rect_stroke(rect, CornerRadius::same(8), Stroke::new(2.0_f32, BROWN), egui::StrokeKind::Inside);
                        }
                        if p.is_cover && n > 1 {
                            let badge = egui::Rect::from_min_size(rect.min + Vec2::new(8.0, 8.0), Vec2::new(46.0, 20.0));
                            ui.painter().rect_filled(badge, CornerRadius::same(10), BROWN.gamma_multiply(0.9));
                            ui.painter().text(badge.center(), Align2::CENTER_CENTER, "Main", bold(11.5), Color32::WHITE);
                        }
                        if resp.clicked() {
                            self.lightbox = Some(p.id);
                        }
                        resp.context_menu(|ui| {
                            if ui.button("Export Photo…").clicked() {
                                self.export_photo(ui.ctx(), p);
                                ui.close_menu();
                            }
                        });
                    }
                });
                ui.add_space(gap);
            }
        }
        if n > 0 {
            ui.add_space(10.0);
        }
    }

    /// A photo's picture or place changed: drop its cached images and redraw.
    fn photo_changed(&mut self, id: i64) {
        self.textures.remove(&(id, true));
        self.textures.remove(&(id, false));
        self.eng.changed();
    }

    /// Move a photo to a step (0 = an ordinary photo), with Undo.
    fn move_photo(&mut self, p: &crate::model::Photo, step: i64) {
        let (eng, id) = (self.eng.clone(), p.id);
        match self.block(async move { eng.db.set_photo_step(id, step).await }) {
            Ok(()) => {
                let text = if step == 0 { "Made it an ordinary photo".to_string() } else { format!("Moved the photo to step {step}") };
                self.undo = Some((Undo::Photo(text, PhotoUndo::Step { id, step: p.step, was_cover: p.is_cover }), Instant::now()));
            }
            Err(e) => self.toast(e.to_string(), true),
        }
        self.photo_changed(id);
    }

    /// Make a photo the main one (it leaves its step), with Undo.
    fn make_main(&mut self, p: &crate::model::Photo, prev: Option<i64>) {
        let (eng, id) = (self.eng.clone(), p.id);
        match self.block(async move { eng.db.set_cover(id).await }) {
            Ok(()) => self.undo = Some((Undo::Photo("Main photo changed".into(), PhotoUndo::Main { id, prev, step: p.step }), Instant::now())),
            Err(e) => self.toast(e.to_string(), true),
        }
        self.photo_changed(id);
    }

    /// Remove a photo at once, with Undo.
    fn remove_photo(&mut self, id: i64) {
        let eng = self.eng.clone();
        let res = self.block(async move {
            let full = eng.db.photo_full(id).await?;
            eng.db.delete_photo(id).await?;
            Ok::<_, anyhow::Error>(full)
        });
        match res {
            Ok(Some((recipe_id, mime, data, step, is_cover))) => {
                self.undo = Some((Undo::Photo("Photo removed".into(), PhotoUndo::Removed { recipe_id, mime, data, step, is_cover }), Instant::now()));
            }
            Ok(None) => {}
            Err(e) => self.toast(e.to_string(), true),
        }
        self.photo_changed(id);
    }

    fn undo_photo(&mut self, how: PhotoUndo) {
        let eng = self.eng.clone();
        let id = match &how {
            PhotoUndo::Step { id, .. } | PhotoUndo::Cropped { id, .. } | PhotoUndo::Main { id, .. } => *id,
            PhotoUndo::Removed { .. } => 0,
        };
        let res = self.block(async move {
            match how {
                PhotoUndo::Step { id, step, was_cover } => {
                    if was_cover { eng.db.set_cover(id).await } else { eng.db.set_photo_step(id, step).await }
                }
                PhotoUndo::Removed { recipe_id, mime, data, step, is_cover } => eng.db.restore_photo(recipe_id, &mime, data, step, is_cover).await.map(|_| ()),
                PhotoUndo::Cropped { id, mime, data } => eng.db.replace_photo(id, &mime, data).await,
                PhotoUndo::Main { id, prev, step } => {
                    if step > 0 {
                        eng.db.set_photo_step(id, step).await?;
                    }
                    match prev {
                        Some(prev) => eng.db.set_cover(prev).await,
                        None => Ok(()),
                    }
                }
            }
        });
        if let Err(e) = res {
            self.toast(format!("Couldn't undo: {e}"), true);
        }
        self.photo_changed(id);
    }

    /// Save one photo as a file, as it's stored.
    fn export_photo(&mut self, ctx: &egui::Context, p: &crate::model::Photo) {
        let title = self.recipe.as_ref().map(|r| safe_filename(&r.draft.title)).unwrap_or_else(|| "Photo".into());
        let id = p.id;
        let name = if p.step > 0 { format!("{title} - step {}", p.step) } else { title };
        let eng = self.eng.clone();
        let mime = self.block(async move { eng.db.photo_full(id).await }).ok().flatten().map(|f| f.1).unwrap_or_default();
        let ext = match mime.as_str() {
            "image/png" => "png",
            "image/webp" => "webp",
            "image/gif" => "gif",
            _ => "jpg",
        };
        let file = format!("{name}.{ext}");
        let dialog = move || rfd::FileDialog::new().set_file_name(&file).add_filter("Picture", &[ext]).save_file();
        ask(&self.tx, ctx, dialog, move |app, _, path| {
            let eng = app.eng.clone();
            app.background(async move {
                let bytes = eng.db.photo(id).await?.ok_or_else(|| anyhow::anyhow!("The photo is gone"))?;
                std::fs::write(&path, bytes).map_err(|e| anyhow::anyhow!("Couldn't save: {e}"))?;
                Ok((format!("Saved {}", path.file_name().unwrap_or_default().to_string_lossy()), None))
            });
        });
    }

    /// The Photos part of Edit: every photo, labelled Main or Step n.
    /// Right-click for Crop, Use as Main Photo, Move to Step and Remove.
    fn edit_photos(&mut self, ui: &mut egui::Ui, r: &Recipe, steps: &[String]) {
        let order = photo_order(r);
        let tile = Vec2::new(150.0, 112.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
            for p in &order {
                let (rect, resp) = ui.allocate_exact_size(tile, Sense::click());
                let resp = resp.on_hover_cursor(CursorIcon::ZoomIn).on_hover_text("Right-click for Crop, Main Photo, Step and Remove");
                match self.texture(ui.ctx(), p.id, true) {
                    Some(t) => {
                        let uv = cover_uv(t.size_vec2(), rect.size());
                        egui::Image::new(&t).uv(uv).corner_radius(CornerRadius::same(6)).paint_at(ui, rect);
                    }
                    None => {
                        ui.painter().rect_filled(rect, CornerRadius::same(6), CREAM);
                    }
                }
                let badge = if p.step > 0 { Some(format!("Step {}", p.step)) } else if p.is_cover { Some("Main".to_string()) } else { None };
                if let Some(b) = badge {
                    let br = egui::Rect::from_min_size(rect.min + Vec2::new(6.0, 6.0), Vec2::new(8.0 + 7.0 * b.len() as f32, 20.0));
                    ui.painter().rect_filled(br, CornerRadius::same(10), BROWN.gamma_multiply(0.9));
                    ui.painter().text(br.center(), Align2::CENTER_CENTER, b, bold(11.5), Color32::WHITE);
                }
                if resp.hovered() {
                    ui.painter().rect_stroke(rect, CornerRadius::same(6), Stroke::new(2.0_f32, BROWN), egui::StrokeKind::Inside);
                }
                if resp.clicked() {
                    self.lightbox = Some(p.id);
                }
                resp.context_menu(|ui| {
                    if ui.button("Crop…").clicked() {
                        self.crop = Some(CropState { id: p.id, sel: None, anchor: None });
                        ui.close_menu();
                    }
                    if !(p.is_cover && p.step == 0) && ui.button("Use as Main Photo").clicked() {
                        let prev = order.iter().find(|q| q.is_cover).map(|q| q.id);
                        self.make_main(p, prev);
                        ui.close_menu();
                    }
                    if !steps.is_empty() {
                        ui.menu_button("Move to Step", |ui| {
                            if p.step != 0 && ui.button("None (an ordinary photo)").clicked() {
                                self.move_photo(p, 0);
                                ui.close_menu();
                            }
                            for (i, text) in steps.iter().enumerate() {
                                let n = i as i64 + 1;
                                let short: String = text.chars().take(40).collect();
                                let label = format!("{n}. {short}{}", if text.chars().count() > 40 { "…" } else { "" });
                                if ui.add_enabled(p.step != n, egui::Button::new(label)).clicked() {
                                    self.move_photo(p, n);
                                    ui.close_menu();
                                }
                            }
                        });
                    }
                    ui.separator();
                    if ui.button("Remove Photo").clicked() {
                        self.remove_photo(p.id);
                        ui.close_menu();
                    }
                });
            }
        });
        if !order.is_empty() {
            ui.add_space(6.0);
        }
        let id = r.id;
        if ui.button("+ Add Photos…").on_hover_text("Or drag pictures onto the window").clicked() {
            ask(&self.tx, ui.ctx(), pick_pictures, move |app, _, files| app.add_photos(id, files));
        }
    }

    /// Crop window: drag a box on the photo, then Apply or Cancel.
    fn crop_view(&mut self, ctx: &egui::Context) {
        let Some(id) = self.crop.as_ref().map(|c| c.id) else { return };
        let tex = self.texture(ctx, id, false);
        let (mut apply, mut cancel) = (false, false);
        let screen = ctx.screen_rect();
        ctx.layer_painter(egui::LayerId::new(egui::Order::Middle, egui::Id::new("dim")))
            .rect_filled(screen, CornerRadius::ZERO, Color32::from_black_alpha(60));
        egui::Window::new("Crop Photo").collapsible(false).resizable(false).order(egui::Order::Foreground).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            let Some(c) = self.crop.as_mut() else { return };
            match &tex {
                None => {
                    ui.add_space(40.0);
                    ui.label(RichText::new("Loading…").color(MUTED));
                    ui.add_space(40.0);
                }
                Some(t) => {
                    ui.label(RichText::new("Drag a box around the part to keep.").color(MUTED));
                    ui.add_space(6.0);
                    let size = t.size_vec2();
                    let fit = ((screen.width() - 120.0).min(900.0) / size.x).min((screen.height() - 220.0).min(700.0) / size.y);
                    let (rect, resp) = ui.allocate_exact_size(size * fit, Sense::drag());
                    let resp = resp.on_hover_cursor(CursorIcon::Crosshair);
                    egui::Image::new(t).paint_at(ui, rect);
                    let to_frac = |p: Pos2| {
                        let v = (p - rect.min) / rect.size();
                        Pos2::new(v.x.clamp(0.0, 1.0), v.y.clamp(0.0, 1.0))
                    };
                    if resp.drag_started() {
                        c.anchor = resp.interact_pointer_pos().map(to_frac);
                        c.sel = None;
                    }
                    if resp.dragged() {
                        if let (Some(a), Some(p)) = (c.anchor, resp.interact_pointer_pos()) {
                            c.sel = Some(egui::Rect::from_two_pos(a, to_frac(p)));
                        }
                    }
                    if resp.drag_stopped() {
                        c.anchor = None;
                    }
                    if let Some(sel) = c.sel {
                        let box_ = egui::Rect::from_min_max(rect.min + sel.min.to_vec2() * rect.size(), rect.min + sel.max.to_vec2() * rect.size());
                        let shade = Color32::from_black_alpha(130);
                        let p = ui.painter();
                        p.rect_filled(egui::Rect::from_min_max(rect.min, Pos2::new(rect.max.x, box_.min.y)), CornerRadius::ZERO, shade);
                        p.rect_filled(egui::Rect::from_min_max(Pos2::new(rect.min.x, box_.max.y), rect.max), CornerRadius::ZERO, shade);
                        p.rect_filled(egui::Rect::from_min_max(Pos2::new(rect.min.x, box_.min.y), Pos2::new(box_.min.x, box_.max.y)), CornerRadius::ZERO, shade);
                        p.rect_filled(egui::Rect::from_min_max(Pos2::new(box_.max.x, box_.min.y), Pos2::new(rect.max.x, box_.max.y)), CornerRadius::ZERO, shade);
                        p.rect_stroke(box_, CornerRadius::ZERO, Stroke::new(2.0_f32, Color32::WHITE), egui::StrokeKind::Outside);
                    }
                }
            }
            ui.add_space(8.0);
            let usable = c.sel.is_some_and(|s| s.width() > 0.02 && s.height() > 0.02);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    apply = ui.add_enabled(usable, egui::Button::new(RichText::new("Apply").color(Color32::WHITE)).fill(BROWN)).clicked();
                    cancel = ui.button("Cancel").clicked();
                });
            });
        });
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            cancel = true;
        }
        if apply {
            if let Some(sel) = self.crop.as_ref().and_then(|c| c.sel) {
                self.apply_crop(id, sel);
            }
            cancel = true;
        }
        if cancel {
            self.crop = None;
        }
    }

    /// Cut the full-size photo to `sel` (fractions of the picture) and store it.
    fn apply_crop(&mut self, id: i64, sel: egui::Rect) {
        let eng = self.eng.clone();
        let res = self.block(async move {
            let (_, old_mime, bytes, _, _) = eng.db.photo_full(id).await?.ok_or_else(|| anyhow::anyhow!("The photo is gone"))?;
            let old = bytes.clone();
            let out = tokio::task::spawn_blocking(move || -> anyhow::Result<Vec<u8>> {
                let img = image25::load_from_memory(&bytes)?;
                let (w, h) = (img.width() as f32, img.height() as f32);
                let x = (sel.min.x * w).round() as u32;
                let y = (sel.min.y * h).round() as u32;
                let cw = ((sel.width() * w).round() as u32).clamp(1, img.width() - x.min(img.width() - 1));
                let ch = ((sel.height() * h).round() as u32).clamp(1, img.height() - y.min(img.height() - 1));
                crate::photos::to_jpeg(&img.crop_imm(x, y, cw, ch), 4000)
            })
            .await??;
            eng.db.replace_photo(id, "image/jpeg", out).await?;
            Ok::<_, anyhow::Error>((old_mime, old))
        });
        match res {
            Ok((mime, data)) => {
                self.photo_changed(id);
                self.undo = Some((Undo::Photo("Photo cropped".into(), PhotoUndo::Cropped { id, mime, data }), Instant::now()));
            }
            Err(e) => self.toast(format!("Couldn't crop: {e}"), true),
        }
    }

    /// Full-size photo viewer with next/previous: ordinary photos first, then
    /// the step photos in step order.
    fn lightbox_view(&mut self, ctx: &egui::Context) {
        let Some(want) = self.lightbox else { return };
        let Some(r) = self.recipe.clone() else {
            self.lightbox = None;
            return;
        };
        let order = photo_order(&r);
        if order.is_empty() {
            self.lightbox = None;
            return;
        }
        let n = order.len();
        let idx = order.iter().position(|p| p.id == want).unwrap_or(0);
        let photo = order[idx].clone();
        let (left, right, esc) = ctx.input(|i| (i.key_pressed(egui::Key::ArrowLeft), i.key_pressed(egui::Key::ArrowRight), i.key_pressed(egui::Key::Escape)));
        let mut next = Some(idx);
        if left && n > 1 { next = Some((idx + n - 1) % n); }
        if right && n > 1 { next = Some((idx + 1) % n); }
        if esc { next = None; }
        let mut close = esc;

        let screen = ctx.screen_rect();
        let tex = self.texture(ctx, photo.id, false);
        egui::Area::new(egui::Id::new("lightbox")).order(egui::Order::Foreground).fixed_pos(screen.min).show(ctx, |ui| {
            let (bg, bg_resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter().rect_filled(bg, CornerRadius::ZERO, Color32::from_black_alpha(215));
            let bottom = 64.0;
            let avail = egui::Rect::from_min_max(screen.min + Vec2::new(70.0, 30.0), screen.max - Vec2::new(70.0, bottom));
            let mut img_rect = avail;
            if let Some(t) = &tex {
                let s = t.size_vec2();
                let scale = (avail.width() / s.x).min(avail.height() / s.y).min(2.0);
                img_rect = egui::Rect::from_center_size(avail.center(), s * scale);
                egui::Image::new(t).corner_radius(CornerRadius::same(6)).paint_at(ui, img_rect);
            } else {
                ui.put(egui::Rect::from_center_size(avail.center(), Vec2::splat(40.0)), egui::Spinner::new().size(32.0).color(Color32::WHITE));
            }
            // Clicking the dark background (not the photo) closes the viewer.
            if bg_resp.clicked() && !bg_resp.interact_pointer_pos().is_some_and(|p| img_rect.contains(p)) {
                let y = bg_resp.interact_pointer_pos().map(|p| p.y).unwrap_or(0.0);
                if y < screen.max.y - bottom {
                    close = true;
                }
            }
            if n > 1 {
                let arrow = |ui: &mut egui::Ui, pos: egui::Pos2, label: &str| {
                    ui.put(egui::Rect::from_center_size(pos, Vec2::new(44.0, 44.0)), egui::Button::new(RichText::new(label).size(22.0)).corner_radius(CornerRadius::same(22)))
                        .clicked()
                };
                if arrow(ui, egui::pos2(screen.min.x + 35.0, avail.center().y), "←") { next = Some((idx + n - 1) % n); }
                if arrow(ui, egui::pos2(screen.max.x - 35.0, avail.center().y), "→") { next = Some((idx + 1) % n); }
            }
            let bar = egui::Rect::from_min_max(egui::pos2(screen.min.x, screen.max.y - bottom), screen.max);
            ui.scope_builder(egui::UiBuilder::new().max_rect(bar.shrink2(Vec2::new(20.0, 14.0))), |ui| {
                ui.horizontal_centered(|ui| {
                    if n > 1 {
                        ui.label(RichText::new(format!("{} of {n}", idx + 1)).color(Color32::WHITE));
                        ui.add_space(12.0);
                    }
                    let what = if photo.step > 0 { format!("Step {}", photo.step) } else if photo.is_cover { "Main photo".into() } else { String::new() };
                    if !what.is_empty() {
                        ui.label(RichText::new(what).color(Color32::from_gray(200)));
                        ui.add_space(12.0);
                    }
                    if ui.button("Export Photo…").clicked() {
                        self.export_photo(ui.ctx(), &photo);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Close").clicked() {
                            close = true;
                        }
                    });
                });
            });
        });
        self.lightbox = if close { None } else { next.map(|i| order[i].id) };
    }

    /// The recipe as PDF bytes, as shown on screen (units included).
    fn recipe_pdf(&self, r: &Recipe, with_photo: bool) -> impl std::future::Future<Output = anyhow::Result<Vec<u8>>> + Send + 'static {
        let eng = self.eng.clone();
        let r = converted(r, self.recipe_system(r)); // print what's on screen
        async move {
            let (cover, steps) = if with_photo {
                (eng.db.cover_photo(r.id).await.ok().flatten(), eng.db.step_photos(r.id).await.unwrap_or_default())
            } else {
                (None, vec![])
            };
            tokio::task::spawn_blocking(move || crate::pdf::render(&r, cover, steps)).await?
        }
    }

    fn export_pdf(&mut self, ctx: &egui::Context, r: &Recipe, with_photo: bool) {
        let name = format!("{}.pdf", safe_filename(&r.draft.title));
        let job = self.recipe_pdf(r, with_photo);
        ask(&self.tx, ctx, move || pick_pdf(&name), move |app, _, path| {
            app.background(async move {
                let bytes = job.await.map_err(|e| anyhow::anyhow!("PDF failed: {e}"))?;
                std::fs::write(&path, bytes).map_err(|e| anyhow::anyhow!("Couldn't save: {e}"))?;
                open_path(&path);
                Ok((format!("Saved {}", path.file_name().unwrap_or_default().to_string_lossy()), None))
            });
        });
    }

    fn print_recipe(&mut self, r: &Recipe, with_photo: bool) {
        let job = self.recipe_pdf(r, with_photo);
        self.print_job(&r.draft.title, job);
    }

    fn plan_system(&self, plan: i64, titles_ings: &[(String, String)]) -> System {
        let eng = self.eng.clone();
        let stored = self.block(async move { eng.db.plan_units(plan).await }).unwrap_or_default();
        match stored.as_str() {
            "metric" => System::Metric,
            "us" => System::Us,
            _ => match self.eng.cfg().measurements.as_str() {
                "metric" => System::Metric,
                "us" => System::Us,
                _ => {
                    let metric = titles_ings.iter().filter(|(_, i)| units::written_in(i) == System::Metric).count();
                    if metric * 2 > titles_ings.len() { System::Metric } else { System::Us }
                }
            },
        }
    }

    /// The open group's contents, read again only when something changed.
    fn load_group(&mut self, pid: i64) -> Group {
        let generation = self.eng.generation.load(Ordering::SeqCst);
        if let Some(g) = self.group.as_ref().filter(|g| g.id == pid && g.generation == generation) {
            return g.clone();
        }
        let eng = self.eng.clone();
        let list = match self.block(async move { eng.db.plan_list(pid).await }) {
            Ok(l) => l,
            Err(e) => {
                self.toast(format!("Database error: {e}"), true);
                vec![]
            }
        };
        let pairs: Vec<(String, String)> = list.iter().map(|(r, ing)| (r.title.clone(), ing.clone())).collect();
        let system = self.plan_system(pid, &pairs);
        let rows = units::shopping_list(&pairs, system);
        let g = Group { id: pid, generation, recipes: list.into_iter().map(|x| x.0).collect(), system, rows };
        self.group = Some(g.clone());
        g
    }

    fn plan_view(&mut self, ui: &mut egui::Ui) {
        let Some(pid) = self.plan else { return };
        let name = self.plans.iter().find(|p| p.0 == pid).map(|p| p.1.clone()).unwrap_or_default();
        let g = self.load_group(pid);
        let n = g.recipes.len();

        ui.horizontal(|ui| {
            ui.label(RichText::new(&name).font(bold(22.0)).color(INK));
            ui.label(RichText::new(format!("{n} recipe{}", if n == 1 { "" } else { "s" })).color(MUTED));
            if !self.group_ingredients {
                self.checked_label(ui);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if n > 0 && !self.group_ingredients {
                    self.mode_switch(ui);
                } else if n > 0 {
                    self.group_list_tools(ui, &name, &g);
                }
            });
        });
        ui.add_space(8.0);

        if n == 0 {
            ui.add_space(60.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("No recipes in this group yet").font(bold(17.0)).color(INK));
                ui.add_space(4.0);
                ui.label(RichText::new("Drag a recipe onto the group's name in the sidebar, use \"Add to Group\" on a recipe, or right-click a recipe.").color(MUTED));
            });
            return;
        }

        ui.horizontal(|ui| {
            if ui.selectable_label(!self.group_ingredients, "Recipes").clicked() {
                self.group_ingredients = false;
            }
            if ui.selectable_label(self.group_ingredients, "Ingredients").clicked() {
                self.group_ingredients = true;
            }
        });
        ui.add_space(12.0);
        if self.group_ingredients {
            self.group_ingredients_view(ui, &g);
        } else {
            self.recipe_list(ui, &g.recipes);
        }
    }

    /// Units, Copy List, Export PDF and Print for a group's ingredients (in a
    /// right-to-left row).
    fn group_list_tools(&mut self, ui: &mut egui::Ui, name: &str, g: &Group) {
        let titles = || g.recipes.iter().map(|r| r.title.clone()).collect::<Vec<_>>();
        if !g.rows.is_empty() {
            if ui.button("Print…").clicked() {
                let (title, titles, rows) = (name.to_string(), titles(), g.rows.clone());
                self.print_job(&format!("{name} ingredients"), async move {
                    tokio::task::spawn_blocking(move || crate::pdf::render_list(&title, &titles, &rows)).await?
                });
            }
            if ui.button("Export PDF…").clicked() {
                self.export_list_pdf(ui.ctx(), name, titles(), &g.rows);
            }
            if ui.button("Copy List").on_hover_text("Copy the ingredient list as text").clicked() {
                ui.ctx().copy_text(list_as_text(name, &g.rows));
                self.toast("Ingredient list copied", false);
            }
        }
        ui.add_space(10.0);
        // Totals need one system, so no "as written" here.
        let mut choice = None;
        let shown = if g.system == System::Metric { "Metric" } else { "US" };
        egui::ComboBox::from_id_salt(("plan-units", g.id)).selected_text(shown).width(90.0).show_ui(ui, |ui| {
            if ui.selectable_label(g.system == System::Metric, "Metric").clicked() && g.system != System::Metric { choice = Some("metric"); }
            if ui.selectable_label(g.system == System::Us, "US").clicked() && g.system != System::Us { choice = Some("us"); }
        });
        ui.label(RichText::new("Units").color(MUTED)); // right-to-left row: shows before the menu
        if let Some(c) = choice {
            let (eng, pid) = (self.eng.clone(), g.id);
            let _ = self.block(async move { eng.db.set_plan_units(pid, c).await });
            self.eng.changed();
        }
    }

    /// A group's combined ingredients: check some and add them to the shopping list.
    fn group_ingredients_view(&mut self, ui: &mut egui::Ui, g: &Group) {
        if g.rows.is_empty() {
            ui.label(RichText::new("No ingredients in these recipes yet.").color(MUTED));
            return;
        }
        let mut add: Vec<units::ShoppingRow> = vec![];
        ui.horizontal(|ui| {
            let picked: Vec<_> = g.rows.iter().filter(|r| self.ing_checked.contains(&r.key)).cloned().collect();
            let label = match picked.len() {
                0 => "Add to Shopping List".to_string(),
                n => format!("Add {n} to Shopping List"),
            };
            let button = egui::Button::new(RichText::new(label).color(Color32::WHITE)).fill(BROWN);
            if ui.add_enabled(!picked.is_empty(), button).on_disabled_hover_text("Check the ingredients you need first").clicked() {
                add = picked;
            }
        });
        ui.add_space(8.0);
        egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
            Frame::new().fill(Color32::WHITE).stroke(Stroke::new(1.0_f32, LINE)).corner_radius(CornerRadius::same(8)).inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
                let w = ui.available_width() - 30.0;
                let cols = [w * 0.28, w * 0.52, w * 0.20];
                egui::Grid::new("shopping").num_columns(4).striped(true).spacing([10.0, 6.0]).show(ui, |ui| {
                    let on = g.rows.iter().filter(|r| self.ing_checked.contains(&r.key)).count();
                    let mut all = on == g.rows.len();
                    let some = on > 0 && !all;
                    if ui.scope(|ui| plain_checkbox(ui, &mut all, some)).inner.on_hover_text("Check or uncheck all").changed() {
                        self.ing_checked = if all { g.rows.iter().map(|r| r.key.clone()).collect() } else { Default::default() };
                    }
                    for (h, cw) in ["INGREDIENT", "RECIPES", "TOTAL"].iter().zip(cols) {
                        ui.allocate_ui(Vec2::new(cw - 10.0, 18.0), |ui| {
                            ui.set_width(cw - 10.0);
                            ui.label(RichText::new(*h).font(bold(11.0)).color(MUTED));
                        });
                    }
                    ui.end_row();
                    for row in &g.rows {
                        let mut on = self.ing_checked.contains(&row.key);
                        let mut toggled = ui.scope(|ui| plain_checkbox(ui, &mut on, false)).inner.changed();
                        let listed = self.in_shop(&row.key, &row.name);
                        let mut name = LayoutJob::simple(row.name.clone(), bold(14.5), INK, f32::INFINITY);
                        if listed {
                            name.append("on the list", 8.0, TextFormat { font_id: FontId::proportional(12.0), color: OK, ..Default::default() });
                        }
                        let cells: [egui::WidgetText; 3] = [
                            name.into(),
                            RichText::new(&row.recipes).size(13.5).color(MUTED).into(),
                            RichText::new(&row.total).font(bold(14.5)).color(INK).into(),
                        ];
                        let label = self.shop_label(&row.key, &row.name);
                        for (c, cw) in cells.into_iter().zip(cols) {
                            let resp = ui
                                .allocate_ui(Vec2::new(cw - 10.0, 18.0), |ui| {
                                    ui.set_width(cw - 10.0);
                                    ui.add(egui::Label::new(c).wrap().selectable(false).sense(Sense::click()))
                                })
                                .inner;
                            if resp.clicked() {
                                on = !on;
                                toggled = true;
                            }
                            resp.context_menu(|ui| {
                                if ui.button(label).clicked() {
                                    add = vec![row.clone()];
                                    ui.close_menu();
                                }
                            });
                        }
                        if toggled {
                            if on { self.ing_checked.insert(row.key.clone()); } else { self.ing_checked.remove(&row.key); }
                        }
                        ui.end_row();
                    }
                });
            });
            ui.add_space(20.0);
        });
        if !add.is_empty() {
            self.add_rows_to_shop(g, add);
        }
    }

    /// Put some of a group's ingredients on the shopping list, and uncheck them
    /// (adding an item twice adds its amount twice).
    fn add_rows_to_shop(&mut self, g: &Group, rows: Vec<units::ShoppingRow>) {
        let titles: Vec<String> = g.recipes.iter().map(|r| r.title.clone()).collect();
        let eng = self.eng.clone();
        let items = rows.clone();
        let res = self.block(async move {
            for row in &items {
                let sources = titles.iter().filter(|t| row.recipes.contains(*t)).cloned().collect::<Vec<_>>().join(", ");
                eng.db.shop_add(&row.name, &row.key, &row.total, &sources, units::is_liquid(&row.name)).await?;
            }
            anyhow::Ok(())
        });
        match res {
            Ok(()) => {
                for r in &rows {
                    self.ing_checked.remove(&r.key);
                }
                let what = if let [one] = &rows[..] { one.name.clone() } else { format!("{} ingredients", rows.len()) };
                self.toast(format!("Added {what} to the shopping list"), false);
            }
            Err(e) => self.toast(e.to_string(), true),
        }
        self.eng.changed();
    }

    // ---------- shopping list ----------

    fn shopping_view(&mut self, ui: &mut egui::Ui) {
        let items = self.shop.clone();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Shopping list").font(bold(22.0)).color(INK));
            ui.label(RichText::new(format!("{} item{}", items.len(), if items.len() == 1 { "" } else { "s" })).color(MUTED));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !items.is_empty() {
                    if ui.button("Clear List…").clicked() {
                        self.confirm_clear = true;
                    }
                    if ui.button("Print…").clicked() {
                        self.print_shopping(&items);
                    }
                }
            });
        });
        ui.add_space(12.0);
        if items.is_empty() {
            ui.add_space(60.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("The shopping list is empty").font(bold(17.0)).color(INK));
                ui.add_space(4.0);
                ui.label(RichText::new("Right-click an ingredient in a recipe, or check the ones you need in a group's Ingredients.").color(MUTED));
            });
            return;
        }
        let mut remove = None;
        let mut save: Option<(i64, String)> = None;
        let mut merge: Option<(i64, i64)> = None;
        let mut rename: Option<(i64, String)> = None;
        ui.label(RichText::new("Click a name to change it. Drag one item onto another to combine them.").size(12.5).color(MUTED));
        ui.add_space(6.0);
        egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
            Frame::new().fill(Color32::WHITE).stroke(Stroke::new(1.0_f32, LINE)).corner_radius(CornerRadius::same(8)).inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
                let w = ui.available_width().min(640.0);
                ui.set_width(w);
                ui.spacing_mut().item_spacing.y = 0.0;
                let name_x = 46.0;
                let qty_x = w * 0.62;
                let (head, _) = ui.allocate_exact_size(Vec2::new(w, 22.0), Sense::hover());
                for (t, x) in [("ITEM", name_x), ("QUANTITY", qty_x)] {
                    ui.painter().text(egui::pos2(head.min.x + x, head.center().y), Align2::LEFT_CENTER, t, bold(11.0), MUTED);
                }
                for (n, it) in items.iter().enumerate() {
                    // The row itself is what's dragged and dropped on; the × and
                    // the quantity box sit on top of it. A click renames it.
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 34.0), Sense::click_and_drag());
                    resp.dnd_set_drag_payload(ShopDrag(it.id));
                    let target = resp.dnd_hover_payload::<ShopDrag>().is_some_and(|d| d.0 != it.id);
                    let bg = if target { Color32::from_rgb(243, 230, 216) } else if n % 2 == 0 { PAPER } else { Color32::WHITE };
                    ui.painter().rect_filled(rect, CornerRadius::same(4), bg);
                    if target {
                        ui.painter().rect_stroke(rect, CornerRadius::same(4), Stroke::new(2.0_f32, BROWN), egui::StrokeKind::Inside);
                    }
                    if let Some(d) = resp.dnd_release_payload::<ShopDrag>() {
                        if d.0 != it.id {
                            merge = Some((d.0, it.id));
                        }
                    }
                    if resp.clicked() {
                        self.shop_rename = Some((it.id, it.name.clone(), true));
                    }
                    let renaming = self.shop_rename.as_ref().is_some_and(|r| r.0 == it.id);
                    if !renaming {
                        let mut name = LayoutJob::simple(it.name.clone(), bold(15.0), INK, qty_x - name_x - 10.0);
                        name.wrap.max_rows = 1;
                        let name = ui.fonts(|f| f.layout_job(name));
                        ui.painter().galley(egui::pos2(rect.min.x + name_x, rect.center().y - name.size().y / 2.0), name, INK);
                        let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                        if !it.sources.is_empty() {
                            resp.on_hover_text(format!("{}, for: {}", it.name, it.sources));
                        }
                    } else if let Some((_, text, opened)) = self.shop_rename.as_mut() {
                        let id = egui::Id::new(("shop-name", it.id));
                        let at = egui::Rect::from_min_max(egui::pos2(rect.min.x + name_x - 4.0, rect.min.y + 4.0), egui::pos2(rect.min.x + qty_x - 10.0, rect.max.y - 4.0));
                        let mut cell = ui.new_child(egui::UiBuilder::new().max_rect(at).id_salt(("shop-name-cell", it.id)));
                        let edit = egui::TextEdit::singleline(text).id(id).font(bold(15.0)).vertical_align(Align::Center);
                        let r = edit_menu(cell.add_sized(at.size(), edit));
                        if std::mem::take(opened) {
                            // Everything selected, so typing replaces it.
                            let mut st = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
                            let (a, b) = (egui::text::CCursor::new(0), egui::text::CCursor::new(text.chars().count()));
                            st.cursor.set_char_range(Some(egui::text::CCursorRange::two(a, b)));
                            st.store(ui.ctx(), id);
                            r.request_focus();
                        } else if r.lost_focus() {
                            let text = text.trim().to_string();
                            if !text.is_empty() && text != it.name && !ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                                rename = Some((it.id, text));
                            }
                            self.shop_rename = None;
                        }
                    }
                    let mut row = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(Vec2::new(6.0, 5.0))).id_salt(("shop-row", it.id)).layout(Layout::left_to_right(Align::Center)));
                    if row.small_button("×").on_hover_text("Remove from the list").clicked() {
                        remove = Some(it.id);
                    }
                    let qid = egui::Id::new(("shop-qty", it.id));
                    let typing = ui.memory(|m| m.has_focus(qid));
                    let buf = self.shop_edits.entry(it.id).or_insert_with(|| it.quantity.clone());
                    if !typing && *buf != it.quantity && !ui.input(|i| i.pointer.any_pressed()) {
                        *buf = it.quantity.clone(); // changed elsewhere (e.g. "Add another")
                    }
                    let at = egui::Rect::from_min_max(egui::pos2(rect.min.x + qty_x, rect.min.y + 5.0), rect.max - Vec2::new(6.0, 5.0));
                    let mut cell = ui.new_child(egui::UiBuilder::new().max_rect(at).id_salt(("shop-qty-cell", it.id)));
                    let r = edit_menu(cell.add_sized(at.size(), egui::TextEdit::singleline(buf).id(qid)));
                    if r.lost_focus() && *buf != it.quantity {
                        save = Some((it.id, buf.clone()));
                    }
                }
            });
            ui.add_space(20.0);
        });
        if let Some((id, name)) = rename {
            // A name that's on the list already: that's combining the two.
            let key = units::parse(&name).map(|i| i.key).unwrap_or_default();
            if let Some(other) = items.iter().find(|i| i.id != id && i.is(&key, &name)) {
                merge = Some((id, other.id));
            } else {
                let eng = self.eng.clone();
                if let Err(e) = self.block(async move { eng.db.shop_rename(id, &name).await }) {
                    self.toast(format!("Couldn't rename it: {e}"), true);
                }
                self.eng.changed();
            }
        }
        if let Some((from, into)) = merge {
            let find = |id| items.iter().find(|i| i.id == id).cloned();
            if let (Some(from), Some(into)) = (find(from), find(into)) {
                let (eng, f, t) = (self.eng.clone(), from.clone(), into.clone());
                match self.block(async move { eng.db.shop_merge(&f, &t).await }) {
                    Ok(()) => {
                        self.toast = None;
                        self.undo = Some((Undo::Merge { from, into }, Instant::now()));
                    }
                    Err(e) => self.toast(format!("Couldn't combine them: {e}"), true),
                }
                self.eng.changed();
            }
        }
        if let Some((id, q)) = save {
            let eng = self.eng.clone();
            let _ = self.block(async move { eng.db.shop_set_quantity(id, q.trim()).await });
            self.eng.changed();
        }
        if let Some(id) = remove {
            let eng = self.eng.clone();
            let _ = self.block(async move { eng.db.shop_remove(id).await });
            self.shop_edits.remove(&id);
            self.eng.changed();
        }
    }

    fn print_shopping(&mut self, items: &[crate::db::ShopItem]) {
        let items = items.to_vec();
        self.print_job("Shopping list", async move { tokio::task::spawn_blocking(move || crate::pdf::render_shopping(&items)).await? });
    }

    fn export_list_pdf(&mut self, ctx: &egui::Context, name: &str, titles: Vec<String>, rows: &[units::ShoppingRow]) {
        let file = format!("{} ingredients.pdf", safe_filename(name));
        let title = name.to_string();
        let rows = rows.to_vec();
        ask(&self.tx, ctx, move || pick_pdf(&file), move |app, _, path| {
            app.background(async move {
                let bytes = tokio::task::spawn_blocking(move || crate::pdf::render_list(&title, &titles, &rows)).await??;
                std::fs::write(&path, bytes)?;
                open_path(&path);
                Ok((format!("Saved {}", path.file_name().unwrap_or_default().to_string_lossy()), None))
            });
        });
    }

    // ---------- editor ----------

    fn editor_view(&mut self, ui: &mut egui::Ui) {
        let Some(id) = self.selected else { return };
        let mut save = false;
        let mut cancel = false;
        ui.horizontal(|ui| {
            let esc = self.crop.is_none() && self.lightbox.is_none() && ui.input(|i| i.key_pressed(egui::Key::Escape));
            cancel = ui.button("Cancel").clicked() || esc;
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                save = ui.add(egui::Button::new(RichText::new("Save").color(Color32::WHITE)).fill(BROWN)).clicked()
                    || ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::S));
            });
        });
        ui.add_space(10.0);
        let cats: Vec<String> = self.categories.iter().map(|c| c.0.clone()).collect();
        let cuis: Vec<String> = self.cuisines.iter().map(|c| c.0.clone()).collect();
        let Some(mut e) = self.editing.take() else { return };
        let recipe = self.recipe.clone().filter(|r| r.id == id);
        egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
            let width = ui.available_width().min(860.0);
            let margin = ((ui.available_width() - width) / 2.0).max(0.0);
            ui.horizontal(|ui| {
                ui.add_space(margin);
                ui.vertical(|ui| {
                    ui.set_width(width);
                    Frame::new().fill(Color32::WHITE).stroke(Stroke::new(1.0_f32, LINE)).corner_radius(CornerRadius::same(10)).inner_margin(Margin::same(28)).show(ui, |ui| {
                        let fw = width - 56.0;
                        field(ui, "Title", None, |ui| edit_menu(ui.add(egui::TextEdit::singleline(&mut e.title).desired_width(fw).font(bold(16.0)))));
                        stub_checkbox(ui, &mut e.stub);
                        field(ui, "Description", None, |ui| edit_menu(ui.add(egui::TextEdit::singleline(&mut e.description).desired_width(fw))));
                        ui.columns(2, |c| {
                            field(&mut c[0], "Category", None, |ui| suggest_edit(ui, &mut e.category, &cats));
                            field(&mut c[1], "Cuisine", Some("leave empty if not ethnic/regional"), |ui| suggest_edit(ui, &mut e.cuisine, &cuis));
                        });
                        ui.columns(2, |c| {
                            field(&mut c[0], "Source", Some("not printed"), |ui| edit_menu(ui.add(egui::TextEdit::singleline(&mut e.source).desired_width(f32::INFINITY))));
                            field(&mut c[1], "Search tags", Some("internal, comma separated"), |ui| edit_menu(ui.add(egui::TextEdit::singleline(&mut e.tags).desired_width(f32::INFINITY))));
                        });
                        if let Some(r) = recipe.as_ref() {
                            let steps = crate::ai::steps(&e.instructions);
                            field(ui, "Photos", Some("changes here take effect at once; right-click a photo"), |ui| self.edit_photos(ui, r, &steps));
                        }
                        field(ui, "Facts bar", Some("oven, times, yield… shown under the title"), |ui| {
                            let mut remove = None;
                            for (i, (l, v)) in e.facts.iter_mut().enumerate() {
                                ui.horizontal(|ui| {
                                    edit_menu(ui.add(egui::TextEdit::singleline(l).hint_text("Label (Oven)").desired_width(fw * 0.3)));
                                    edit_menu(ui.add(egui::TextEdit::singleline(v).hint_text("Value (350°F)").desired_width(fw * 0.6)));
                                    if ui.small_button("×").clicked() {
                                        remove = Some(i);
                                    }
                                });
                            }
                            if let Some(i) = remove {
                                e.facts.remove(i);
                            }
                            ui.button("+ Add fact").clicked().then(|| e.facts.push((String::new(), String::new())));
                            ui.label("")
                        });
                        let mono = FontId::monospace(13.5);
                        field(ui, "Ingredients", Some("one per line starting with \"- \"; \"### Name\" lines for groups"), |ui| {
                            edit_menu(ui.add(egui::TextEdit::multiline(&mut e.ingredients).desired_width(fw).desired_rows(12).font(mono.clone())))
                        });
                        field(ui, "Instructions", Some("numbered lines; **bold** for step titles"), |ui| {
                            edit_menu(ui.add(egui::TextEdit::multiline(&mut e.instructions).desired_width(fw).desired_rows(12).font(mono.clone())))
                        });
                        field(ui, "Notes", None, |ui| edit_menu(ui.add(egui::TextEdit::multiline(&mut e.notes).desired_width(fw).desired_rows(4).font(mono.clone()))));
                    });
                    ui.add_space(30.0);
                });
            });
        });

        // A photo menu can close the recipe (e.g. it was deleted meanwhile).
        if self.selected == Some(id) {
            self.editing = Some(e);
        }
        if cancel {
            self.editing = None;
        }
        if save {
            let u = self.editing.as_ref().map(|e| e.to_update()).unwrap_or_default();
            let eng = self.eng.clone();
            match self.block(async move { eng.save(id, &u).await }) {
                Ok(()) => {
                    self.editing = None;
                    self.open(id);
                    self.toast("Saved", false);
                }
                Err(e) => self.toast(format!("Couldn't save: {e}"), true),
            }
        }
    }

    // ---------- dialogs ----------

    fn dialogs(&mut self, ctx: &egui::Context) {
        if let Some(text) = self.paste_text.as_mut() {
            let mut close = false;
            let mut add = false;
            modal(ctx, "Paste a recipe", |ui| {
                egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                    let r = edit_menu(ui.add(egui::TextEdit::multiline(text).desired_width(520.0).desired_rows(14).hint_text("Paste the recipe text here…")));
                    if text.is_empty() && !r.has_focus() {
                        r.request_focus();
                    }
                });
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        add = ui.add(egui::Button::new(RichText::new("Add Recipe").color(Color32::WHITE)).fill(BROWN)).clicked();
                        close = ui.button("Cancel").clicked();
                    });
                });
            });
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                close = true;
            }
            if add {
                let t = text.clone();
                if t.trim().len() < 20 {
                    self.toast("That's too short to be a recipe.", true);
                } else {
                    if self.offer(Incoming::Text(t)) {
                        self.toast("Added to the queue", false);
                    }
                    close = true;
                }
            }
            if close {
                self.paste_text = None;
            }
        }

        if let Some((item, existing)) = self.dupes.first().cloned() {
            let what = match &item {
                Incoming::File(p) => format!("\u{201c}{}\u{201d}", p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()),
                Incoming::Url(u) => format!("This page ({})", domain_of(u)),
                Incoming::Text(_) => "The pasted recipe".to_string(),
                Incoming::Spread { name, .. } => format!("\u{201c}{name}\u{201d}"),
                Incoming::Recipe(r) => format!("\u{201c}{}\u{201d}", r.meta.title),
            };
            let more = self.dupes.len() - 1;
            let mut choice = 0;
            modal(ctx, "Possible duplicate", |ui| {
                ui.label(RichText::new("This might be a duplicate. Are you sure you want to add it?").font(bold(14.5)));
                ui.add_space(6.0);
                ui.label(format!("{what} looks like \u{201c}{existing}\u{201d}, which is already in your recipe box."));
                if more > 0 {
                    ui.add_space(4.0);
                    ui.label(RichText::new(format!("{more} more possible duplicate{} after this one.", if more == 1 { "" } else { "s" })).color(MUTED));
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(egui::Button::new(RichText::new("Add Anyway").color(Color32::WHITE)).fill(BROWN)).clicked() {
                            choice = 1;
                        }
                        if ui.button("Don't Add").clicked() {
                            choice = 2;
                        }
                        if more > 0 && ui.button("Don't Add Any").clicked() {
                            choice = 3;
                        }
                    });
                });
            });
            if choice == 0 && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                choice = 2;
            }
            match choice {
                1 => {
                    self.dupes.remove(0);
                    let done = if matches!(item, Incoming::Recipe(_)) { "Recipe added" } else { "Added to the queue" };
                    if self.add_now(item) {
                        self.toast(done, false);
                    }
                }
                2 => {
                    self.dupes.remove(0);
                }
                3 => self.dupes.clear(),
                _ => {}
            }
        }

        // One document, several recipes. Not while something is being typed or
        // another question is up; it can wait.
        let busy = self.editing.is_some() || self.new_recipe.is_some() || !self.dupes.is_empty() || self.drop_choice.is_some();
        let several = if busy { None } else { self.eng.several.lock().unwrap().first().cloned() };
        if let Some(s) = several {
            self.several_window(ctx, s);
        }

        if self.bin.is_some() {
            self.bin_window(ctx);
        }

        if let Some(paths) = self.drop_choice.clone() {
            let title = self.recipe.as_ref().map(|r| r.draft.title.clone()).unwrap_or_default();
            let n = paths.len();
            let mut choice = 0;
            modal(ctx, "Add pictures", |ui| {
                ui.label(format!(
                    "Add {} as photo{} of \"{title}\", or import {} as new recipe{} (for photos of recipe cards)?",
                    if n == 1 { "this picture".to_string() } else { format!("these {n} pictures") },
                    if n == 1 { "" } else { "s" },
                    if n == 1 { "it" } else { "them" },
                    if n == 1 { "" } else { "s" },
                ));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(egui::Button::new(RichText::new("Add as Photos").color(Color32::WHITE)).fill(BROWN)).clicked() {
                            choice = 1;
                        }
                        if ui.button("Import as Recipes").clicked() {
                            choice = 2;
                        }
                        if ui.button("Cancel").clicked() {
                            choice = 3;
                        }
                    });
                });
            });
            match choice {
                1 => {
                    // Photos are an edit, so open Edit with them.
                    if let (Some(id), Some(r)) = (self.selected, self.recipe.clone()) {
                        self.editing = Some(EditState::from(&r));
                        self.add_photos(id, paths);
                    }
                    self.drop_choice = None;
                }
                2 => {
                    self.add_paths(paths);
                    self.drop_choice = None;
                }
                3 => self.drop_choice = None,
                _ if ctx.input(|i| i.key_pressed(egui::Key::Escape)) => self.drop_choice = None,
                _ => {}
            }
        }

        if let Some((plan_id, name, then_add)) = self.plan_dialog.clone() {
            let mut name = name;
            let mut close = false;
            let mut ok = false;
            modal(ctx, if plan_id.is_some() { "Rename group" } else { "New group" }, |ui| {
                let r = edit_menu(ui.add(egui::TextEdit::singleline(&mut name).hint_text("e.g. Christmas baking").desired_width(320.0)));
                if !r.has_focus() && name.is_empty() {
                    r.request_focus();
                }
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ok = ui.add_enabled(!name.trim().is_empty(), egui::Button::new(RichText::new(if plan_id.is_some() { "Rename" } else { "Create" }).color(Color32::WHITE)).fill(BROWN)).clicked()
                            || (enter && !name.trim().is_empty());
                        close = ui.button("Cancel").clicked();
                    });
                });
            });
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                close = true;
            }
            if ok {
                let eng = self.eng.clone();
                let n = name.trim().to_string();
                let res = self.block(async move {
                    let id = match plan_id {
                        Some(id) => {
                            eng.db.rename_plan(id, &n).await?;
                            id
                        }
                        None => eng.db.create_plan(&n).await?,
                    };
                    if let Some(rid) = then_add {
                        eng.db.add_to_plan(id, rid).await?;
                    }
                    anyhow::Ok(id)
                });
                match res {
                    Ok(id) => {
                        if then_add.is_some() {
                            self.toast(format!("Added to {}", name.trim()), false);
                        } else if plan_id.is_none() {
                            self.back();
                            self.plan = Some(id);
                        }
                        self.eng.changed();
                    }
                    Err(e) => self.toast(e.to_string(), true),
                }
                close = true;
            }
            self.plan_dialog = if close { None } else { Some((plan_id, name, then_add)) };
        }

        if let Some((id, name)) = self.confirm_delete_plan.clone() {
            let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));
            modal(ctx, "Delete group?", |ui| {
                ui.label(format!("Delete the group \"{name}\"? The recipes themselves stay in your recipe box."));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(egui::Button::new(RichText::new("Delete Group").color(Color32::WHITE)).fill(ERR)).clicked() {
                            let eng = self.eng.clone();
                            let _ = self.eng.rt.block_on(async move { eng.db.delete_plan(id).await });
                            self.plan = None;
                            self.eng.changed();
                            close = true;
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                });
            });
            if close {
                self.confirm_delete_plan = None;
            }
        }

        if let Some(path) = self.confirm_restore.clone() {
            let mut close = !self.restoring && ctx.input(|i| i.key_pressed(egui::Key::Escape));
            let mut go = false;
            modal(ctx, "Restore from this backup?", |ui| {
                ui.label(RichText::new(path.file_name().unwrap_or_default().to_string_lossy()).font(bold(14.5)));
                ui.add_space(4.0);
                ui.label("Everything in your recipe box now is replaced by what's in the backup. What you have now is backed up first, and Recipe Box restarts.");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if self.restoring {
                        ui.add(egui::Spinner::new().size(14.0).color(BROWN));
                        ui.label(RichText::new("Restoring…").color(MUTED));
                        return;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        go = ui.add(egui::Button::new(RichText::new("Restore").color(Color32::WHITE)).fill(ERR)).clicked();
                        close |= ui.button("Cancel").clicked();
                    });
                });
            });
            if close {
                self.confirm_restore = None;
            }
            if go {
                self.restoring = true;
                let (eng, tx, ctx) = (self.eng.clone(), self.tx.clone(), ctx.clone());
                self.eng.rt.spawn(async move {
                    let res = crate::startup::restore(&eng.db, &path, crate::startup::STEPS, &crate::startup::backup_dir()).await;
                    let _ = tx.send(Msg::Answer(Box::new(move |app, ctx| match res {
                        Ok(_) => restart(ctx),
                        Err(e) => {
                            app.restoring = false;
                            app.confirm_restore = None;
                            app.toast(format!("{e:#}"), true);
                        }
                    })));
                    ctx.request_repaint();
                });
            }
        }

        if self.confirm_clear {
            let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));
            modal(ctx, "Clear the shopping list?", |ui| {
                ui.label("Remove everything from the shopping list?");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(egui::Button::new(RichText::new("Clear List").color(Color32::WHITE)).fill(ERR)).clicked() {
                            let eng = self.eng.clone();
                            let _ = self.eng.rt.block_on(async move { eng.db.shop_clear().await });
                            self.shop_edits.clear();
                            self.eng.changed();
                            close = true;
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                });
            });
            if close {
                self.confirm_clear = false;
            }
        }

        if self.settings.is_some() {
            self.settings_window(ctx);
        }
        if self.update.is_some() {
            self.update_dialog(ctx);
        }
    }

    /// The user guide (docs/USER_GUIDE.md), with links to its sections.
    fn help_window(&mut self, ctx: &egui::Context) {
        let Some(mut target) = self.help.clone() else { return };
        let mut open = true;
        let screen = ctx.screen_rect();
        egui::Window::new("Recipe Box Help")
            .open(&mut open)
            .order(egui::Order::Foreground)
            .collapsible(false)
            .resizable(true)
            .default_size([680.0, (screen.height() * 0.8).min(760.0)])
            .default_pos(screen.center() - Vec2::new(340.0, (screen.height() * 0.4).min(380.0)))
            .show(ctx, |ui| {
                // Section links.
                ui.horizontal_wrapped(|ui| {
                    for title in USER_GUIDE.lines().filter_map(|l| l.strip_prefix("## ")) {
                        if ui.link(RichText::new(title).size(12.5)).clicked() {
                            target = Some(title.to_string());
                        }
                    }
                });
                ui.separator();
                egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
                    ui.set_max_width(ui.available_width() - 12.0);
                    markdown(ui, USER_GUIDE, &mut target);
                });
            });
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            open = false;
        }
        self.help = if open { Some(target) } else { None };
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        let st = self.eng.ai_status.lock().unwrap().clone();
        let cfg = self.eng.cfg();
        let mut open = true;
        let mut apply_ai = false;
        // (provider, new key, new model) for set_provider
        let mut cloud_change: Option<(String, Option<String>, Option<String>)> = None;
        let mut local_url_change: Option<String> = None;
        let mut pull: Option<String> = None;
        let mut test = false;
        let mut switch = false;
        let mut file_action = 0; // 1 export, 2 import, 3 process, 4 export settings, 5 import settings, 6 back up, 7 restore
        let Some(f) = self.settings.as_mut() else { return };
        let busy = f.busy.is_some();

        egui::Window::new("Settings")
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_width(540.0);
                let h = (ctx.screen_rect().height() - 140.0).max(300.0);
                egui::ScrollArea::vertical().max_height(h).min_scrolled_height(h.min(640.0)).show(ui, |ui| {
                    // ---- AI ----
                    ui.label(RichText::new("AI").font(bold(16.0)).color(BROWN));
                    ui.label(RichText::new("What reads your recipes and photos of recipe cards.").size(12.5).color(MUTED));
                    let before = f.provider.clone();
                    ui.radio_value(&mut f.provider, "ollama".to_string(), "Ollama on this computer (free, nothing leaves your computer)");
                    ui.radio_value(&mut f.provider, "gemini".to_string(), "Google Gemini (online; needs an API key, small cost per recipe)");
                    ui.radio_value(&mut f.provider, "claude".to_string(), "Anthropic Claude (online; needs an API key, small cost per recipe)");
                    ui.radio_value(&mut f.provider, "openai".to_string(), "OpenAI ChatGPT (online; needs an API key, small cost per recipe)");
                    ui.radio_value(&mut f.provider, "local".to_string(), "Another AI server (LM Studio, llama.cpp, MLX…, using the OpenAI-style API)");
                    if f.provider != before {
                        f.key_input.clear();
                        cloud_change = Some((f.provider.clone(), None, None));
                    }
                    ui.add_space(6.0);
                    if f.provider == "ollama" {
                    if st.reachable && st.provider.is_none() {
                        ui.label(RichText::new("Connected to Ollama.").color(OK));
                    } else {
                        ui.label(RichText::new("No AI found. Recipes still go in using the basic parser.").color(WARN));
                    }
                    egui::Grid::new("ai").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                        ui.label("Ollama address");
                        ui.horizontal(|ui| {
                            edit_menu(ui.add(egui::TextEdit::singleline(&mut f.ollama_url).desired_width(250.0)));
                            if f.ollama_url.trim() != cfg.ollama_url && ui.button("Apply").clicked() {
                                apply_ai = true;
                            }
                        });
                        ui.end_row();
                        ui.label("Recipe model");
                        if model_combo(ui, "m", &mut f.model, &st.text_models) {
                            apply_ai = true;
                        }
                        ui.end_row();
                        ui.label("Photo model");
                        if model_combo(ui, "v", &mut f.vision, &st.vision_models) {
                            apply_ai = true;
                        }
                        ui.end_row();
                    });
                    } else if f.provider == "local" {
                        let same = st.provider == Some(crate::cloud::Provider::Local);
                        if !st.checked || !same {
                            ui.label(RichText::new("Checking the server…").color(MUTED));
                        } else if st.reachable {
                            ui.label(RichText::new("Connected to the local server.").color(OK));
                        } else {
                            ui.label(RichText::new(st.error.clone().unwrap_or_else(|| "The local server isn't answering.".into())).color(ERR));
                        }
                        let saved = !cfg.local_key.is_empty() || cfg.local_key_saved;
                        egui::Grid::new("local").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                            ui.label("Server address");
                            ui.horizontal(|ui| {
                                edit_menu(ui.add(egui::TextEdit::singleline(&mut f.local_url).desired_width(260.0)));
                                if f.local_url.trim() != cfg.local_url && ui.button("Apply").clicked() {
                                    local_url_change = Some(f.local_url.trim().to_string());
                                }
                            });
                            ui.end_row();
                            ui.label("API key");
                            ui.horizontal(|ui| {
                                let hint = if saved { "saved (type a new key to replace it)" } else { "usually not needed" };
                                secret_field(ui, &mut f.key_input, &mut f.show_pw, hint, 260.0);
                                if !f.key_input.trim().is_empty() && ui.button("Save Key").clicked() {
                                    cloud_change = Some((f.provider.clone(), Some(f.key_input.trim().to_string()), None));
                                    f.key_input.clear();
                                }
                                if saved && f.key_input.is_empty() && ui.button("Remove").clicked() {
                                    cloud_change = Some((f.provider.clone(), Some(String::new()), None));
                                }
                            });
                            ui.end_row();
                            if same && st.reachable {
                                ui.label("Model");
                                if f.cloud_model.is_empty() || !st.text_models.contains(&f.cloud_model) {
                                    f.cloud_model = st.model.clone().unwrap_or_default();
                                }
                                if model_combo(ui, "lm", &mut f.cloud_model, &st.text_models) {
                                    cloud_change = Some((f.provider.clone(), None, Some(f.cloud_model.clone())));
                                }
                                ui.end_row();
                            }
                        });
                        ui.label(
                            RichText::new(
                                "Usual addresses: LM Studio http://localhost:1234/v1, llama.cpp (llama-server) http://localhost:8080/v1, \
                                 mlx-lm http://localhost:8080/v1. For photos and scans, load a model that can see images.",
                            )
                            .size(12.0)
                            .color(MUTED),
                        );
                    } else {
                        let gemini = f.provider == "gemini";
                        let (name, saved) = match f.provider.as_str() {
                            "gemini" => ("Gemini", !cfg.gemini_key.is_empty() || cfg.gemini_key_saved),
                            "openai" => ("ChatGPT", !cfg.openai_key.is_empty() || cfg.openai_key_saved),
                            _ => ("Claude", !cfg.claude_key.is_empty() || cfg.claude_key_saved),
                        };
                        let same = st.provider.map(|p| p.name() == name).unwrap_or(false);
                        if !saved {
                            ui.label(RichText::new(format!("Enter your {name} API key to start.")).color(WARN));
                        } else if !st.checked || !same {
                            ui.label(RichText::new(format!("Checking {name}…")).color(MUTED));
                        } else if st.reachable {
                            ui.label(RichText::new(format!("Connected to {name}.")).color(OK));
                        } else {
                            ui.label(RichText::new(st.error.clone().unwrap_or_else(|| format!("{name} isn't working."))).color(ERR));
                        }
                        egui::Grid::new("cloud").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                            ui.label("API key");
                            ui.horizontal(|ui| {
                                let hint = if saved { "saved (type a new key to replace it)" } else { "paste your key here" };
                                secret_field(ui, &mut f.key_input, &mut f.show_pw, hint, 260.0);
                                if !f.key_input.trim().is_empty() && ui.button("Save Key").clicked() {
                                    cloud_change = Some((f.provider.clone(), Some(f.key_input.trim().to_string()), None));
                                    f.key_input.clear();
                                }
                                if saved && f.key_input.is_empty() && ui.button("Remove").on_hover_text("Forget the saved key").clicked() {
                                    cloud_change = Some((f.provider.clone(), Some(String::new()), None));
                                }
                            });
                            ui.end_row();
                            if saved && same && st.reachable {
                                ui.label("Model");
                                if f.cloud_model.is_empty() || !st.text_models.contains(&f.cloud_model) {
                                    f.cloud_model = st.model.clone().unwrap_or_default();
                                }
                                if model_combo(ui, "cm", &mut f.cloud_model, &st.text_models) {
                                    cloud_change = Some((f.provider.clone(), None, Some(f.cloud_model.clone())));
                                }
                                ui.end_row();
                            }
                        });
                        ui.label(
                            RichText::new(format!(
                                "Your key is kept in {}, for your login only. It is never put in the recipe database or in export files.",
                                crate::secrets::location()
                            ))
                            .size(12.0)
                            .color(MUTED),
                        );
                        if gemini {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("Get a key at").size(12.0).color(MUTED));
                                ui.hyperlink_to(RichText::new("aistudio.google.com/apikey").size(12.0), "https://aistudio.google.com/apikey");
                            });
                        } else if f.provider == "openai" {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("Get a key at").size(12.0).color(MUTED));
                                ui.hyperlink_to(RichText::new("platform.openai.com/api-keys").size(12.0), "https://platform.openai.com/api-keys");
                                ui.label(RichText::new("and add credit to the account (a ChatGPT subscription doesn't include it).").size(12.0).color(MUTED));
                            });
                        } else {
                            ui.label(RichText::new("Get a key in the Claude Console (API keys), and add credit to the account.").size(12.0).color(MUTED));
                        }
                    }
                    if let Some((m, pct, status, done)) = &st.pull {
                        if !done {
                            ui.add(egui::ProgressBar::new(*pct as f32 / 100.0).text(format!("Downloading {m}: {pct}% ({status})")));
                        } else if status != "done" {
                            ui.label(RichText::new(format!("Download of {m} {status}")).color(ERR));
                        }
                    }
                    let downloading = matches!(&st.pull, Some((_, _, _, false)));
                    if f.provider == "ollama" && st.reachable && st.provider.is_none() && !downloading {
                        if st.text_models.is_empty() && ui.button(format!("Download {} (~5 GB)", cfg.model)).clicked() {
                            pull = Some(cfg.model.clone());
                        }
                        if st.vision_models.is_empty() && ui.button(format!("Download {} for photos (~8 GB)", cfg.vision_model)).clicked() {
                            pull = Some(cfg.vision_model.clone());
                        }
                    }

                    ui.add_space(10.0);
                    ui.separator();
                    // ---- Measurements ----
                    ui.label(RichText::new("Measurements").font(bold(16.0)).color(BROWN));
                    ui.label(RichText::new("How recipes show weights, liquids and temperatures, unless you switch a recipe. Cups of flour and other solids always stay as written.").size(12.5).color(MUTED));
                    let mut m = cfg.measurements.clone();
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut m, "written".to_string(), "As written");
                        ui.radio_value(&mut m, "metric".to_string(), "Metric");
                        ui.radio_value(&mut m, "us".to_string(), "US");
                    });
                    if m != cfg.measurements {
                        if let Err(e) = self.eng.set_measurements(&m) {
                            eprintln!("couldn't save settings: {e}");
                        }
                        self.eng.changed();
                    }

                    ui.add_space(10.0);
                    ui.separator();
                    // ---- Scanning ----
                    ui.label(RichText::new("Scanning").font(bold(16.0)).color(BROWN));
                    let mut on = cfg.scan_menu;
                    if text_checkbox(ui, &mut on, "Add scan option to Actions")
                        .on_hover_text(if cfg!(windows) { "Scans straight from your scanner: one on the network, or one Windows has a driver for. It won't work with all scanners." } else { "Scans straight from a network scanner. It won't work with all scanners." })
                        .changed()
                    {
                        if let Err(e) = self.eng.set_scan(|c| c.scan_menu = on) {
                            eprintln!("couldn't save settings: {e}");
                        }
                        self.scan_open &= on;
                    }

                    ui.add_space(10.0);
                    ui.separator();
                    // ---- Database ----
                    ui.label(RichText::new("Recipe database").font(bold(16.0)).color(BROWN));
                    ui.label(RichText::new(format!("Now using: {} ({})", self.eng.db.kind.name(), mask_password(&cfg.database_url))).size(12.5).color(MUTED));
                    ui.add_space(4.0);
                    let before = f.db_kind;
                    ui.radio_value(&mut f.db_kind, 0, "This computer (SQLite file)");
                    ui.radio_value(&mut f.db_kind, 1, "Server: PostgreSQL");
                    ui.radio_value(&mut f.db_kind, 2, "Server: MySQL / MariaDB");
                    if f.db_kind != before {
                        f.test = None;
                        if f.port.is_empty() || f.port == "5432" || f.port == "3306" {
                            f.port = match f.db_kind { 1 => "5432".into(), 2 => "3306".into(), _ => String::new() };
                        }
                    }
                    ui.add_space(4.0);
                    if f.db_kind == 0 {
                        ui.horizontal(|ui| {
                            edit_menu(ui.add(egui::TextEdit::singleline(&mut f.sqlite_path).desired_width(400.0)));
                            if ui.button("Choose…").clicked() {
                                let dialog = || rfd::FileDialog::new().set_file_name("recipes.db").add_filter("Database", &["db", "sqlite"]).save_file();
                                ask(&self.tx, ui.ctx(), dialog, |app, _, p| {
                                    if let Some(f) = app.settings.as_mut() {
                                        f.sqlite_path = p.display().to_string();
                                        f.test = None;
                                    }
                                });
                            }
                        });
                    } else {
                        egui::Grid::new("server").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                            ui.label("Server");
                            ui.horizontal(|ui| {
                                edit_menu(ui.add(egui::TextEdit::singleline(&mut f.host).hint_text("name or address, like 192.168.0.12").desired_width(250.0)));
                                ui.label("Port");
                                edit_menu(ui.add(egui::TextEdit::singleline(&mut f.port).desired_width(60.0)));
                            });
                            ui.end_row();
                            ui.label("Database");
                            edit_menu(ui.add(egui::TextEdit::singleline(&mut f.dbname).desired_width(250.0)));
                            ui.end_row();
                            ui.label("User");
                            edit_menu(ui.add(egui::TextEdit::singleline(&mut f.user).desired_width(250.0)));
                            ui.end_row();
                            ui.label("Password");
                            secret_field(ui, &mut f.password, &mut f.show_pw, "", 250.0);
                            ui.end_row();
                        });
                    }
                    let changed = f.url() != cfg.database_url;
                    ui.add_space(4.0);
                    if changed {
                        ui.add_enabled(!busy, egui::Checkbox::new(&mut f.copy, "Copy my recipes to it (recipes already there are kept)"));
                    }
                    ui.horizontal(|ui| {
                        if busy {
                            ui.add(egui::Spinner::new().size(14.0).color(BROWN));
                            ui.label(RichText::new(f.busy.clone().unwrap_or_default()).color(MUTED));
                        } else {
                            test = ui.button("Test Connection").clicked();
                            if changed {
                                switch = ui
                                    .add(egui::Button::new(RichText::new("Switch to This Database").color(Color32::WHITE)).fill(BROWN))
                                    .clicked();
                            }
                        }
                    });
                    if changed {
                        ui.label(RichText::new("Recipe Box restarts to switch.").size(12.5).color(MUTED));
                    }
                    // Say what's missing instead of silently ignoring the click.
                    if (test || switch) && !f.complete() {
                        f.test = Some(Err(f.missing()));
                        test = false;
                        switch = false;
                    }
                    match &f.test {
                        Some(Ok(m)) => { ui.label(RichText::new(m).color(OK)); }
                        Some(Err(e)) => { ui.label(RichText::new(e).color(ERR)); }
                        None => {}
                    }

                    ui.add_space(10.0);
                    ui.separator();
                    // ---- Recipe files ----
                    ui.label(RichText::new("Recipe files").font(bold(16.0)).color(BROWN));
                    ui.label(RichText::new("Share recipes with another Recipe Box: photos and original documents included.").size(12.5).color(MUTED));
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui.button("Export All Recipes…").clicked() { file_action = 1; }
                        if ui.button("Import Recipes…").clicked() { file_action = 2; }
                    });
                    ui.add_space(2.0);
                    if self.eng.batch_active() {
                        ui.horizontal(|ui| {
                            ui.add(egui::Spinner::new().size(13.0).color(BROWN));
                            ui.label(RichText::new("Processing recipes for someone; the file is written when they're done.").color(MUTED));
                        });
                    } else if ui
                        .button("Process Recipes for Someone…")
                        .on_hover_text("Import a recipebox.export, run its recipes through the AI, and write recipebox.import to send back")
                        .clicked()
                    {
                        file_action = 3;
                    }

                    ui.add_space(10.0);
                    ui.separator();
                    // ---- Backup ----
                    ui.label(RichText::new("Backup").font(bold(16.0)).color(BROWN));
                    ui.label(
                        RichText::new("Everything in one file: recipes, photos, groups, the shopping list and the Recycle Bin. Recipe Box also makes one by itself before it upgrades its database.")
                            .size(12.5)
                            .color(MUTED),
                    );
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui.button("Back Up Now…").clicked() { file_action = 6; }
                        if ui.button("Restore from Backup…").clicked() { file_action = 7; }
                    });

                    ui.add_space(10.0);
                    ui.separator();
                    // ---- Settings file ----
                    ui.label(RichText::new("Settings file").font(bold(16.0)).color(BROWN));
                    ui.label(
                        RichText::new("Moving to a new computer? Save these settings to a file and import them there. API keys and passwords aren't included; you type them in again.")
                            .size(12.5)
                            .color(MUTED),
                    );
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui.button("Export Settings…").clicked() { file_action = 4; }
                        if ui.button("Import Settings…").clicked() { file_action = 5; }
                    });
                    ui.add_space(6.0);
                });
            });

        // ---- act on what was clicked ----
        if apply_ai {
            let (u, m, v) = (f.ollama_url.clone(), f.model.clone(), f.vision.clone());
            let eng = self.eng.clone();
            if let Err(e) = self.eng.rt.block_on(async move { eng.set_ai(&u, &m, &v).await }) {
                self.toast(e.to_string(), true);
            }
        }
        if let Some(u) = local_url_change {
            let eng = self.eng.clone();
            if let Err(e) = self.eng.rt.block_on(async move { eng.set_local_url(&u).await }) {
                self.toast(format!("Couldn't save: {e}"), true);
            }
        }
        if let Some((p, key, model)) = cloud_change {
            let eng = self.eng.clone();
            if let Err(e) = self.eng.rt.block_on(async move { eng.set_provider(&p, key.as_deref(), model.as_deref()).await }) {
                self.toast(format!("Couldn't save: {e}"), true);
            }
        }
        if let Some(m) = pull {
            self.eng.start_pull(m);
        }
        let Some(f) = self.settings.as_mut() else { return };
        if test || switch {
            let url = f.url();
            let copy = f.copy && switch;
            f.busy = Some(if switch { "Switching…".into() } else { "Connecting…".into() });
            f.test = None;
            let eng = self.eng.clone();
            let tx = self.tx.clone();
            self.eng.rt.spawn(async move {
                let res: anyhow::Result<String> = async {
                    // Long enough to answer macOS's "allow local network" question.
                    let target = tokio::time::timeout(Duration::from_secs(60), crate::db::Db::open(&url))
                        .await
                        .map_err(|_| anyhow::anyhow!("No answer from the server after a minute."))??;
                    let there = crate::startup::look(&target).await?;
                    if !switch {
                        return Ok(format!("Connected. That database has {there} recipe{}.", if there == 1 { "" } else { "s" }));
                    }
                    // Any upgrade it needs happens after the restart, where questions can be asked.
                    let mut summary = String::from("Switched databases.");
                    if copy {
                        let target = crate::db::Db::connect(&url).await.map_err(|e| {
                            anyhow::anyhow!("{e:#}\n\nTo use that database, switch to it without copying your recipes. Recipe Box then upgrades it as it starts.")
                        })?;
                        let items = crate::transfer::collect(&eng.db, None).await?;
                        let r = crate::transfer::import(&target, &items).await?;
                        summary = format!("Switched databases. Copied recipes: {}.", r.summary());
                    }
                    eng.set_database_url(&url)?;
                    Ok(summary)
                }
                .await;
                let res = res.map_err(|e| format!("Couldn't connect: {e}"));
                let _ = tx.send(if switch { Msg::DbSwitched(res) } else { Msg::DbTest(res) });
                eng.changed();
            });
        }
        fn recipe_file() -> rfd::FileDialog {
            rfd::FileDialog::new().add_filter("Recipe Box file", &["export", "import"])
        }
        fn backup_file() -> rfd::FileDialog {
            rfd::FileDialog::new().add_filter("Recipe Box backup", &["db"])
        }
        fn settings_file() -> rfd::FileDialog {
            rfd::FileDialog::new().add_filter("Recipe Box settings", &["toml"])
        }
        let documents = || dirs::document_dir().unwrap_or_default();
        match file_action {
            4 => ask(
                &self.tx,
                ctx,
                move || settings_file().set_file_name("Recipe Box settings.toml").set_directory(documents()).save_file(),
                |app, _, path| match app.eng.cfg().export_settings(&path) {
                    Ok(()) => app.toast("Settings saved", false),
                    Err(e) => app.toast(format!("Couldn't save the settings: {e}"), true),
                },
            ),
            6 => ask(
                &self.tx,
                ctx,
                move || {
                    let name = format!("Recipe Box backup {}.db", chrono::Local::now().format("%Y-%m-%d"));
                    backup_file().set_file_name(name).set_directory(documents()).save_file()
                },
                |app, _, path| {
                    let eng = app.eng.clone();
                    app.background(async move {
                        crate::startup::back_up_now(&eng.db, &path).await?;
                        Ok(("Backup saved".into(), Some(path)))
                    });
                },
            ),
            7 => ask(
                &self.tx,
                ctx,
                || {
                    let auto = crate::startup::backup_dir();
                    let d = backup_file();
                    (if auto.is_dir() { d.set_directory(auto) } else { d }).pick_file()
                },
                |app, _, path| app.confirm_restore = Some(path),
            ),
            5 => ask(&self.tx, ctx, || settings_file().pick_file(), |app, _, path| app.import_settings(&path)),
            1 => ask(
                &self.tx,
                ctx,
                move || recipe_file().set_file_name("recipebox.export").set_directory(documents()).save_file(),
                |app, _, path| {
                    let eng = app.eng.clone();
                    app.background(async move {
                        let n = eng.export_all(&path).await?;
                        Ok((format!("Exported {n} recipe{}", if n == 1 { "" } else { "s" }), Some(path)))
                    });
                },
            ),
            2 => ask(&self.tx, ctx, || recipe_file().pick_file(), |app, _, path| {
                let eng = app.eng.clone();
                app.background(async move {
                    let r = eng.import_file(&path).await?;
                    Ok((format!("Imported: {}", r.summary()), None))
                });
            }),
            3 => ask(
                &self.tx,
                ctx,
                || {
                    let input = recipe_file().set_title("Choose the recipebox.export to process").pick_file()?;
                    let dir = input.parent().map(|p| p.to_path_buf()).unwrap_or_default();
                    let out = recipe_file()
                        .set_title("Save the processed recipes as")
                        .set_directory(&dir)
                        .set_file_name("recipebox.import")
                        .save_file()?;
                    Some((input, out))
                },
                |app, _, (input, out)| {
                    let eng = app.eng.clone();
                    app.background(async move {
                        let msg = eng.process_for_someone(&input, &out).await?;
                        Ok((msg, None))
                    });
                },
            ),
            _ => {}
        }
        if !open {
            self.settings = None;
        }
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            let working = self.eng.working_on.lock().unwrap().clone();
            if let Some(w) = working {
                ui.add(egui::Spinner::new().size(12.0).color(BROWN));
                let more = (self.queue_len - 1).max(0);
                let extra = if more > 0 { format!(" ({more} more waiting)") } else { String::new() };
                ui.label(RichText::new(format!("Processing {w}…{extra}")).size(12.5).color(MUTED));
            } else if self.queue_len > 0 {
                ui.label(RichText::new(format!("{} waiting in the queue", self.queue_len)).size(12.5).color(MUTED));
            } else {
                ui.label(RichText::new(format!("{} recipe{} · {}", self.total_ready, if self.total_ready == 1 { "" } else { "s" }, self.eng.db.kind.name())).size(12.5).color(MUTED));
            }
            ui.label(RichText::new("·").size(12.5).color(MUTED));
            self.ai_status(ui);
            if self.bin_count > 0 {
                ui.label(RichText::new("·").size(12.5).color(MUTED));
                let link = ui.add(egui::Label::new(RichText::new(format!("🗑 Recycle Bin ({})", self.bin_count)).size(12.5).color(BROWN)).sense(Sense::click()));
                if link.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    self.open_bin();
                }
            }
        });
    }
}

impl eframe::App for App {
    /// Carries out a text box's right-click menu choice as if it had been typed.
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        let Some(act) = ctx.data_mut(|d| d.remove_temp::<EditAct>(egui::Id::new(EDIT_ACT))) else { return };
        let ev = match act {
            EditAct::None => return,
            EditAct::Cut => egui::Event::Cut,
            EditAct::Copy => egui::Event::Copy,
            EditAct::Paste => {
                let Ok(mut clip) = arboard::Clipboard::new() else { return };
                let target = ctx.data(|d| d.get_temp::<egui::Id>(egui::Id::new(EDIT_TARGET)));
                // In the New Recipe form's instructions, a picture is a step photo.
                let wants_picture = self.new_recipe.is_some() && target == Some(egui::Id::new(NEW_INSTRUCTIONS));
                let text = clip.get_text().ok().filter(|t| !t.is_empty());
                match (wants_picture, text) {
                    (false, Some(t)) => egui::Event::Paste(t),
                    (_, text) => match clip.get_image().ok().and_then(picture_from_clipboard) {
                        Some(img) if self.new_recipe.is_some() => {
                            self.pending_image = target.map(|t| (t, img));
                            return;
                        }
                        _ => match text {
                            Some(t) => egui::Event::Paste(t),
                            None => return,
                        },
                    },
                }
            }
            EditAct::SelectAll => egui::Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            },
        };
        raw.events.push(ev);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        storage.set_string("view", if self.list_mode { "list".into() } else { "grid".into() });
        storage.set_string("cols", format!("{:.3},{:.3}", self.cols.0, self.cols.1));
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_messages(ctx);
        let gen = self.eng.generation.load(Ordering::SeqCst);
        if gen != self.seen_generation || self.filters_changed {
            self.seen_generation = gen;
            self.filters_changed = false;
            self.refresh();
        }
        if self.paste_text.is_none() && self.settings.is_none() && self.plan_dialog.is_none() {
            self.handle_drops(ctx);
        }

        egui::TopBottomPanel::top("top")
            .show_separator_line(false)
            .frame(Frame::new().fill(Color32::WHITE).inner_margin(Margin::symmetric(18, 10)).stroke(Stroke::new(1.0_f32, LINE)))
            .show(ctx, |ui| self.top_bar(ui));
        egui::TopBottomPanel::bottom("status")
            .show_separator_line(false)
            .frame(Frame::new().fill(Color32::WHITE).inner_margin(Margin::symmetric(18, 5)).stroke(Stroke::new(1.0_f32, LINE)))
            .show(ctx, |ui| self.status_bar(ui));
        let side = egui::SidePanel::left("side")
            .resizable(false)
            .show_separator_line(false)
            .exact_width(200.0)
            .frame(Frame::new().fill(Color32::WHITE).inner_margin(Margin::symmetric(14, 10)))
            .show(ctx, |ui| self.sidebar(ui))
            .response
            .rect;
        ctx.layer_painter(egui::LayerId::new(egui::Order::Middle, egui::Id::new("side-line")))
            .vline(side.right() - 0.5, side.y_range(), Stroke::new(1.0_f32, LINE));
        egui::CentralPanel::default().frame(Frame::new().fill(PAPER).inner_margin(Margin::symmetric(26, 20))).show(ctx, |ui| {
            if self.new_recipe.is_some() {
                self.new_recipe_view(ui);
            } else if self.editing.is_some() {
                self.editor_view(ui);
            } else if self.recipe.is_some() {
                self.recipe_view(ui);
            } else if self.plan.is_some() {
                self.plan_view(ui);
            } else if self.shopping_open {
                self.shopping_view(ui);
            } else {
                self.list_view(ui);
            }
        });

        self.scan_window(ctx);
        self.dialogs(ctx);
        self.lightbox_view(ctx);
        self.crop_view(ctx);
        if ctx.input(|i| i.key_pressed(egui::Key::F1)) {
            self.help = Some(None);
        }
        self.help_window(ctx);

        // A recipe being dragged toward a group: show its name by the pointer.
        if let (Some(id), Some(pos)) = (egui::DragAndDrop::payload::<i64>(ctx), ctx.pointer_latest_pos()) {
            let in_group = self.group.iter().flat_map(|g| &g.recipes);
            if let Some(r) = self.list.iter().chain(in_group).find(|r| r.id == *id) {
                egui::Area::new(egui::Id::new("drag-label")).order(egui::Order::Tooltip).fixed_pos(pos + Vec2::new(14.0, 8.0)).interactable(false).show(ctx, |ui| {
                    Frame::new().fill(BROWN).corner_radius(CornerRadius::same(6)).inner_margin(Margin::symmetric(10, 5)).show(ui, |ui| {
                        let title = RichText::new(&r.title).color(Color32::WHITE).font(bold(13.5));
                        ui.label(if r.stub { title.italics() } else { title });
                    });
                });
                ctx.set_cursor_icon(CursorIcon::Grabbing);
            }
        }
        // The same for a shopping item being dragged onto another.
        if let (Some(d), Some(pos)) = (egui::DragAndDrop::payload::<ShopDrag>(ctx), ctx.pointer_latest_pos()) {
            if let Some(it) = self.shop.iter().find(|it| it.id == d.0) {
                egui::Area::new(egui::Id::new("shop-drag-label")).order(egui::Order::Tooltip).fixed_pos(pos + Vec2::new(14.0, 8.0)).interactable(false).show(ctx, |ui| {
                    Frame::new().fill(BROWN).corner_radius(CornerRadius::same(6)).inner_margin(Margin::symmetric(10, 5)).show(ui, |ui| {
                        ui.label(RichText::new(&it.name).color(Color32::WHITE).font(bold(13.5)));
                    });
                });
                ctx.set_cursor_icon(CursorIcon::Grabbing);
            }
        }

        // Drag-over highlight for the whole window.
        if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            let screen = ctx.screen_rect();
            let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("drop")));
            p.rect(screen.shrink(4.0), CornerRadius::same(10), BROWN.gamma_multiply(0.10), Stroke::new(3.0_f32, BROWN), egui::StrokeKind::Inside);
            let msg = if self.recipe.is_some() { "Drop to add (pictures can become photos of this recipe)" } else { "Drop to add recipes" };
            p.text(screen.center(), Align2::CENTER_CENTER, msg, bold(24.0), BROWN);
        }

        // Toast
        if let Some((msg, at, err)) = self.toast.clone() {
            let age = at.elapsed().as_secs_f32();
            let life = if err { 7.0 } else { 3.5 };
            if age > life {
                self.toast = None;
            } else {
                egui::Area::new(egui::Id::new("toast")).anchor(Align2::CENTER_BOTTOM, [0.0, -40.0]).order(egui::Order::Tooltip).show(ctx, |ui| {
                    Frame::new()
                        .fill(if err { ERR } else { INK })
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(16, 10))
                        .show(ui, |ui| {
                            ui.set_max_width(560.0);
                            ui.label(RichText::new(msg).color(Color32::WHITE).size(14.0));
                        });
                });
                ctx.request_repaint_after(Duration::from_millis(250));
            }
        }
        self.undo_notice(ctx);
    }
}

// ---------- helpers ----------

/// A recipe as it should be shown in `system` (None = as written).
fn converted(r: &Recipe, system: Option<System>) -> Recipe {
    let Some(sys) = system else { return r.clone() };
    let mut out = r.clone();
    out.draft.ingredients = units::convert_ingredients(&r.draft.ingredients, sys);
    out.draft.instructions = units::convert_text(&r.draft.instructions, sys);
    out.draft.notes = units::convert_text(&r.draft.notes, sys);
    for f in &mut out.draft.facts {
        f.value = units::convert_text(&f.value, sys);
    }
    out
}

fn list_as_text(plan: &str, rows: &[units::ShoppingRow]) -> String {
    let mut s = format!("Ingredients: {plan}\n\n");
    for r in rows {
        if r.total.is_empty() {
            s.push_str(&format!("{}  ({})\n", r.name, r.recipes));
        } else {
            s.push_str(&format!("{}: {}  ({})\n", r.name, r.total, r.recipes));
        }
    }
    s
}

fn setup_style(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert("liberation".into(), Arc::new(egui::FontData::from_static(include_bytes!("../assets/fonts/LiberationSans-Regular.ttf"))));
    fonts.font_data.insert("liberation-bold".into(), Arc::new(egui::FontData::from_static(include_bytes!("../assets/fonts/LiberationSans-Bold.ttf"))));
    let prop = fonts.families.get_mut(&FontFamily::Proportional).unwrap();
    prop.insert(0, "liberation".into());
    let fallback = prop.clone();
    let mut b = vec!["liberation-bold".to_string()];
    b.extend(fallback);
    fonts.families.insert(FontFamily::Name("bold".into()), b);
    ctx.set_fonts(fonts);

    let mut v = egui::Visuals::light();
    v.panel_fill = PAPER;
    v.window_fill = Color32::WHITE;
    v.extreme_bg_color = Color32::WHITE;
    v.override_text_color = Some(INK);
    v.selection.bg_fill = Color32::from_rgb(243, 230, 216);
    v.selection.stroke = Stroke::new(1.0_f32, BROWN);
    v.hyperlink_color = BROWN;
    v.widgets.inactive.weak_bg_fill = Color32::WHITE;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, LINE);
    v.widgets.hovered.weak_bg_fill = Color32::WHITE;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, BROWN);
    v.widgets.active.weak_bg_fill = CREAM;
    v.window_stroke = Stroke::new(1.0_f32, LINE);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, LINE);
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = Vec2::new(8.0, 6.0);
        s.spacing.button_padding = Vec2::new(10.0, 5.0);
        s.spacing.interact_size.y = 26.0;
        for (_, f) in s.text_styles.iter_mut() {
            f.size += 1.5;
        }
    });
}

fn facet_row(ui: &mut egui::Ui, name: &str, n: i64, selected: bool) -> bool {
    facet_row_resp(ui, name, n, selected).clicked()
}

fn facet_row_resp(ui: &mut egui::Ui, name: &str, n: i64, selected: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 26.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let p = ui.painter();
    if selected {
        p.rect_filled(rect, CornerRadius::same(6), Color32::from_rgb(243, 230, 216));
    } else if resp.hovered() {
        p.rect_filled(rect, CornerRadius::same(6), PAPER);
    }
    let font = if selected { bold(14.0) } else { FontId::proportional(14.0) };
    p.text(rect.left_center() + Vec2::new(8.0, 0.0), Align2::LEFT_CENTER, name, font, if selected { BROWN } else { INK });
    p.text(rect.right_center() - Vec2::new(8.0, 0.0), Align2::RIGHT_CENTER, n.to_string(), FontId::proportional(12.0), MUTED);
    resp
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(14.0);
    ui.label(RichText::new(title).font(bold(20.0)).color(BROWN));
    ui.add_space(4.0);
}

/// Ingredient lines; right-click one to put it on the shopping list
/// (returns the line that was picked).
fn ingredient_group(ui: &mut egui::Ui, name: &str, items: &[String], on_list: &[crate::db::ShopItem]) -> Option<String> {
    if !name.is_empty() {
        ui.label(RichText::new(name).font(bold(15.0)).color(INK));
    }
    let mut picked = None;
    for it in items {
        let row = ui.horizontal_top(|ui| {
            ui.label(RichText::new("•").color(BROWN).size(15.0));
            // Wrap long lines; not selectable, so right-click reaches the row.
            ui.add(egui::Label::new(rich_job(it, 15.0, ui.available_width())).wrap().selectable(false));
        });
        let resp = row.response.interact(Sense::click());
        if let Some(ing) = units::parse(it).filter(|i| !i.name.is_empty()) {
            resp.context_menu(|ui| {
                let label = if on_list.iter().any(|i| i.is(&ing.key, &ing.name)) { "Add another to the shopping list" } else { "Add to the shopping list" };
                if ui.button(label).clicked() {
                    picked = Some(it.clone());
                    ui.close_menu();
                }
            });
        }
    }
    ui.add_space(4.0);
    picked
}

fn banner(ui: &mut egui::Ui, fill: Color32, stroke: Color32, add: impl FnOnce(&mut egui::Ui)) {
    Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, stroke.gamma_multiply(0.5)))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(add);
        });
}

fn field<R>(ui: &mut egui::Ui, label: &str, hint: Option<&str>, add: impl FnOnce(&mut egui::Ui) -> R) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label.to_uppercase()).font(bold(11.5)).color(MUTED));
        if let Some(h) = hint {
            ui.label(RichText::new(h).size(12.0).color(MUTED));
        }
    });
    add(ui);
    ui.add_space(12.0);
}

/// Text box with a ▾ menu of existing values.
fn suggest_edit(ui: &mut egui::Ui, value: &mut String, options: &[String]) -> egui::Response {
    ui.horizontal(|ui| {
        let r = edit_menu(ui.add(egui::TextEdit::singleline(value).desired_width(ui.available_width() - 40.0)));
        if !options.is_empty() {
            ui.menu_button("▼", |ui| {
                for o in options {
                    if ui.button(o).clicked() {
                        *value = o.clone();
                        ui.close_menu();
                    }
                }
            });
        }
        r
    })
    .inner
}

fn model_combo(ui: &mut egui::Ui, id: &str, value: &mut String, options: &[String]) -> bool {
    let shown = if value.is_empty() { "(none installed)".to_string() } else { value.clone() };
    let mut changed = false;
    egui::ComboBox::from_id_salt(id).selected_text(shown).width(280.0).show_ui(ui, |ui| {
        for o in options {
            changed |= ui.selectable_value(value, o.clone(), o).changed();
        }
    });
    changed
}

fn modal(ctx: &egui::Context, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    // Dim the window behind the dialog.
    let screen = ctx.screen_rect();
    ctx.layer_painter(egui::LayerId::new(egui::Order::Middle, egui::Id::new("dim")))
        .rect_filled(screen, CornerRadius::ZERO, Color32::from_black_alpha(60));
    egui::Window::new(title).collapsible(false).resizable(false).order(egui::Order::Foreground).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
        ui.set_max_width(540.0);
        add(ui);
    });
}

/// "**Lead-in.** rest" with the bold part in the bold font, wrapped to width.
fn rich_job(text: &str, size: f32, width: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = width;
    for (i, part) in text.split("**").enumerate() {
        if part.is_empty() {
            continue;
        }
        let font = if i % 2 == 1 { bold(size) } else { FontId::proportional(size) };
        job.append(part, 0.0, TextFormat { font_id: font, color: INK, line_height: Some(size * 1.45), ..Default::default() });
    }
    job
}

fn strip_number(line: &str) -> String {
    let t = line.trim_start();
    let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0 {
        let rest = &t[digits..];
        if let Some(r) = rest.strip_prefix('.').or_else(|| rest.strip_prefix(')')) {
            return r.trim_start().to_string();
        }
    }
    t.to_string()
}

/// UV rectangle that crops an image to fill `target` (like CSS object-fit: cover).
fn cover_uv(img: Vec2, target: Vec2) -> egui::Rect {
    let ia = img.x / img.y.max(1.0);
    let ta = target.x / target.y.max(1.0);
    if ia > ta {
        let w = ta / ia;
        egui::Rect::from_min_max(egui::pos2((1.0 - w) / 2.0, 0.0), egui::pos2((1.0 + w) / 2.0, 1.0))
    } else {
        let h = ia / ta;
        egui::Rect::from_min_max(egui::pos2(0.0, (1.0 - h) / 2.0), egui::pos2(1.0, (1.0 + h) / 2.0))
    }
}

fn draw_spinner(p: &egui::Painter, center: egui::Pos2, r: f32, time: f64) {
    let start = time as f32 * 4.0;
    let pts: Vec<egui::Pos2> = (0..=24)
        .map(|i| {
            let a = start + i as f32 / 24.0 * std::f32::consts::PI * 1.5;
            center + r * Vec2::new(a.cos(), a.sin())
        })
        .collect();
    p.add(egui::Shape::line(pts, Stroke::new(2.5_f32, BROWN)));
}

fn decode(bytes: &[u8], max: u32) -> Option<egui::ColorImage> {
    let img = image25::load_from_memory(bytes).ok()?;
    let img = if img.width() > max || img.height() > max { img.thumbnail(max, max) } else { img };
    let rgba = img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Some(egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
}

pub fn safe_filename(s: &str) -> String {
    let f: String = s.chars().map(|c| if c.is_alphanumeric() || c == ' ' || c == '-' || c == '\'' { c } else { ' ' }).collect();
    let f = f.split_whitespace().collect::<Vec<_>>().join(" ").replace('\'', "");
    if f.is_empty() { "Recipe".into() } else { f }
}

fn mask_password(url: &str) -> String {
    match (url.find("://"), url.rfind('@')) {
        (Some(a), Some(at)) if at > a => {
            let creds = &url[a + 3..at];
            match creds.find(':') {
                Some(c) => format!("{}{}:••••{}", &url[..a + 3], &creds[..c], &url[at..]),
                None => url.to_string(),
            }
        }
        _ => url.to_string(),
    }
}

pub fn open_path(p: &std::path::Path) {
    let _ = if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(p).spawn()
    } else if cfg!(target_os = "windows") {
        // explorer opens files with their usual program, without a console window flashing up.
        std::process::Command::new("explorer").arg(p).spawn()
    } else {
        std::process::Command::new("xdg-open").arg(p).spawn()
    };
}

/// Show a file in Finder or File Explorer (or the folder holding it elsewhere).
fn reveal(p: &std::path::Path) {
    if cfg!(target_os = "macos") {
        let _ = std::process::Command::new("open").arg("-R").arg(p).spawn();
    } else if cfg!(target_os = "windows") {
        let _ = std::process::Command::new("explorer").arg(format!("/select,{}", p.display())).spawn();
    } else if let Some(dir) = p.parent() {
        open_path(dir);
    }
}

/// Start a fresh copy and close this one (used after switching databases).
fn restart(ctx: &egui::Context) {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).env("RECIPEBOX_RESTART", "1").spawn();
    }
    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
}

const STANDARD_CATEGORIES: &[&str] = &[
    "Appetizers", "Bars", "Beverages", "Breads", "Breakfast", "Cakes", "Candy", "Casseroles", "Cookies", "Desserts",
    "Main Dishes", "Pasta", "Pies & Tarts", "Preserves", "Salads", "Sauces & Condiments", "Side Dishes", "Snacks",
    "Soups & Stews", "Vegetables",
];

/// A small link-style menu for picking a value. Returns Some(Some(v)) for a pick,
/// Some(None) for "Other…" (open the editor), None if nothing was chosen.
fn pick_menu(ui: &mut egui::Ui, current: &str, choices: &[String], allow_none: bool) -> Option<Option<String>> {
    let shown = if current.is_empty() { "none".to_string() } else { current.to_string() };
    let mut out = None;
    ui.menu_button(RichText::new(format!("{shown} ▼")).size(12.5).color(BROWN), |ui| {
        egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
            if allow_none && ui.selectable_label(current.is_empty(), "None").clicked() {
                out = Some(Some(String::new()));
                ui.close_menu();
            }
            for c in choices {
                if ui.selectable_label(c == current, c).clicked() {
                    out = Some(Some(c.clone()));
                    ui.close_menu();
                }
            }
            ui.separator();
            if ui.button("Other…").clicked() {
                out = Some(None);
                ui.close_menu();
            }
        });
    });
    out
}

/// A recipe's title for a list: a stub's is in italics.
fn title_job(title: &str, stub: bool, size: f32, width: f32) -> LayoutJob {
    let mut job = LayoutJob::single_section(title.to_string(), TextFormat { font_id: bold(size), color: INK, italics: stub, ..Default::default() });
    job.wrap.max_width = width;
    job
}

/// The "Recipe Stub" checkbox in New Recipe and Edit.
fn stub_checkbox(ui: &mut egui::Ui, on: &mut bool) {
    ui.horizontal(|ui| {
        text_checkbox(ui, on, "Recipe Stub");
        ui.label(RichText::new("incomplete on purpose: one you know by heart, here to put in groups").size(12.0).color(MUTED));
    });
    ui.add_space(12.0);
}

/// Width of the Export column left of the list, and how much of it is in the
/// page's margin.
const CHECK_STRIP: f32 = 58.0;
const CHECK_MARGIN: f32 = 24.0;

/// Space for a list row: where its checkbox goes, and the row itself.
fn row_rects(ui: &mut egui::Ui, w: f32, h: f32) -> (egui::Rect, egui::Rect) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(w + CHECK_STRIP, h), Sense::hover());
    let x = r.min.x + CHECK_STRIP;
    (egui::Rect::from_min_max(r.min, egui::pos2(x, r.max.y)), egui::Rect::from_min_max(egui::pos2(x, r.min.y), r.max))
}

/// A checkbox in the middle of `strip`. It's drawn in a layout of its own, so
/// it can't push the rows around.
fn strip_checkbox(ui: &mut egui::Ui, strip: egui::Rect, on: &mut bool) -> egui::Response {
    let side = (CHECK_STRIP - ui.spacing().icon_width) / 2.0;
    let area = egui::Rect::from_min_max(egui::pos2(strip.min.x + side, strip.min.y), strip.max);
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(area).id_salt(("strip", strip.min.y as i32)).layout(Layout::left_to_right(Align::Center)));
    plain_checkbox(&mut c, on, false)
}

/// A checkbox without text that stands out on white and on paper.
/// `some` shows a dash: some of the things it stands for are checked.
fn plain_checkbox(c: &mut egui::Ui, on: &mut bool, some: bool) -> egui::Response {
    checkbox_colors(c);
    c.add(egui::Checkbox::without_text(on).indeterminate(some))
}

/// The same look, with a label.
fn text_checkbox(ui: &mut egui::Ui, on: &mut bool, label: &str) -> egui::Response {
    ui.scope(|ui| {
        checkbox_colors(ui);
        ui.checkbox(on, RichText::new(label).color(INK))
    })
    .inner
}

fn checkbox_colors(c: &mut egui::Ui) {
    let w = &mut c.visuals_mut().widgets;
    for (v, line) in [(&mut w.inactive, MUTED), (&mut w.hovered, BROWN), (&mut w.active, BROWN)] {
        v.bg_fill = Color32::WHITE;
        v.bg_stroke = Stroke::new(1.0_f32, line);
        v.fg_stroke = Stroke::new(2.0_f32, BROWN);
    }
}

/// List view column widths (title, category) as fractions of the width.
const DEFAULT_COLS: (f32, f32) = (0.30, 0.17);

/// Photos in viewing order: ordinary ones (main photo first), then step photos by step.
fn photo_order(r: &Recipe) -> Vec<crate::model::Photo> {
    let mut v: Vec<crate::model::Photo> = r.photos.iter().filter(|p| p.step == 0).cloned().collect();
    let mut steps: Vec<crate::model::Photo> = r.photos.iter().filter(|p| p.step > 0).cloned().collect();
    steps.sort_by_key(|p| (p.step, p.id));
    v.extend(steps);
    v
}

/// The user guide, shown by Help. Also in the repository as docs/USER_GUIDE.md.
const USER_GUIDE: &str = include_str!("../docs/USER_GUIDE.md");

/// Draws the small subset of Markdown the user guide uses: #, ## and ###
/// headings, "- " and "1. " lists, paragraphs, **bold**, `code` and
/// [links](url). `target` names a ## section to scroll to (then cleared).
fn markdown(ui: &mut egui::Ui, md: &str, target: &mut Option<String>) {
    for line in md.lines() {
        let l = line.trim_end();
        if l.is_empty() {
            ui.add_space(6.0);
        } else if let Some(t) = l.strip_prefix("# ") {
            ui.label(RichText::new(t).font(bold(22.0)).color(INK));
            ui.add_space(4.0);
        } else if let Some(t) = l.strip_prefix("## ") {
            ui.add_space(10.0);
            let r = ui.label(RichText::new(t).font(bold(18.0)).color(BROWN));
            if target.as_deref() == Some(t) {
                r.scroll_to_me(Some(Align::TOP));
                *target = None;
            }
        } else if let Some(t) = l.strip_prefix("### ") {
            ui.add_space(4.0);
            ui.label(RichText::new(t).font(bold(15.0)).color(INK));
        } else if let Some(t) = l.strip_prefix("- ") {
            ui.horizontal_top(|ui| {
                ui.add_sized([18.0, 18.0], egui::Label::new(RichText::new("•").color(BROWN)));
                ui.vertical(|ui| inline(ui, t));
            });
        } else if let Some((n, t)) = l.split_once(". ").filter(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())) {
            ui.horizontal_top(|ui| {
                ui.add_sized([18.0, 18.0], egui::Label::new(RichText::new(format!("{n}.")).color(BROWN)));
                ui.vertical(|ui| inline(ui, t));
            });
        } else {
            inline(ui, l);
        }
    }
}

/// One line of text with **bold**, `code` and [links](url), wrapping as needed.
fn inline(ui: &mut egui::Ui, text: &str) {
    let pattern = regex::Regex::new(r"\[([^\]]+)\]\(([^)]+)\)|\*\*([^*]+)\*\*|`([^`]+)`").unwrap();
    let plain = egui::TextFormat { font_id: egui::FontId::proportional(14.0), color: INK, ..Default::default() };
    let strong = egui::TextFormat { font_id: bold(14.0), color: INK, ..Default::default() };
    let code = egui::TextFormat { font_id: egui::FontId::monospace(13.0), color: INK, ..Default::default() };
    if !text.contains("](") {
        // One block of text: wraps like a paragraph should.
        let mut job = egui::text::LayoutJob::default();
        let mut last = 0;
        for c in pattern.captures_iter(text) {
            let m = c.get(0).unwrap();
            job.append(&text[last..m.start()], 0.0, plain.clone());
            if let Some(b) = c.get(3) {
                job.append(b.as_str(), 0.0, strong.clone());
            } else if let Some(k) = c.get(4) {
                job.append(k.as_str(), 0.0, code.clone());
            }
            last = m.end();
        }
        job.append(&text[last..], 0.0, plain);
        ui.add(egui::Label::new(job).wrap());
        return;
    }
    // A line with links: word by word, so the links can be clicked.
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let words = |ui: &mut egui::Ui, s: &str, f: &egui::TextFormat| {
            for w in s.split_whitespace() {
                ui.label(RichText::new(w).font(f.font_id.clone()).color(f.color));
            }
        };
        let mut last = 0;
        for c in pattern.captures_iter(text) {
            let m = c.get(0).unwrap();
            words(ui, &text[last..m.start()], &plain);
            if let (Some(t), Some(url)) = (c.get(1), c.get(2)) {
                ui.hyperlink_to(RichText::new(t.as_str()).size(14.0).color(BROWN).underline(), url.as_str());
            } else if let Some(b) = c.get(3) {
                words(ui, b.as_str(), &strong);
            } else if let Some(k) = c.get(4) {
                words(ui, k.as_str(), &code);
            }
            last = m.end();
        }
        words(ui, &text[last..], &plain);
    });
}

/// A password or key box with an eye button that shows what's typed.
fn secret_field(ui: &mut egui::Ui, text: &mut String, show: &mut bool, hint: &str, width: f32) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        edit_menu(ui.add(egui::TextEdit::singleline(text).password(!*show).hint_text(hint).desired_width(width - 32.0)));
        let (icon, tip) = if *show { ("🙈", "Hide") } else { ("👁", "Show") };
        if ui.add(egui::Button::new(icon).frame(false).min_size(egui::vec2(28.0, 0.0))).on_hover_text(tip).clicked() {
            *show = !*show;
        }
    });
}

// ---------- New Recipe form ----------

const NEW_INSTRUCTIONS: &str = "rb-new-instructions";

/// A photo for the New Recipe form: stored as JPEG, shown as a thumbnail.
struct NewPhoto {
    jpg: Vec<u8>,
    thumb: egui::TextureHandle,
}

impl NewPhoto {
    fn from_image(ctx: &egui::Context, img: image25::DynamicImage) -> anyhow::Result<Self> {
        let t = img.thumbnail(240, 240).to_rgba8();
        let thumb = ctx.load_texture(
            "new-photo",
            egui::ColorImage::from_rgba_unmultiplied([t.width() as usize, t.height() as usize], t.as_raw()),
            egui::TextureOptions::LINEAR,
        );
        Ok(Self { jpg: crate::engine::normalize_image(img)?, thumb })
    }

    fn from_file(ctx: &egui::Context, path: &std::path::Path) -> anyhow::Result<Self> {
        let bytes = std::fs::read(path)?;
        let img = image25::load_from_memory(&bytes).map_err(|_| anyhow::anyhow!("{} isn't a picture Recipe Box can read", path.file_name().unwrap_or_default().to_string_lossy()))?;
        Self::from_image(ctx, img)
    }
}

/// What's typed into the New Recipe form.
struct NewRecipe {
    title: String,
    /// Free text for the tan box; the AI sorts it out.
    details: String,
    ingredients: String,
    instructions: String,
    notes: String,
    photos: Vec<NewPhoto>,
    /// Step photos, by the number in their "[Photo n]" marker.
    step_photos: Vec<(u32, NewPhoto)>,
    next_photo: u32,
    /// Put the cursor in the title when the form opens.
    focus_title: bool,
    stub: bool,
    /// Titles already in the box, to warn about a duplicate while typing, and
    /// which generation of the data they're from.
    known: Vec<String>,
    known_at: Option<u64>,
    /// Where the instructions box is, so a photo dropped on it becomes a step photo.
    instructions_rect: egui::Rect,
}

impl Default for NewRecipe {
    fn default() -> Self {
        Self {
            title: String::new(),
            details: String::new(),
            ingredients: String::new(),
            instructions: String::new(),
            notes: String::new(),
            photos: vec![],
            step_photos: vec![],
            next_photo: 1,
            focus_title: true,
            stub: false,
            known: vec![],
            known_at: None,
            instructions_rect: egui::Rect::NOTHING,
        }
    }
}

impl NewRecipe {
    /// Add a step photo with its marker at the instructions' text cursor
    /// (or at the end), on a line of its own.
    fn add_step_photo(&mut self, ctx: &egui::Context, photo: NewPhoto) {
        let n = self.next_photo;
        self.next_photo += 1;
        self.step_photos.push((n, photo));
        let id = egui::Id::new(NEW_INSTRUCTIONS);
        let text = &mut self.instructions;
        let chars = text.chars().count();
        let mut state = egui::TextEdit::load_state(ctx, id);
        let at = state.as_ref().and_then(|s| s.cursor.char_range()).map(|r| r.primary.index.min(chars)).unwrap_or(chars);
        let byte = text.char_indices().nth(at).map(|(b, _)| b).unwrap_or(text.len());
        let before_nl = byte == 0 || text[..byte].ends_with('\n');
        let after_nl = byte == text.len() || text[byte..].starts_with('\n');
        let ins = format!(
            "{}{}{}",
            if before_nl { "" } else { "\n" },
            crate::manual::marker(n),
            if after_nl && byte != text.len() { "" } else { "\n" }
        );
        text.insert_str(byte, &ins);
        if let Some(st) = state.as_mut() {
            let c = egui::text::CCursor::new(at + ins.chars().count());
            st.cursor.set_char_range(Some(egui::text::CCursorRange::one(c)));
            st.clone().store(ctx, id);
        }
    }

    /// Take a step photo out, with its marker.
    fn remove_step_photo(&mut self, n: u32) {
        self.step_photos.retain(|(m, _)| *m != n);
        let mark = crate::manual::marker(n);
        self.instructions = self.instructions.replace(&format!("{mark}\n"), "").replace(&mark, "");
    }
}

/// Example text in an empty box: pale, so it can't be mistaken for an entry.
fn hint(s: &str) -> RichText {
    RichText::new(s).color(Color32::from_rgb(190, 182, 172))
}

/// A clipboard picture as an image.
fn picture_from_clipboard(img: arboard::ImageData) -> Option<image25::DynamicImage> {
    image25::RgbaImage::from_raw(img.width as u32, img.height as u32, img.bytes.into_owned()).map(image25::DynamicImage::ImageRgba8)
}

/// A clipboard picture, if there is one.
fn clipboard_picture() -> Option<image25::DynamicImage> {
    arboard::Clipboard::new().ok()?.get_image().ok().and_then(picture_from_clipboard)
}

/// A row of photo thumbnails, each with a × to remove it. Returns which to remove.
fn photo_strip<'a>(ui: &mut egui::Ui, photos: impl Iterator<Item = (Option<String>, &'a NewPhoto)>) -> Option<usize> {
    let mut remove = None;
    ui.horizontal_wrapped(|ui| {
        for (i, (label, p)) in photos.enumerate() {
            ui.vertical(|ui| {
                ui.add(egui::Image::from_texture(&p.thumb).max_height(96.0).max_width(140.0).corner_radius(6));
                ui.horizontal(|ui| {
                    if let Some(l) = label {
                        ui.label(RichText::new(l).size(12.0).color(MUTED));
                    }
                    if ui.small_button("×").on_hover_text("Remove this photo").clicked() {
                        remove = Some(i);
                    }
                });
            });
            ui.add_space(6.0);
        }
    });
    remove
}

impl App {
    fn drop_on_new_recipe(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        let pos = ctx.input(|i| i.pointer.hover_pos());
        let mut failed = None;
        for p in paths {
            match NewPhoto::from_file(ctx, &p) {
                Ok(photo) => {
                    let f = self.new_recipe.as_mut().unwrap();
                    if pos.is_some_and(|pos| f.instructions_rect.contains(pos)) {
                        f.add_step_photo(ctx, photo);
                    } else {
                        f.photos.push(photo);
                    }
                }
                Err(e) => failed = Some(e.to_string()),
            }
        }
        if let Some(e) = failed {
            self.toast(e, true);
        }
    }

    fn new_recipe_view(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        // A picture pasted with right-click → Paste.
        if let Some((target, img)) = self.pending_image.take() {
            match NewPhoto::from_image(&ctx, img) {
                Ok(p) => {
                    let f = self.new_recipe.as_mut().unwrap();
                    if target == egui::Id::new(NEW_INSTRUCTIONS) {
                        f.add_step_photo(&ctx, p);
                    } else {
                        f.photos.push(p);
                    }
                }
                Err(e) => self.toast(e.to_string(), true),
            }
        }

        let mut save = false;
        let mut cancel = false;
        ui.horizontal(|ui| {
            cancel = ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape));
            ui.label(RichText::new("New Recipe").font(bold(17.0)).color(INK));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                save = ui.add(egui::Button::new(RichText::new("Save").color(Color32::WHITE)).fill(BROWN)).clicked();
            });
        });
        ui.add_space(10.0);

        let mut toast: Option<String> = None;
        let now = self.eng.generation.load(Ordering::SeqCst);
        if self.new_recipe.as_ref().unwrap().known_at != Some(now) {
            let eng = self.eng.clone();
            let titles = self.block(async move { eng.db.titles().await }).unwrap_or_default();
            let f = self.new_recipe.as_mut().unwrap();
            f.known = titles;
            f.known_at = Some(now);
        }
        let f = self.new_recipe.as_mut().unwrap();
        egui::ScrollArea::vertical().id_salt("new-recipe").auto_shrink([false; 2]).show(ui, |ui| {
            let width = ui.available_width().min(860.0);
            let margin = ((ui.available_width() - width) / 2.0).max(0.0);
            ui.horizontal(|ui| {
                ui.add_space(margin);
                ui.vertical(|ui| {
                    ui.set_width(width);
                    Frame::new().fill(Color32::WHITE).stroke(Stroke::new(1.0_f32, LINE)).corner_radius(CornerRadius::same(10)).inner_margin(Margin::same(28)).show(ui, |ui| {
                        let fw = width - 56.0;
                        let mono = FontId::monospace(13.5);
                        field(ui, "Title", None, |ui| {
                            let r = edit_menu(ui.add(egui::TextEdit::singleline(&mut f.title).desired_width(fw).font(bold(16.0)).hint_text(hint("Grandma's apple pie"))));
                            if std::mem::take(&mut f.focus_title) {
                                r.request_focus();
                            }
                            if let Some(t) = f.known.iter().find(|t| crate::engine::titles_match(t, &f.title)) {
                                ui.label(RichText::new(format!("This might be a duplicate: you already have \u{201c}{t}\u{201d}.")).size(13.5).color(WARN));
                            }
                        });
                        stub_checkbox(ui, &mut f.stub);

                        field(ui, "Details", Some("for the tan box under the title; write it any way you like"), |ui| {
                            edit_menu(ui.add(
                                egui::TextEdit::multiline(&mut f.details)
                                    .desired_width(fw)
                                    .desired_rows(3)
                                    .hint_text(hint("Oven temperature, times, how much it makes… or leave it empty and the AI will look in the recipe")),
                            ));
                        });

                        field(ui, "Photos", Some("the first one is the main photo; drop pictures here too"), |ui| {
                            if let Some(i) = photo_strip(ui, f.photos.iter().map(|p| (None, p))) {
                                f.photos.remove(i);
                            }
                            ui.horizontal(|ui| {
                                if ui.button("+ Add Photos…").clicked() {
                                    ask(&self.tx, &ctx, pick_pictures, |app, ctx, files| {
                                        for p in files {
                                            let Some(f) = app.new_recipe.as_mut() else { return };
                                            match NewPhoto::from_file(ctx, &p) {
                                                Ok(ph) => f.photos.push(ph),
                                                Err(e) => app.toast(e.to_string(), true),
                                            }
                                        }
                                    });
                                }
                                if ui.button("Paste Photo").on_hover_text("Add the picture you copied").clicked() {
                                    match clipboard_picture().map(|img| NewPhoto::from_image(&ctx, img)) {
                                        Some(Ok(p)) => f.photos.push(p),
                                        Some(Err(e)) => toast = Some(e.to_string()),
                                        None => toast = Some("There's no picture on the clipboard.".into()),
                                    }
                                }
                            });
                        });

                        field(ui, "Ingredients", Some("one per line; a line starting with # is a group heading, like # Frosting"), |ui| {
                            edit_menu(ui.add(egui::TextEdit::multiline(&mut f.ingredients).desired_width(fw).desired_rows(10).font(mono.clone())));
                        });

                        field(ui, "Instructions", Some("one step per line; numbers are added for you"), |ui| {
                            let r = edit_menu(ui.add(
                                egui::TextEdit::multiline(&mut f.instructions)
                                    .id(egui::Id::new(NEW_INSTRUCTIONS))
                                    .desired_width(fw)
                                    .desired_rows(10)
                                    .font(mono.clone()),
                            ));
                            f.instructions_rect = r.rect;
                            ui.label(
                                RichText::new("Step photos: put the cursor after a step, then add a photo. A [Photo 1] marker shows where it goes. Right-click → Paste or drop a picture on the box works too.")
                                    .size(12.0)
                                    .color(MUTED),
                            );
                            let steps: Vec<(Option<String>, &NewPhoto)> = f.step_photos.iter().map(|(n, p)| (Some(format!("Photo {n}")), p)).collect();
                            let remove = photo_strip(ui, steps.into_iter()).map(|i| f.step_photos[i].0);
                            if let Some(n) = remove {
                                f.remove_step_photo(n);
                            }
                            ui.horizontal(|ui| {
                                if ui.button("+ Step Photo…").clicked() {
                                    ask(&self.tx, &ctx, pick_pictures, |app, ctx, files| {
                                        for p in files {
                                            let Some(f) = app.new_recipe.as_mut() else { return };
                                            match NewPhoto::from_file(ctx, &p) {
                                                Ok(ph) => f.add_step_photo(ctx, ph),
                                                Err(e) => app.toast(e.to_string(), true),
                                            }
                                        }
                                    });
                                }
                                if ui.button("Paste Step Photo").on_hover_text("Add the picture you copied, at the cursor").clicked() {
                                    match clipboard_picture().map(|img| NewPhoto::from_image(&ctx, img)) {
                                        Some(Ok(p)) => f.add_step_photo(&ctx, p),
                                        Some(Err(e)) => toast = Some(e.to_string()),
                                        None => toast = Some("There's no picture on the clipboard.".into()),
                                    }
                                }
                            });
                        });

                        field(ui, "Notes", None, |ui| {
                            edit_menu(ui.add(egui::TextEdit::multiline(&mut f.notes).desired_width(fw).desired_rows(4).font(mono.clone())));
                        });
                    });
                    ui.add_space(30.0);
                });
            });
        });
        if let Some(t) = toast {
            self.toast(t, true);
        }

        if cancel {
            self.new_recipe = None;
            return;
        }
        if !save {
            return;
        }
        let f = self.new_recipe.as_ref().unwrap();
        if f.title.trim().is_empty() {
            self.toast("Give the recipe a title first.", true);
            return;
        }
        let (instructions, places) = crate::manual::instructions(&f.instructions);
        let mut step_photos = Vec::new();
        let mut placed = std::collections::HashSet::new();
        for (n, step) in places {
            if let Some((_, p)) = f.step_photos.iter().find(|(m, _)| *m == n) {
                if placed.insert(n) {
                    step_photos.push((step, p.jpg.clone()));
                }
            }
        }
        // A step photo whose marker was deleted is kept as an ordinary photo.
        let mut photos: Vec<Vec<u8>> = f.photos.iter().map(|p| p.jpg.clone()).collect();
        photos.extend(f.step_photos.iter().filter(|(n, _)| !placed.contains(n)).map(|(_, p)| p.jpg.clone()));
        let draft = crate::model::Draft {
            title: f.title.trim().to_string(),
            facts: crate::manual::facts(&f.details),
            ingredients: crate::manual::ingredients(&f.ingredients),
            instructions,
            notes: f.notes.trim().to_string(),
            ..Default::default()
        };
        let eng = self.eng.clone();
        let stub = f.stub;
        match self.block(async move { eng.add_manual(draft, stub, photos, step_photos).await }) {
            Ok(id) => {
                self.new_recipe = None;
                self.open(id);
                self.toast(if stub { "Recipe stub saved" } else { "Recipe saved" }, false);
            }
            Err(e) => self.toast(format!("Couldn't save: {e}"), true),
        }
    }
}

/// "Deleted today · 30 days left" for the recycle bin.
fn bin_age(deleted_at: &str) -> String {
    let Ok(t) = chrono::NaiveDateTime::parse_from_str(deleted_at, "%Y-%m-%d %H:%M:%S") else { return String::new() };
    let days = (chrono::Local::now().naive_local() - t).num_days().max(0);
    let when = match days {
        0 => "Deleted today".to_string(),
        1 => "Deleted yesterday".to_string(),
        d => format!("Deleted {d} days ago"),
    };
    let left = (30 - days).max(0);
    format!("{when} \u{b7} {left} day{} left", if left == 1 { "" } else { "s" })
}

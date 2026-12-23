//! The Scan window (Actions, if it's switched on in Settings): scan as many
//! pages as the recipe has, then Add Recipe. Book spreads are recognized,
//! paired and flattened by themselves. Closing the window keeps the pages
//! until Recipe Box quits, so there's nothing to confirm.

use eframe::egui::{self, Color32, RichText, Vec2};
use image25::RgbImage;
use std::sync::{Arc, Mutex};

use crate::engine::Engine;
use crate::scanner::{self, Caps, Opts, Scanner};

enum Msg {
    Found(Vec<Scanner>),
    Ready(Caps),
    /// A page, and which one it replaces (for Redo).
    Page(Page, Option<u64>),
    Failed(String),
}

#[derive(PartialEq, Clone, Copy)]
enum Busy {
    No,
    Finding,
    Scanning,
}

struct Page {
    id: u64,
    img: Arc<RgbImage>,
    dpi: f32,
    small: egui::ColorImage,
    tex: Option<egui::TextureHandle>,
}

impl Page {
    fn new(img: RgbImage, dpi: f32) -> Page {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let k = 320.0 / img.width().max(img.height()) as f32;
        let t = image25::imageops::thumbnail(&img, (img.width() as f32 * k) as u32, (img.height() as f32 * k) as u32);
        let small = egui::ColorImage::from_rgb([t.width() as usize, t.height() as usize], t.as_raw());
        Page { id: NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst), img: Arc::new(img), dpi, small, tex: None }
    }
}

/// What the window wants done.
pub enum Outcome {
    Nothing,
    Close,
    /// These pages are one recipe (or several; the AI will tell).
    Add(Vec<Arc<RgbImage>>, f32),
}

pub struct ScanWindow {
    list: Vec<Scanner>,
    pick: usize,
    caps: Option<Caps>,
    busy: Busy,
    error: Option<String>,
    pages: Vec<Page>,
    address: String,
    inbox: Arc<Mutex<Vec<Msg>>>,
}

const WARN: Color32 = Color32::from_rgb(170, 60, 30);

impl ScanWindow {
    pub fn new(eng: &Arc<Engine>) -> Self {
        let mut w = Self {
            list: vec![],
            pick: 0,
            caps: None,
            busy: Busy::No,
            error: None,
            pages: vec![],
            address: eng.cfg().scanner_address,
            inbox: Default::default(),
        };
        w.find(eng);
        w
    }

    /// Opened again: look again if there was no scanner last time.
    pub fn reopened(&mut self, eng: &Arc<Engine>) {
        if self.caps.is_none() && self.busy == Busy::No {
            self.find(eng);
        }
    }

    /// Pages that couldn't be added after all.
    pub fn put_back(&mut self, pages: Vec<Arc<RgbImage>>, dpi: f32) {
        self.pages.splice(0..0, pages.iter().map(|p| Page::new((**p).clone(), dpi)));
    }

    fn send(eng: &Engine, inbox: &Mutex<Vec<Msg>>, m: Msg) {
        inbox.lock().unwrap().push(m);
        eng.changed();
    }

    fn find(&mut self, eng: &Arc<Engine>) {
        self.busy = Busy::Finding;
        self.error = None;
        self.caps = None;
        let (e, inbox, typed) = (eng.clone(), self.inbox.clone(), self.address.trim().to_string());
        eng.rt.spawn(async move {
            let list = if typed.is_empty() {
                tokio::task::spawn_blocking(scanner::find).await.map_err(|e| e.to_string()).and_then(|r| r.map_err(|e| format!("{e:#}")))
            } else {
                Ok(vec![Scanner { name: typed.clone(), url: scanner::address(&typed) }])
            };
            let m = match list {
                Ok(l) if l.is_empty() => Msg::Failed("No scanner found that Recipe Box can use. You can still scan with its own software and drop the files in.".into()),
                Ok(l) => Msg::Found(l),
                Err(x) => Msg::Failed(x),
            };
            Self::send(&e, &inbox, m);
        });
    }

    /// Ask the chosen scanner what it can do.
    fn check(&mut self, eng: &Arc<Engine>) {
        self.busy = Busy::Finding;
        self.error = None;
        self.caps = None;
        let (e, inbox, url) = (eng.clone(), self.inbox.clone(), self.list[self.pick].url.clone());
        eng.rt.spawn(async move {
            let m = match scanner::caps(&url).await {
                Ok(c) => Msg::Ready(c),
                Err(x) => Msg::Failed(format!("{x:#}")),
            };
            Self::send(&e, &inbox, m);
        });
    }

    fn scan(&mut self, eng: &Arc<Engine>, instead_of: Option<u64>) {
        let (Some(caps), Some(s)) = (self.caps.clone(), self.list.get(self.pick)) else { return };
        self.busy = Busy::Scanning;
        self.error = None;
        let o = Opts { dpi: 300, color: true, a4: eng.cfg().scan_a4 };
        let (e, inbox, url) = (eng.clone(), self.inbox.clone(), s.url.clone());
        eng.rt.spawn(async move {
            let got = match scanner::scan_page(&url, &caps, &o).await {
                Ok(jpg) => tokio::task::spawn_blocking(move || {
                    let dpi = flatterscan::stored_dpi(&jpg);
                    let img = image25::load_from_memory(&jpg).map_err(|_| anyhow::anyhow!("The scanner sent something that isn't a picture."))?.to_rgb8();
                    let img = flatterscan::upright(&img, dpi);
                    Ok(Page::new(img, dpi.unwrap_or(300.0)))
                })
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Couldn't read the scanned page."))),
                Err(x) => Err(x),
            };
            let m = match got {
                Ok(p) => Msg::Page(p, instead_of),
                Err(x) => Msg::Failed(format!("{x:#}")),
            };
            Self::send(&e, &inbox, m);
        });
    }

    fn take(&mut self, eng: &Arc<Engine>) {
        let got = std::mem::take(&mut *self.inbox.lock().unwrap());
        for m in got {
            self.busy = Busy::No;
            match m {
                Msg::Found(l) => {
                    self.list = l;
                    self.pick = 0;
                    self.check(eng);
                }
                Msg::Ready(c) => self.caps = Some(c),
                Msg::Page(p, instead_of) => match instead_of.and_then(|old| self.pages.iter().position(|x| x.id == old)) {
                    Some(i) => self.pages[i] = p,
                    None => self.pages.push(p),
                },
                Msg::Failed(e) => self.error = Some(e),
            }
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, eng: &Arc<Engine>) -> Outcome {
        self.take(eng);
        let mut open = true;
        let mut out = Outcome::Nothing;
        let ready = self.caps.is_some() && self.busy == Busy::No;
        let still = self.busy != Busy::Scanning;
        let (mut scan, mut retry, mut redo, mut delete, mut switch, mut turn) = (false, false, None, None, None, None);
        let brown = Color32::from_rgb(138, 75, 42);
        egui::Window::new("Scan").open(&mut open).collapsible(false).resizable(false).default_pos(ctx.screen_rect().center()).pivot(egui::Align2::CENTER_CENTER).show(ctx, |ui| {
            ui.set_width(640.0);
            ui.horizontal(|ui| match (&self.caps, self.busy) {
                (_, Busy::Finding) => {
                    ui.spinner();
                    ui.label("Looking for the scanner…");
                }
                (Some(c), _) if self.list.len() < 2 => {
                    ui.label(&c.name);
                }
                _ if self.list.len() > 1 => {
                    egui::ComboBox::from_id_salt("scanner").selected_text(&self.list[self.pick].name).width(300.0).show_ui(ui, |ui| {
                        for (i, s) in self.list.iter().enumerate() {
                            if ui.selectable_label(i == self.pick, &s.name).clicked() && i != self.pick {
                                switch = Some(i);
                            }
                        }
                    });
                }
                _ => {}
            });
            if let Some(e) = &self.error {
                ui.add(egui::Label::new(RichText::new(e).color(WARN)).wrap());
            }
            if self.caps.is_none() && self.busy == Busy::No {
                ui.horizontal(|ui| {
                    ui.label("Scanner's address, if you know it:");
                    ui.add(egui::TextEdit::singleline(&mut self.address).hint_text(RichText::new("like 192.168.0.52").color(Color32::from_rgb(150, 142, 135))).desired_width(170.0));
                    retry = ui.button("Look Again").clicked();
                });
            }
            ui.separator();
            egui::ScrollArea::vertical().max_height((ctx.screen_rect().height() - 330.0).max(210.0)).show(ui, |ui| {
                ui.set_min_height(210.0);
                ui.set_width(ui.available_width());
                if self.pages.is_empty() && self.caps.is_none() {
                    return;
                }
                if self.pages.is_empty() && still {
                    ui.add_space(62.0);
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("Put the page face down on the glass, then click Scan.").size(16.0));
                        ui.add_space(6.0);
                        ui.label("For an open book: scan it, turn the book around, and scan it again.");
                    });
                    return;
                }
                ui.horizontal_wrapped(|ui| {
                    for i in 0..self.pages.len() {
                        ui.allocate_ui(Vec2::new(200.0, 205.0), |ui| {
                            ui.vertical(|ui| {
                                ui.set_width(200.0);
                                let p = &mut self.pages[i];
                                let small = &p.small;
                                let tex = p.tex.get_or_insert_with(|| ui.ctx().load_texture(format!("scan-{}", p.id), small.clone(), egui::TextureOptions::LINEAR));
                                let s = tex.size_vec2();
                                ui.allocate_ui_with_layout(Vec2::splat(160.0), egui::Layout::centered_and_justified(egui::Direction::TopDown), |ui| {
                                    ui.add(egui::Image::new(&*tex).fit_to_exact_size(s * (160.0 / s.max_elem())));
                                });
                                ui.horizontal(|ui| {
                                    ui.label(format!("{}", i + 1));
                                    if ui.add_enabled(still, egui::Button::new("Turn").small()).on_hover_text("Turn it to the right").clicked() {
                                        turn = Some(i);
                                    }
                                    if ui.add_enabled(ready, egui::Button::new("Redo").small()).on_hover_text("Scan this one again").clicked() {
                                        redo = Some(p.id);
                                    }
                                    if ui.add_enabled(still, egui::Button::new("×").small()).on_hover_text("Delete this one").clicked() {
                                        delete = Some(i);
                                    }
                                });
                            });
                        });
                    }
                    if !still {
                        ui.allocate_ui(Vec2::new(200.0, 205.0), |ui| {
                            ui.vertical_centered(|ui| {
                                ui.add_space(65.0);
                                ui.spinner();
                                ui.label("Scanning…");
                            });
                        });
                    }
                });
            });
            ui.separator();
            ui.horizontal(|ui| {
                let label = if self.pages.is_empty() { "Scan" } else { "Scan Another" };
                scan = ui.add_enabled(ready, egui::Button::new(label).min_size(Vec2::new(110.0, 28.0))).clicked();
                let mut a4 = eng.cfg().scan_a4;
                let before = a4;
                egui::ComboBox::from_id_salt("paper").selected_text(if a4 { "A4" } else { "Letter" }).width(70.0).show_ui(ui, |ui| {
                    ui.selectable_value(&mut a4, false, "Letter");
                    ui.selectable_value(&mut a4, true, "A4");
                });
                if a4 != before {
                    let _ = eng.set_scan(|c| c.scan_a4 = a4);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let add = egui::Button::new(RichText::new("Add Recipe").color(Color32::WHITE)).fill(brown).min_size(Vec2::new(110.0, 28.0));
                    if ui.add_enabled(!self.pages.is_empty() && still, add).on_hover_text("Everything scanned here goes in together").clicked() {
                        let dpi = self.pages[0].dpi;
                        out = Outcome::Add(self.pages.drain(..).map(|p| p.img).collect(), dpi);
                    }
                });
            });
        });
        if let Some(i) = switch {
            self.pick = i;
            self.check(eng);
        }
        if retry {
            let a = self.address.trim().to_string();
            let _ = eng.set_scan(|c| c.scanner_address = a);
            self.find(eng);
        }
        if scan {
            self.scan(eng, None);
        }
        if redo.is_some() {
            self.scan(eng, redo);
        }
        if let Some(i) = delete {
            self.pages.remove(i);
        }
        if let Some(i) = turn {
            let p = &self.pages[i];
            self.pages[i] = Page::new(image25::imageops::rotate90(&*p.img), p.dpi);
        }
        if !open && matches!(out, Outcome::Nothing) {
            out = Outcome::Close;
        }
        out
    }
}

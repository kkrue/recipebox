// On Windows, open as a normal app without a console window.
#![cfg_attr(windows, windows_subsystem = "windows")]
//! Recipe Box: a recipe document manager for Mac and Windows.
//! Drop in a PDF/Word/text/photo or a web address; it becomes a standard
//! recipe card, tagged and searchable, exportable as PDF.

mod ai;
mod clipboard;
mod cloud;
mod config;
mod db;
mod dialogs;
mod engine;
mod extract;
mod gui;
mod manual;
mod model;
mod pdf;
mod photos;
mod print;
mod update;
mod scan_window;
mod scanner;
mod secrets;
mod spreads;
mod startup;
mod transfer;
mod units;
mod web;
#[cfg(any(windows, test))]
mod wia;

use eframe::egui;
use std::fs::File;

fn main() {
    update::clean_up();
    // recipebox --update: look for a newer version and install it (no questions).
    if std::env::args().nth(1).as_deref() == Some("--update") {
        let rt = tokio::runtime::Runtime::new().expect("runtime");
        let code = rt.block_on(async {
            match update::check().await {
                Ok(None) => { println!("Recipe Box {} is up to date.", update::VERSION); 0 }
                Ok(Some(rel)) => match update::install(&rel).await {
                    Ok(()) => { println!("Updated to {}.", rel.version); 0 }
                    Err(e) => { eprintln!("Couldn't update: {e:#}"); 1 }
                },
                Err(e) => { eprintln!("Couldn't check for updates: {e:#}"); 1 }
            }
        });
        std::process::exit(code);
    }
    // Troubleshooting: `recipebox --extract FILE...` prints the text read from each file.
    let args: Vec<String> = std::env::args().collect();
    // recipebox --scan-photos PAGE.jpg OUTDIR: find the photos on a scanned page
    // and save each crop plus a labeled copy of the page (no database, no AI).
    if args.get(1).map(String::as_str) == Some("--scan-photos") {
        let (Some(file), Some(out)) = (args.get(2), args.get(3)) else {
            eprintln!("usage: recipebox --scan-photos PAGE.jpg OUTDIR");
            std::process::exit(2);
        };
        let page = image25::open(file).unwrap_or_else(|e| { eprintln!("{e}"); std::process::exit(1) });
        let found = photos::find(&page);
        let _ = std::fs::create_dir_all(out);
        for (i, r) in found.iter().enumerate() {
            println!("photo {}: x={} y={} {}x{}", i + 1, r.x, r.y, r.w, r.h);
            let _ = photos::crop(&page, *r).to_rgb8().save(format!("{out}/photo-{}.jpg", i + 1));
        }
        for (i, r) in found.iter().enumerate() {
            if let Some(b) = photos::text_band(&page, *r, &found, false) {
                let _ = photos::crop(&page, b).to_rgb8().save(format!("{out}/below-{}.jpg", i + 1));
            }
        }
        println!("{} photo(s) found", found.len());
        return;
    }
    if args.get(1).map(String::as_str) == Some("--check-keychain") {
        println!("{}", secrets::self_test());
        return;
    }
    // Which scanners are on the network, and what they can do. Doesn't scan.
    if args.get(1).map(String::as_str) == Some("--find-scanner") {
        let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
        match rt.block_on(scanner::all("")) {
            Ok(l) if l.is_empty() => println!("no scanner found"),
            Ok(l) => l.iter().for_each(|s| println!("{} at {}: {:?}", s.name, s.url, rt.block_on(scanner::caps(&s.url)))),
            Err(e) => println!("ERROR: {e:#}"),
        }
        return;
    }
    if args.get(1).map(String::as_str) == Some("--extract") {
        for path in &args[2..] {
            println!("===== {path}");
            match std::fs::read(path).map_err(anyhow::Error::from).and_then(|b| extract::extract(path, &b)) {
                Ok(extract::Extracted::Text(t)) => println!("{t}"),
                Ok(extract::Extracted::Image { .. }) => println!("(image: needs the vision model)"),
                Err(e) => println!("ERROR: {e}"),
            }
        }
        return;
    }

    // Command line, for scripting (and testing):
    //   recipebox --export FILE        write all recipes to a recipe file
    //   recipebox --import FILE        merge a recipe file
    //   recipebox --process IN OUT     import IN, run it through the AI, write OUT
    //   recipebox --backup FILE        save everything in the database
    //   recipebox --restore FILE       replace everything with a backup
    if matches!(args.get(1).map(String::as_str), Some("--export" | "--import" | "--process" | "--check-duplicate" | "--add" | "--pdf" | "--backup" | "--restore")) {
        std::process::exit(match cli(&args) {
            Ok(msg) => {
                println!("{msg}");
                0
            }
            Err(e) => {
                eprintln!("error: {e:#}");
                1
            }
        });
    }

    // Only one copy at a time.
    let lock_path = config::data_dir().join("recipebox.lock");
    let lock = File::options().create(true).truncate(false).write(true).open(&lock_path);
    // After "Switch database" the old copy is still closing; wait for it.
    let tries = if std::env::var_os("RECIPEBOX_RESTART").is_some() { 50 } else { 1 };
    let mut held = None;
    if let Ok(f) = lock {
        for _ in 0..tries {
            if f.try_lock().is_ok() {
                held = Some(f);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }
    let Some(_lock) = held else {
        fatal("Recipe Box is already running.");
        return;
    };

    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().worker_threads(4).build().expect("tokio runtime");
    let cfg = config::Config::load();
    // Brings the database up to date first, if it needs it (startup.rs).
    let db = match rt.block_on(db::Db::connect_asking(&cfg.database_url, &confirm)) {
        Ok(db) => db,
        Err(e) if e.is::<startup::TooOld>() => {
            too_old(&rt, &e.to_string());
            return;
        }
        Err(e) => {
            fatal(&format!(
                "Couldn't open the recipe database.\n\n{e:#}\n\nDatabase: {}\nSettings folder: {}",
                cfg.database_url,
                config::data_dir().display()
            ));
            return;
        }
    };
    let eng = engine::Engine::new(db, cfg, rt.handle().clone());
    rt.block_on(eng.empty_old_deleted());
    eng.start_worker();
    eng.start_ai_monitor();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Recipe Box")
            .with_app_id("recipebox")
            .with_inner_size([1240.0, 840.0])
            .with_min_inner_size([860.0, 560.0])
            .with_drag_and_drop(true)
            .with_icon(std::sync::Arc::new(app_icon())),
        persist_window: true,
        ..Default::default()
    };
    if let Err(e) = eframe::run_native("Recipe Box", options, Box::new(move |cc| Ok(Box::new(gui::App::new(cc, eng))))) {
        fatal(&format!("Recipe Box couldn't open its window: {e}"));
    }
    drop(rt);
}

fn cli(args: &[String]) -> anyhow::Result<String> {
    use anyhow::{anyhow, Context};
    let arg = |n: usize| args.get(n).map(std::path::PathBuf::from).ok_or_else(|| anyhow!("missing file name"));
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let cfg = config::Config::load();
    // These two work even if the database can't be upgraded, or used.
    if args[1] == "--backup" || args[1] == "--restore" {
        let file = arg(2)?;
        return rt.block_on(async {
            let db = db::Db::open(&cfg.database_url).await.context("opening the database")?;
            if args[1] == "--backup" {
                startup::back_up_now(&db, &file).await?;
                return Ok(format!("saved {}", file.display()));
            }
            let was = startup::restore(&db, &file, startup::STEPS, &startup::backup_dir()).await?;
            Ok(format!("restored {}\nwhat was there before is in {}", file.display(), was.display()))
        });
    }
    let db = rt.block_on(db::Db::connect(&cfg.database_url)).context("opening the database")?;
    let eng = engine::Engine::new(db, cfg, rt.handle().clone());
    rt.block_on(async {
        match args[1].as_str() {
            "--export" => {
                let n = eng.export_all(&arg(2)?).await?;
                Ok(format!("exported {n} recipes"))
            }
            "--import" => Ok(eng.import_file(&arg(2)?).await?.summary()),
            // recipebox --add FILE FILE...: import several as the window would (book scans
            // are paired), separate any with several recipes, and report.
            "--add" if args.len() > 3 => {
                eng.refresh_ai_status().await;
                eng.start_worker();
                let paths = args[2..].iter().map(std::path::PathBuf::from).collect();
                for item in tokio::task::spawn_blocking(move || spreads::sort(paths)).await? {
                    match item {
                        engine::Incoming::File(p) => { println!("file: {}", p.display()); eng.add_file(&p).await?; }
                        engine::Incoming::Spread { name, pdf } => { println!("spread: {name}"); eng.add_spread(&name, &pdf).await?; }
                        _ => {}
                    }
                }
                loop {
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                    if eng.db.queue_count().await? > 0 {
                        continue;
                    }
                    let asks = std::mem::take(&mut *eng.several.lock().unwrap());
                    if asks.is_empty() {
                        break;
                    }
                    for s in asks {
                        println!("several: {}", s.recipes.iter().map(|d| d.title.as_str()).collect::<Vec<_>>().join(" | "));
                        let all: Vec<usize> = (0..s.recipes.len()).collect();
                        eng.separate(&s, &all).await?;
                    }
                }
                let mut out = String::new();
                for id in eng.db.all_ids().await? {
                    let Some(r) = eng.db.get(id).await? else { continue };
                    out += &format!("\n== {} [{}] {} {}\n{}\n", r.draft.title, r.status, r.parsed_by, r.error, r.draft.ingredients);
                    for (i, s) in ai::steps(&r.draft.instructions).iter().enumerate() {
                        let n = r.photos.iter().filter(|p| p.step == i as i64 + 1).count();
                        out += &format!("{}. {}{}\n", i + 1, s.chars().take(70).collect::<String>(), if n > 0 { format!("   <- {n} photo") } else { String::new() });
                    }
                    out += &format!("{} photo(s) not tied to a step, main photo: {}\n", r.photos.iter().filter(|p| p.step == 0).count(), r.photos.iter().any(|p| p.is_cover));
                }
                Ok(out)
            }
            // recipebox --add FILE: import one file, wait for it, report (handy for testing).
            "--add" => {
                eng.refresh_ai_status().await;
                eng.start_worker();
                let what = arg(2)?;
                let s = what.to_string_lossy().to_string();
                let id = if s.starts_with("http://") || s.starts_with("https://") { eng.add_url(&s).await? } else { eng.add_file(&what).await? };
                loop {
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                    let r = eng.db.get(id).await?.ok_or_else(|| anyhow!("recipe vanished"))?;
                    if r.status == "ready" || r.status == "failed" {
                        let mut out = format!("{} [{}] {}\n", r.draft.title, r.status, r.parsed_by);
                        if !r.error.is_empty() {
                            out += &format!("note: {}\n", r.error);
                        }
                        let steps = ai::steps(&r.draft.instructions);
                        for (i, s) in steps.iter().enumerate() {
                            let ph: Vec<String> = r.photos.iter().filter(|p| p.step == i as i64 + 1).map(|p| format!("photo #{}", p.id)).collect();
                            out += &format!("{}. {}{}\n", i + 1, s.chars().take(60).collect::<String>(), if ph.is_empty() { String::new() } else { format!("   <- {}", ph.join(", ")) });
                        }
                        let loose = r.photos.iter().filter(|p| p.step == 0).count();
                        out += &format!("{loose} photo(s) not tied to a step");
                        return Ok(out);
                    }
                }
            }
            // recipebox --pdf RECIPE_ID OUT.pdf: export one recipe with its photos.
            "--pdf" => {
                let id: i64 = args.get(2).and_then(|v| v.parse().ok()).ok_or_else(|| anyhow!("usage: --pdf RECIPE_ID OUT.pdf"))?;
                let r = eng.db.get(id).await?.ok_or_else(|| anyhow!("no recipe {id}"))?;
                let cover = eng.db.cover_photo(id).await?;
                let steps = eng.db.step_photos(id).await?;
                let bytes = pdf::render(&r, cover, steps)?;
                std::fs::write(arg(3)?, &bytes)?;
                Ok(format!("wrote {} bytes", bytes.len()))
            }
            "--check-duplicate" => Ok(match eng.suspect_duplicate(&engine::Incoming::File(arg(2)?)).await? {
                Some(t) => format!("looks like \u{201c}{t}\u{201d}"),
                None => "no duplicate found".into(),
            }),
            _ => {
                eng.refresh_ai_status().await;
                eng.start_worker();
                let msg = eng.process_for_someone(&arg(2)?, &arg(3)?).await?;
                println!("{msg}");
                while eng.batch_active() {
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                }
                let notes = std::mem::take(&mut *eng.notices.lock().unwrap());
                Ok(notes.into_iter().map(|n| n.0).collect::<Vec<_>>().join("\n"))
            }
        }
    })
}

/// The Recipe Box logo as the window/Dock icon (instead of egui's default "e").
fn app_icon() -> egui::IconData {
    let img = image25::load_from_memory(include_bytes!("../packaging/icon-1024.png"))
        .map(|i| i.resize(512, 512, image25::imageops::FilterType::Lanczos3).to_rgba8());
    match img {
        Ok(i) => egui::IconData { width: i.width(), height: i.height(), rgba: i.into_raw() },
        Err(_) => egui::IconData::default(),
    }
}

/// A yes-or-no question before the window is open.
fn confirm(question: &str) -> bool {
    eprintln!("{question}");
    let answer = rfd::MessageDialog::new()
        .set_title("Recipe Box")
        .set_description(question)
        .set_level(rfd::MessageLevel::Warning)
        .set_buttons(rfd::MessageButtons::YesNo)
        .show();
    answer == rfd::MessageDialogResult::Yes
}

/// The database was upgraded by a newer Recipe Box: offer to update this one,
/// since it can't open its window to do that.
fn too_old(rt: &tokio::runtime::Runtime, msg: &str) {
    let newer = if update::enabled() { rt.block_on(update::check()).ok().flatten() } else { None };
    let Some(rel) = newer else { return fatal(msg) };
    if !confirm(&format!("{msg}\n\nUpdate to version {} now?", rel.version)) {
        return;
    }
    match rt.block_on(update::install(&rel)) {
        Ok(()) => {
            if let Ok(exe) = std::env::current_exe() {
                let _ = std::process::Command::new(exe).env("RECIPEBOX_RESTART", "1").spawn();
            }
        }
        Err(e) => fatal(&format!("Couldn't update: {e:#}")),
    }
}

fn fatal(msg: &str) {
    eprintln!("{msg}");
    let _ = rfd::MessageDialog::new()
        .set_title("Recipe Box")
        .set_description(msg)
        .set_level(rfd::MessageLevel::Error)
        .show();
}

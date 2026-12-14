//! PDF export in the same layout as the sample card: centered title,
//! one-line description, a facts bar, ingredients (groups side by side),
//! numbered instructions and notes. The source is never printed.

use anyhow::{anyhow, Result};
use genpdf::elements::{Break, FrameCellDecorator, Image, LinearLayout, OrderedList, Paragraph, TableLayout, UnorderedList};
use genpdf::fonts::{FontData, FontFamily};
use genpdf::style::{Color, Style};
use genpdf::{Alignment, Element, Margins, PaperSize, SimplePageDecorator};

use crate::model::Recipe;

const BROWN: Color = Color::Rgb(138, 75, 42);
const GRAY: Color = Color::Rgb(110, 110, 110);
const INK: Color = Color::Rgb(34, 34, 34);

fn fonts() -> Result<FontFamily<FontData>> {
    let f = |b: &'static [u8]| FontData::new(b.to_vec(), None).map_err(|e| anyhow!("font: {e}"));
    Ok(FontFamily {
        regular: f(include_bytes!("../assets/fonts/LiberationSans-Regular.ttf"))?,
        bold: f(include_bytes!("../assets/fonts/LiberationSans-Bold.ttf"))?,
        italic: f(include_bytes!("../assets/fonts/LiberationSans-Italic.ttf"))?,
        bold_italic: f(include_bytes!("../assets/fonts/LiberationSans-BoldItalic.ttf"))?,
    })
}

/// "**Lead-in.** rest" -> paragraph with the bold part.
fn rich(text: &str, base: Style) -> Paragraph {
    let mut p = Paragraph::default();
    for (i, part) in text.split("**").enumerate() {
        if part.is_empty() { continue; }
        let st = if i % 2 == 1 { base.bold() } else { base };
        p.push_styled(part.to_string(), st);
    }
    p
}

pub struct Group {
    pub name: String,
    pub items: Vec<String>,
}

pub fn groups(md: &str) -> Vec<Group> {
    let mut out = vec![Group { name: String::new(), items: vec![] }];
    for line in md.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(h) = line.strip_prefix('#') {
            out.push(Group { name: h.trim_start_matches('#').trim().to_string(), items: vec![] });
        } else {
            let item = line.trim_start_matches(['-', '*', '•']).trim();
            out.last_mut().unwrap().items.push(item.to_string());
        }
    }
    out.retain(|g| !g.items.is_empty() || !g.name.is_empty());
    out
}

fn group_block(g: &Group, size: u8) -> LinearLayout {
    let mut col = LinearLayout::vertical();
    if !g.name.is_empty() {
        col.push(Paragraph::new(g.name.clone()).styled(Style::new().bold().with_font_size(size + 1).with_color(INK)));
    }
    let mut list = UnorderedList::with_bullet("•");
    for it in &g.items {
        list.push(rich(it, Style::new().with_font_size(size)));
    }
    col.push(list);
    col
}

fn heading(text: &str) -> impl Element {
    Paragraph::new(text.to_string())
        .styled(Style::new().bold().with_font_size(15).with_color(BROWN))
        .padded(Margins::trbl(4, 0, 1, 0))
}

/// `steps` are step photos: (step number, JPEG), printed under their steps.
pub fn render(r: &Recipe, cover: Option<Vec<u8>>, steps: Vec<(i64, Vec<u8>)>) -> Result<Vec<u8>> {
    let mut doc = genpdf::Document::new(fonts()?);
    doc.set_title(r.draft.title.clone());
    doc.set_paper_size(PaperSize::Letter);
    doc.set_font_size(10);
    doc.set_line_spacing(1.25);
    let mut deco = SimplePageDecorator::new();
    deco.set_margins(Margins::trbl(16, 20, 14, 20));
    let footer = r.draft.title.to_uppercase();
    deco.set_header(move |page| {
        let text = if page > 1 { footer.clone() } else { String::new() };
        Paragraph::new(text).aligned(Alignment::Center).styled(Style::new().with_font_size(7).with_color(GRAY))
    });
    doc.set_page_decorator(deco);

    // Title + description
    doc.push(Paragraph::new(r.draft.title.clone()).aligned(Alignment::Center).styled(Style::new().bold().with_font_size(24).with_color(INK)));
    if !r.draft.description.is_empty() {
        doc.push(Paragraph::new(r.draft.description.clone()).aligned(Alignment::Center).styled(Style::new().with_font_size(9).with_color(GRAY)));
    }
    doc.push(Break::new(0.8));

    // Cover photo
    if let Some(bytes) = cover {
        if let Some(img) = pdf_image(&bytes) {
            doc.push(img);
            doc.push(Break::new(0.8));
        }
    }

    // Facts bar
    if !r.draft.facts.is_empty() {
        let facts: Vec<_> = r.draft.facts.iter().take(5).collect();
        let mut t = TableLayout::new(vec![1; facts.len()]);
        t.set_cell_decorator(FrameCellDecorator::new(true, true, false));
        let mut row = t.row();
        for f in &facts {
            let mut cell = LinearLayout::vertical();
            cell.push(Paragraph::new(f.label.to_uppercase()).aligned(Alignment::Center).styled(Style::new().with_font_size(7).with_color(GRAY)));
            cell.push(Paragraph::new(f.value.clone()).aligned(Alignment::Center).styled(Style::new().with_font_size(9)));
            row.push_element(cell.padded(Margins::trbl(2, 2, 2, 2)));
        }
        row.push().map_err(|e| anyhow!("{e}"))?;
        doc.push(t.padded(Margins::trbl(0, 12, 0, 12)));
    }

    // Ingredients
    let gs = groups(&r.draft.ingredients);
    if !gs.is_empty() {
        doc.push(heading("Ingredients"));
        let named = gs.iter().filter(|g| !g.name.is_empty()).count();
        let total_items: usize = gs.iter().map(|g| g.items.len()).sum();
        if named >= 2 {
            // Groups side by side, two per row, like the sample card.
            let mut t = TableLayout::new(vec![1, 1]);
            t.set_cell_decorator(FrameCellDecorator::new(true, true, false));
            for pair in gs.chunks(2) {
                let mut row = t.row();
                for g in pair { row.push_element(group_block(g, 9).padded(Margins::trbl(2, 3, 2, 3))); }
                if pair.len() == 1 { row.push_element(Paragraph::new("")); }
                row.push().map_err(|e| anyhow!("{e}"))?;
            }
            doc.push(t);
        } else if gs.len() == 1 && total_items > 10 {
            // One long list: split into two columns.
            let g = &gs[0];
            let half = g.items.len().div_ceil(2);
            let left = Group { name: g.name.clone(), items: g.items[..half].to_vec() };
            let right = Group { name: String::new(), items: g.items[half..].to_vec() };
            let mut t = TableLayout::new(vec![1, 1]);
            t.row().element(group_block(&left, 9)).element(group_block(&right, 9)).push().map_err(|e| anyhow!("{e}"))?;
            doc.push(t);
        } else {
            for g in &gs { doc.push(group_block(g, 9)); }
        }
    }

    // Instructions
    if !r.draft.instructions.trim().is_empty() {
        doc.push(heading("Instructions"));
        let num = regex::Regex::new(r"^\d+[\.\)]\s*").unwrap();
        let mut list = OrderedList::new();
        let mut count = 0usize;
        let mut empty = true;
        for line in r.draft.instructions.lines().map(str::trim).filter(|l| !l.is_empty()) {
            if let Some(h) = line.strip_prefix('#') {
                if !empty { doc.push(std::mem::replace(&mut list, OrderedList::with_start(count + 1))); empty = true; }
                doc.push(Paragraph::new(h.trim_start_matches('#').trim().to_string()).styled(Style::new().bold().with_font_size(10)));
            } else {
                count += 1;
                empty = false;
                let text = rich(&num.replace(line, ""), Style::new().with_font_size(9));
                let mine: Vec<&Vec<u8>> = steps.iter().filter(|(n, _)| *n == count as i64).map(|(_, b)| b).collect();
                if mine.is_empty() {
                    list.push(text.padded(Margins::trbl(0, 0, 1, 0)));
                } else {
                    // The step's text with its photos underneath.
                    let mut item = genpdf::elements::LinearLayout::vertical();
                    item.push(text);
                    for b in mine {
                        if let Some(img) = sized_image(b, 2.6, 2.0, Alignment::Left) {
                            item.push(img.padded(Margins::trbl(1.5, 0, 0, 0)));
                        }
                    }
                    list.push(item.padded(Margins::trbl(0, 0, 2, 0)));
                }
            }
        }
        if !empty { doc.push(list); }
    }

    if !r.draft.notes.trim().is_empty() {
        doc.push(heading("Notes"));
        for para in r.draft.notes.split("\n\n") {
            doc.push(rich(para.trim(), Style::new().with_font_size(9)).padded(Margins::trbl(0, 0, 1, 0)));
        }
    }

    let mut out = Vec::new();
    doc.render(&mut out).map_err(|e| anyhow!("PDF render failed: {e}"))?;
    Ok(shrink(out))
}

/// genpdf writes photos as raw pixels and fonts uncompressed, which makes a
/// one-page card several MB. Re-encode photos as JPEG and deflate the rest.
fn shrink(pdf: Vec<u8>) -> Vec<u8> {
    let mut doc = match lopdf::Document::load_mem(&pdf) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("PDF shrink skipped: {e}");
            return pdf;
        }
    };
    for obj in doc.objects.values_mut() {
        let lopdf::Object::Stream(st) = obj else { continue };
        let is_img = st.dict.get(b"Subtype").and_then(|o| o.as_name_str()).ok() == Some("Image");
        if !is_img { continue; }
        // Raw pixels, or pixels squeezed with Flate (which barely shrinks photos).
        let raw = match st.dict.get(b"Filter").and_then(|o| o.as_name_str()) {
            Err(_) => st.content.clone(),
            Ok("FlateDecode") => {
                use std::io::Read;
                let mut out = Vec::new();
                if flate2::read::ZlibDecoder::new(&st.content[..]).read_to_end(&mut out).is_err() {
                    continue;
                }
                out
            }
            Ok(_) => continue, // already JPEG
        };
        let (Ok(w), Ok(h)) = (st.dict.get(b"Width").and_then(|o| o.as_i64()), st.dict.get(b"Height").and_then(|o| o.as_i64())) else { continue };
        if raw.len() as i64 != w * h * 3 { continue; }
        let Some(rgb) = image::RgbImage::from_raw(w as u32, h as u32, raw) else { continue };
        let mut jpg = Vec::new();
        if image::DynamicImage::ImageRgb8(rgb).write_to(&mut jpg, image::ImageOutputFormat::Jpeg(85)).is_ok() {
            st.dict.set("Filter", "DCTDecode");
            st.dict.set("Length", jpg.len() as i64);
            st.content = jpg;
            st.allows_compression = false;
        }
    }
    doc.compress();
    let mut out = Vec::new();
    match doc.save_to(&mut out) {
        Ok(()) => out,
        Err(e) => {
            eprintln!("PDF shrink: couldn't save: {e}");
            pdf
        }
    }
}

/// Photo, sized to fit about 4.5" x 3" and centered.
fn pdf_image(bytes: &[u8]) -> Option<Image> {
    sized_image(bytes, 4.5, 2.8, Alignment::Center)
}

/// Photo fitted into `max_w` x `max_h` inches.
fn sized_image(bytes: &[u8], max_w: f64, max_h: f64, align: Alignment) -> Option<Image> {
    let img = image::load_from_memory(bytes).ok()?.to_rgb8();
    let (w, h) = img.dimensions();
    // Downscale first: ~200 dpi at print size is plenty.
    let (mw, mh) = ((max_w * 200.0) as u32, (max_h * 200.0) as u32);
    let img = if w > mw || h > mh {
        let k = (mw as f64 / w as f64).min(mh as f64 / h as f64);
        image::imageops::thumbnail(&img, ((w as f64 * k) as u32).max(1), ((h as f64 * k) as u32).max(1))
    } else {
        img
    };
    let (w, h) = img.dimensions();
    let dpi = (w as f64 / max_w).max(h as f64 / max_h).max(72.0);
    let dynimg = image::DynamicImage::ImageRgb8(img);
    Image::from_dynamic_image(dynimg).ok().map(|i| i.with_dpi(dpi).with_alignment(align))
}

/// A group's ingredient list: ingredient, recipes (quantities), total.
pub fn render_list(plan: &str, recipes: &[String], rows: &[crate::units::ShoppingRow]) -> Result<Vec<u8>> {
    let mut doc = genpdf::Document::new(fonts()?);
    doc.set_title(format!("{plan} ingredients"));
    doc.set_paper_size(PaperSize::Letter);
    doc.set_font_size(10);
    doc.set_line_spacing(1.25);
    let mut deco = SimplePageDecorator::new();
    deco.set_margins(Margins::trbl(16, 18, 14, 18));
    doc.set_page_decorator(deco);

    doc.push(Paragraph::new(plan.to_string()).styled(Style::new().bold().with_font_size(20).with_color(INK)));
    doc.push(Paragraph::new(format!("Ingredients for: {}", recipes.join(", "))).styled(Style::new().with_font_size(9).with_color(GRAY)));
    doc.push(Break::new(1.0));

    let mut t = TableLayout::new(vec![3, 6, 2]);
    t.set_cell_decorator(FrameCellDecorator::new(false, true, false));
    let head = Style::new().bold().with_font_size(8).with_color(GRAY);
    t.row()
        .element(Paragraph::new("INGREDIENT").styled(head).padded(Margins::trbl(1, 2, 1, 2)))
        .element(Paragraph::new("RECIPES").styled(head).padded(Margins::trbl(1, 2, 1, 2)))
        .element(Paragraph::new("TOTAL").styled(head).padded(Margins::trbl(1, 2, 1, 2)))
        .push()
        .map_err(|e| anyhow!("{e}"))?;
    for r in rows {
        t.row()
            .element(Paragraph::new(r.name.clone()).styled(Style::new().bold().with_font_size(10)).padded(Margins::trbl(1, 2, 1, 2)))
            .element(Paragraph::new(r.recipes.clone()).styled(Style::new().with_font_size(9).with_color(GRAY)).padded(Margins::trbl(1, 2, 1, 2)))
            .element(Paragraph::new(r.total.clone()).styled(Style::new().bold().with_font_size(10)).padded(Margins::trbl(1, 2, 1, 2)))
            .push()
            .map_err(|e| anyhow!("{e}"))?;
    }
    doc.push(t);
    let mut out = Vec::new();
    doc.render(&mut out).map_err(|e| anyhow!("PDF render failed: {e}"))?;
    Ok(shrink(out))
}


/// The shopping list, with boxes to tick off in the store.
pub fn render_shopping(items: &[crate::db::ShopItem]) -> Result<Vec<u8>> {
    let mut doc = genpdf::Document::new(fonts()?);
    doc.set_title("Shopping list");
    doc.set_paper_size(PaperSize::Letter);
    doc.set_font_size(11);
    doc.set_line_spacing(1.3);
    let mut deco = SimplePageDecorator::new();
    deco.set_margins(Margins::trbl(16, 18, 14, 18));
    doc.set_page_decorator(deco);
    doc.push(Paragraph::new("Shopping list").styled(Style::new().bold().with_font_size(20).with_color(INK)));
    doc.push(Paragraph::new(chrono::Local::now().format("%B %-d, %Y").to_string()).styled(Style::new().with_font_size(9).with_color(GRAY)));
    doc.push(Break::new(1.0));
    let mut t = TableLayout::new(vec![1, 12, 7]);
    t.set_cell_decorator(FrameCellDecorator::new(false, true, false));
    for it in items {
        t.row()
            .element(Paragraph::new("□").styled(Style::new().with_font_size(14)).padded(Margins::trbl(1, 1, 1, 2)))
            .element(Paragraph::new(it.name.clone()).styled(Style::new().bold()).padded(Margins::trbl(2, 2, 1, 2)))
            .element(Paragraph::new(it.quantity.clone()).padded(Margins::trbl(2, 2, 1, 2)))
            .push()
            .map_err(|e| anyhow!("{e}"))?;
    }
    doc.push(t);
    let mut out = Vec::new();
    doc.render(&mut out).map_err(|e| anyhow!("PDF render failed: {e}"))?;
    Ok(shrink(out))
}

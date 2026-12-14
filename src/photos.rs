//! Photos on a scanned cookbook page: find them, crop them, and find the text
//! printed beside each one, which says which step it illustrates.
//!
//! Finding them needs no AI. A printed page is mostly white paper with thin
//! text; a photo is a solid block where nearly every pixel has ink. So: shrink
//! the page, mark the small squares that are mostly ink, join neighbours, and
//! keep the large, fairly solid rectangles. Text, headings, ruled boxes and the
//! dark gutter at the edge of a scan don't pass those tests.

use image25 as image;
use image::{GenericImageView, Rgb};

/// A photo's place on the page, in pixels of the full-size scan.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Region {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// Size the page is shrunk to for the search (width in pixels).
const WORK_W: u32 = 600;
/// Side of one square of the grid, in shrunk pixels.
const CELL: u32 = 6;

fn inky(p: &Rgb<u8>) -> bool {
    let [r, g, b] = p.0;
    let (r, g, b) = (r as i32, g as i32, b as i32);
    let luma = (r * 299 + g * 587 + b * 114) / 1000;
    let spread = r.max(g).max(b) - r.min(g).min(b);
    luma < 225 || spread > 35
}

/// Find the photos on a page image, top to bottom, left to right.
pub fn find(page: &image::DynamicImage) -> Vec<Region> {
    let (fw, fh) = page.dimensions();
    if fw < 200 || fh < 200 {
        return vec![];
    }
    let scale = fw as f32 / WORK_W as f32;
    let small = page.resize_exact(WORK_W, (fh as f32 / scale) as u32, image::imageops::FilterType::Triangle).to_rgb8();
    let (gw, gh) = (small.width() / CELL, small.height() / CELL);

    // Which squares are mostly ink.
    let mut dense = vec![false; (gw * gh) as usize];
    for cy in 0..gh {
        for cx in 0..gw {
            let mut ink = 0;
            for y in cy * CELL..(cy + 1) * CELL {
                for x in cx * CELL..(cx + 1) * CELL {
                    if inky(small.get_pixel(x, y)) {
                        ink += 1;
                    }
                }
            }
            dense[(cy * gw + cx) as usize] = ink as f32 / (CELL * CELL) as f32 > 0.55;
        }
    }
    // Close small gaps (light patches inside a photo): grow by one square, then shrink.
    let dense = erode(&dilate(&dense, gw, gh), gw, gh);

    // Join neighbouring squares into blobs and measure each one.
    let mut seen = vec![false; dense.len()];
    let mut found = vec![];
    for start in 0..dense.len() {
        if !dense[start] || seen[start] {
            continue;
        }
        let (mut x0, mut y0, mut x1, mut y1, mut n) = (u32::MAX, u32::MAX, 0, 0, 0u32);
        let mut stack = vec![start];
        seen[start] = true;
        while let Some(i) = stack.pop() {
            let (x, y) = (i as u32 % gw, i as u32 / gw);
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
            n += 1;
            let mut push = |nx: i64, ny: i64| {
                if nx >= 0 && ny >= 0 && (nx as u32) < gw && (ny as u32) < gh {
                    let j = (ny as u32 * gw + nx as u32) as usize;
                    if dense[j] && !seen[j] {
                        seen[j] = true;
                        stack.push(j);
                    }
                }
            };
            push(x as i64 + 1, y as i64);
            push(x as i64 - 1, y as i64);
            push(x as i64, y as i64 + 1);
            push(x as i64, y as i64 - 1);
        }
        let (bw, bh) = (x1 - x0 + 1, y1 - y0 + 1);
        let fill = n as f32 / (bw * bh) as f32;
        let big_enough = bw as f32 >= gw as f32 * 0.12 && bh as f32 >= gh as f32 * 0.06;
        let area = (bw * bh) as f32 / (gw * gh) as f32;
        let not_a_strip = (bw as f32 / bh as f32) < 6.0 && (bh as f32 / bw as f32) < 6.0;
        if big_enough && area >= 0.015 && fill >= 0.45 && not_a_strip {
            let to_full = |v: u32| ((v * CELL) as f32 * scale) as u32;
            let r = Region { x: to_full(x0), y: to_full(y0), w: to_full(bw).min(fw - to_full(x0)), h: to_full(bh).min(fh - to_full(y0)) };
            found.push(tighten(page, r));
        }
    }
    // Reading order: by rows of roughly the same height, then left to right.
    found.sort_by_key(|r| (r.y / (fh / 12).max(1), r.x));
    found
}

fn dilate(m: &[bool], w: u32, h: u32) -> Vec<bool> {
    let mut out = m.to_vec();
    for y in 0..h {
        for x in 0..w {
            if m[(y * w + x) as usize] {
                for (dx, dy) in [(1i64, 0i64), (-1, 0), (0, 1), (0, -1)] {
                    let (nx, ny) = (x as i64 + dx, y as i64 + dy);
                    if nx >= 0 && ny >= 0 && (nx as u32) < w && (ny as u32) < h {
                        out[(ny as u32 * w + nx as u32) as usize] = true;
                    }
                }
            }
        }
    }
    out
}

fn erode(m: &[bool], w: u32, h: u32) -> Vec<bool> {
    let mut out = m.to_vec();
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) as usize;
            if m[i] {
                for (dx, dy) in [(1i64, 0i64), (-1, 0), (0, 1), (0, -1)] {
                    let (nx, ny) = (x as i64 + dx, y as i64 + dy);
                    let inside = nx >= 0 && ny >= 0 && (nx as u32) < w && (ny as u32) < h;
                    if !inside || !m[(ny as u32 * w + nx as u32) as usize] {
                        out[i] = false;
                    }
                }
            }
        }
    }
    out
}

/// Trim the rough rectangle to the photo's real edges: drop outer rows and
/// columns that are mostly paper.
fn tighten(page: &image::DynamicImage, r: Region) -> Region {
    let img = page.crop_imm(r.x, r.y, r.w, r.h).to_rgb8();
    let row_ink = |y: u32| (0..img.width()).filter(|&x| inky(img.get_pixel(x, y))).count() as f32 / img.width() as f32;
    let col_ink = |x: u32| (0..img.height()).filter(|&y| inky(img.get_pixel(x, y))).count() as f32 / img.height() as f32;
    let (mut top, mut bottom) = (0, img.height().saturating_sub(1));
    while top < bottom && row_ink(top) < 0.3 {
        top += 1;
    }
    while bottom > top && row_ink(bottom) < 0.3 {
        bottom -= 1;
    }
    let (mut left, mut right) = (0, img.width().saturating_sub(1));
    while left < right && col_ink(left) < 0.3 {
        left += 1;
    }
    while right > left && col_ink(right) < 0.3 {
        right -= 1;
    }
    Region { x: r.x + left, y: r.y + top, w: right - left + 1, h: bottom - top + 1 }
}

/// Cut one photo out of the page.
pub fn crop(page: &image::DynamicImage, r: Region) -> image::DynamicImage {
    page.crop_imm(r.x, r.y, r.w, r.h)
}

/// The band of text just below a photo (or just above it with `above`), in
/// the photo's column: where a cookbook prints the step the photo goes with.
/// None if that band is blank paper (or off the page).
pub fn text_band(page: &image::DynamicImage, r: Region, others: &[Region], above: bool) -> Option<Region> {
    let (pw, ph) = page.dimensions();
    let gap = r.h / 30;
    let tall = (r.h * 2 / 5).max(120);
    let (mut y0, mut y1) = if above {
        (r.y.saturating_sub(gap + tall), r.y.saturating_sub(gap))
    } else {
        ((r.y + r.h + gap).min(ph), (r.y + r.h + gap + tall).min(ph))
    };
    // Stop at a neighbouring photo in the same column.
    for o in others.iter().filter(|o| **o != r && o.x < r.x + r.w && r.x < o.x + o.w) {
        if !above && o.y >= r.y + r.h && o.y < y1 {
            y1 = o.y;
        }
        if above && o.y + o.h <= r.y && o.y + o.h > y0 {
            y0 = o.y + o.h;
        }
    }
    if y1 <= y0 + 20 {
        return None;
    }
    let band = Region { x: r.x, y: y0, w: r.w.min(pw - r.x), h: y1 - y0 };
    // Blank paper? (Text covers a few percent of a band; paper almost none.)
    let img = page.crop_imm(band.x, band.y, band.w, band.h).to_rgb8();
    let ink = img.pixels().filter(|p| inky(p)).count() as f32 / (band.w * band.h) as f32;
    (ink > 0.02).then_some(band)
}

/// Which step a bit of text read off the page starts. Compares its first
/// words with the start of each step; None if nothing matches well.
pub fn step_for_text(text: &str, steps: &[String]) -> Option<usize> {
    let words = |t: &str| -> Vec<String> {
        t.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 1 && !w.chars().all(|c| c.is_ascii_digit())).map(String::from).collect()
    };
    let read: Vec<String> = words(text).into_iter().take(14).collect();
    if read.len() < 3 {
        return None;
    }
    let mut best = (0.0f32, None);
    for (i, s) in steps.iter().enumerate() {
        let sw: std::collections::HashSet<String> = words(s).into_iter().take(24).collect();
        // Share of the text's opening words found near the start of this step.
        let hit = read.iter().take(8).filter(|w| sw.contains(*w)).count() as f32 / read.len().min(8) as f32;
        if hit > best.0 {
            best = (hit, Some(i));
        }
    }
    if best.0 >= 0.6 { best.1 } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn matches_text_to_steps() {
        let steps: Vec<String> = [
            "Cut the eggplants in half lengthwise and scoop out most of the flesh and discard.",
            "Preheat the oven to 350F. Meanwhile, place the eggplant shells in a dish.",
            "In a medium heavy pan, heat the oil and fry the onion until golden brown.",
            "Gradually stir in the ginger, chili powder, garlic, turmeric, salt, and ground coriander.",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(step_for_text("4 Gradually stir in the ginger, chili\npowder, garlic, turmeric, salt, and", &steps), Some(3));
        assert_eq!(step_for_text("1 Cut the eggplants in half\nlengthwise and scoop out most", &steps), Some(0));
        assert_eq!(step_for_text("Nutritional Notes Per Portion Energy 238cal", &steps), None);
    }
}

/// JPEG bytes, shrunk to fit `max` pixels on the long side.
pub fn to_jpeg(img: &image::DynamicImage, max: u32) -> anyhow::Result<Vec<u8>> {
    let img = if img.width() > max || img.height() > max { img.thumbnail(max, max) } else { img.clone() };
    let rgb = image::DynamicImage::ImageRgb8(img.to_rgb8());
    let mut out = std::io::Cursor::new(Vec::new());
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85).encode_image(&rgb)?;
    Ok(out.into_inner())
}

//! Scans of an open cookbook. Two scans of the same spread (the book turned
//! around in between) become one two-page PDF with the pages made flat, and
//! that goes into the queue as one item. Everything else passes through as it is.

use flatterscan::{book_pages, is_spread, same_spread, stored_dpi, upright, write_pdf, BookOptions};
use image25::RgbImage;
use std::path::PathBuf;
use std::sync::Arc;

use crate::engine::Incoming;

struct Scan {
    at: usize,
    img: RgbImage,
    dpi: Option<f32>,
}

/// Slow (a second or so per scan): call it off the window's thread.
pub fn sort(paths: Vec<PathBuf>) -> Vec<Incoming> {
    let mut found: Vec<(Scan, bool)> = vec![];
    for (at, p) in paths.iter().enumerate() {
        if !crate::extract::is_image(&p.to_string_lossy()) {
            continue;
        }
        let Ok(bytes) = std::fs::read(p) else { continue };
        let Ok(img) = image25::load_from_memory(&bytes) else { continue };
        // Phone snapshots and web pictures aren't scans of a book on a glass.
        if img.width().max(img.height()) < 1000 {
            continue;
        }
        let (img, dpi) = (img.to_rgb8(), stored_dpi(&bytes));
        let open = is_spread(&img, dpi);
        found.push((Scan { at, img, dpi }, open));
    }
    let mut out: Vec<Option<Incoming>> = paths.iter().cloned().map(Incoming::File).map(Some).collect();
    while let Some(i) = found.iter().position(|(_, open)| *open) {
        let (first, _) = found.remove(i);
        let pair = found.iter().position(|(s, _)| same_spread(&first.img, &s.img, first.dpi.or(s.dpi)));
        let second = pair.map(|j| found.remove(j).0);
        let lead = second.as_ref().map_or(first.at, |s| s.at.min(first.at));
        let dpi = first.dpi.or(second.as_ref().and_then(|s| s.dpi));
        let also = second.as_ref().map(|s| s.at);
        let mut scans = vec![first.img];
        scans.extend(second.map(|s| s.img));
        // If it can't be done after all, the scans go in as they are.
        let Some(pdf) = flatten(&scans, dpi) else { continue };
        out[first.at] = None;
        if let Some(j) = also {
            out[j] = None;
        }
        let name = paths[lead].file_stem().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "scan".into());
        out[lead] = Some(Incoming::Spread { name, pdf: Arc::new(pdf) });
    }
    out.into_iter().flatten().collect()
}

/// Pages scanned one after another, as one document: spreads are paired and
/// flattened, single pages put upright. Slow, like `sort`.
pub fn combine(mut scans: Vec<RgbImage>, dpi: Option<f32>) -> anyhow::Result<Vec<u8>> {
    let mut pages: Vec<RgbImage> = vec![];
    while !scans.is_empty() {
        let first = scans.remove(0);
        // The second scan of a spread may show the fold when the first doesn't.
        let open = is_spread(&first, dpi);
        let pair = scans.iter().position(|s| (open || is_spread(s, dpi)) && same_spread(&first, s, dpi));
        if !open && pair.is_none() {
            pages.push(upright(&first, dpi));
            continue;
        }
        let mut both = vec![first];
        both.extend(pair.map(|j| scans.remove(j)));
        match book_pages(&both, &BookOptions { dpi, ..Default::default() }) {
            Ok(p) => pages.extend([p.left, p.right]),
            Err(_) => pages.extend(both),
        }
    }
    let mut out = vec![];
    write_pdf(&pages.iter().collect::<Vec<_>>(), dpi.unwrap_or(300.0), 90, &mut out)?;
    Ok(out)
}

fn flatten(scans: &[RgbImage], dpi: Option<f32>) -> Option<Vec<u8>> {
    let p = book_pages(scans, &BookOptions { dpi, ..Default::default() }).ok()?;
    let mut out = vec![];
    write_pdf(&[&p.left, &p.right], p.dpi, 90, &mut out).ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_files_pass_through_in_order() {
        let dir = std::env::temp_dir().join(format!("rb-spreads-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let blank = RgbImage::from_pixel(1300, 1700, image25::Rgb([250, 250, 250]));
        blank.save(dir.join("card.png")).unwrap();
        std::fs::write(dir.join("broken.jpg"), b"not a picture").unwrap();
        let paths: Vec<PathBuf> = ["broken.jpg", "card.png", "missing.jpg"].iter().map(|n| dir.join(n)).collect();
        let got: Vec<PathBuf> = sort(paths.clone()).into_iter().map(|i| if let Incoming::File(p) = i { p } else { panic!("not a file") }).collect();
        assert_eq!(got, paths);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn scanned_pages_become_one_document() {
        let shade = |v: u8| RgbImage::from_pixel(1000, 1300, image25::Rgb([v, v, v]));
        let pdf = combine(vec![shade(250), shade(120), shade(20)], Some(120.0)).unwrap();
        let got: Vec<u8> = crate::extract::pdf_scans(&pdf).iter().map(|p| image25::load_from_memory(p).unwrap().to_rgb8().get_pixel(9, 9)[0]).collect();
        assert!(got.len() == 3 && got[0] > 240 && (110..130).contains(&got[1]) && got[2] < 30, "{got:?}");
    }

    #[test]
    fn flattened_pages_come_back_out_in_order() {
        let (a, b) = (RgbImage::from_pixel(1000, 1400, image25::Rgb([200, 0, 0])), RgbImage::from_pixel(1100, 1400, image25::Rgb([0, 0, 200])));
        let mut pdf = vec![];
        write_pdf(&[&a, &b], 150.0, 90, &mut pdf).unwrap();
        let pages: Vec<RgbImage> = crate::extract::pdf_scans(&pdf).iter().map(|p| image25::load_from_memory(p).unwrap().to_rgb8()).collect();
        assert_eq!(pages.len(), 2);
        assert!(pages[0].get_pixel(5, 5)[0] > 150 && pages[1].get_pixel(5, 5)[2] > 150);
    }
}

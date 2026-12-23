//! Turn whatever was dropped in (PDF, Word, OpenDocument, text, HTML, RTF,
//! images) into plain text the AI can read.

use anyhow::{anyhow, bail, Context, Result};
use quick_xml::events::Event;
use std::io::Read;

#[allow(dead_code)]
pub enum Extracted {
    Text(String),
    /// A photo or scan; needs the vision model to read it.
    Image { bytes: Vec<u8>, mime: String },
}

pub fn ext_of(name: &str) -> String {
    name.rsplit('.').next().unwrap_or("").to_lowercase()
}

pub fn mime_for(name: &str) -> &'static str {
    match ext_of(name).as_str() {
        "pdf" => "application/pdf",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "odt" => "application/vnd.oasis.opendocument.text",
        "txt" | "text" => "text/plain; charset=utf-8",
        "md" | "markdown" => "text/markdown; charset=utf-8",
        "html" | "htm" => "text/html; charset=utf-8",
        "rtf" => "application/rtf",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => "application/octet-stream",
    }
}

pub fn is_image(name: &str) -> bool {
    matches!(ext_of(name).as_str(), "jpg" | "jpeg" | "png" | "gif" | "webp")
}

pub fn extract(name: &str, bytes: &[u8]) -> Result<Extracted> {
    let text = match ext_of(name).as_str() {
        "pdf" => join_spaced_digits(&pdf_text(bytes)?),
        "docx" => zipped_xml_text(bytes, "word/document.xml", &["w:p", "w:br", "w:cr"], &["w:t"], &["w:tab"])?,
        "odt" => zipped_xml_text(bytes, "content.xml", &["text:p", "text:h", "text:line-break"], &[], &["text:tab", "text:s"])?,
        "html" | "htm" => crate::web::html_to_text(&String::from_utf8_lossy(bytes)),
        "rtf" => rtf_text(&String::from_utf8_lossy(bytes)),
        "doc" => doc_text(bytes)?,
        "pages" => bail!("Pages files aren't supported. In Pages use File > Export To > Word or PDF."),
        _ if is_image(name) => {
            return Ok(Extracted::Image { bytes: bytes.to_vec(), mime: mime_for(name).to_string() })
        }
        _ => {
            // Anything else: accept it if it looks like text.
            let s = String::from_utf8_lossy(bytes).to_string();
            let printable = s.chars().filter(|c| !c.is_control() || c.is_whitespace()).count();
            if s.is_empty() || printable * 100 / s.chars().count().max(1) < 95 {
                bail!("Don't know how to read '{name}'. Try PDF, Word (.docx), text, HTML, or a photo.");
            }
            s
        }
    };
    let text = tidy(&text);
    if text.trim().len() < 20 {
        bail!("Couldn't find any text in '{name}'. If it's a scan, save the page as a JPG/PNG and drop that in (the AI can read photos).");
    }
    Ok(Extracted::Text(text))
}

fn pdf_text(bytes: &[u8]) -> Result<String> {
    // pdf-extract occasionally panics on odd PDFs; contain that.
    let owned = bytes.to_vec();
    std::panic::catch_unwind(move || pdf_extract::extract_text_from_mem(&owned))
        .map_err(|_| anyhow!("This PDF couldn't be read (unusual internal format)."))?
        .context("reading PDF")
}

/// Old binary Word (.doc, Word 97 to 2003). Text lives in the "WordDocument"
/// stream, located through the piece table (CLX) stored in the table stream.
fn doc_text(bytes: &[u8]) -> Result<String> {
    // Some ".doc" files are really RTF, HTML, or docx with the wrong name.
    if bytes.starts_with(b"{\\rtf") {
        return Ok(rtf_text(&String::from_utf8_lossy(bytes)));
    }
    if bytes.starts_with(b"PK") {
        return zipped_xml_text(bytes, "word/document.xml", &["w:p", "w:br", "w:cr"], &["w:t"], &["w:tab"]);
    }
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(512)]).to_lowercase();
    if head.contains("<html") || head.contains("<!doctype") {
        return Ok(crate::web::html_to_text(&String::from_utf8_lossy(bytes)));
    }

    let too_old = || anyhow!("This .doc couldn't be read (it may be from Word 95 or earlier). Open it in Word or Pages and save as .docx or PDF.");
    let mut cf = cfb::CompoundFile::open(std::io::Cursor::new(bytes)).map_err(|_| too_old())?;
    let read = |cf: &mut cfb::CompoundFile<std::io::Cursor<&[u8]>>, name: &str| -> Option<Vec<u8>> {
        let mut v = Vec::new();
        cf.open_stream(name).ok()?.read_to_end(&mut v).ok()?;
        Some(v)
    };
    let wd = read(&mut cf, "/WordDocument").ok_or_else(too_old)?;
    let u16at = |b: &[u8], o: usize| b.get(o..o + 2).map(|x| u16::from_le_bytes([x[0], x[1]]) as usize);
    let u32at = |b: &[u8], o: usize| b.get(o..o + 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]) as usize);

    match u16at(&wd, 0) {
        Some(0xA5EC) => {}
        Some(0xA5DC) => return word6_text(&wd).ok_or_else(too_old),
        _ => return Err(too_old()),
    }
    if u16at(&wd, 0x0B).map(|f| f & 0x01 != 0).unwrap_or(false) {
        bail!("This .doc is password protected.");
    }
    let flags = u16at(&wd, 0x0A).ok_or_else(too_old)?;
    let table_name = if flags & 0x0200 != 0 { "/1Table" } else { "/0Table" };
    let table = read(&mut cf, table_name).ok_or_else(too_old)?;

    // Walk the FIB to the fcClx/lcbClx pair (entry 33 of FibRgFcLcb97).
    let csw = u16at(&wd, 32).ok_or_else(too_old)?;
    let lw = 32 + 2 + csw * 2;
    let cslw = u16at(&wd, lw).ok_or_else(too_old)?;
    let ccp_text = u32at(&wd, lw + 2 + 3 * 4).ok_or_else(too_old)?;
    let fclcb = lw + 2 + cslw * 4 + 2;
    let fc_clx = u32at(&wd, fclcb + 33 * 8).ok_or_else(too_old)?;
    let lcb_clx = u32at(&wd, fclcb + 33 * 8 + 4).ok_or_else(too_old)?;
    let clx = table.get(fc_clx..fc_clx + lcb_clx).ok_or_else(too_old)?;

    // Skip Prc entries (0x01), find the Pcdt (0x02).
    let mut pos = 0;
    while clx.get(pos) == Some(&0x01) {
        let cb = i16::from_le_bytes([clx[pos + 1], clx[pos + 2]]) as usize;
        pos += 3 + cb;
    }
    if clx.get(pos) != Some(&0x02) { return Err(too_old()); }
    let lcb = u32at(clx, pos + 1).ok_or_else(too_old)?;
    let plc = clx.get(pos + 5..pos + 5 + lcb).ok_or_else(too_old)?;
    let n = (lcb - 4) / 12;

    let mut chars = String::new();
    for k in 0..n {
        let (cp0, cp1) = (u32at(plc, k * 4).unwrap_or(0), u32at(plc, (k + 1) * 4).unwrap_or(0));
        if cp0 >= ccp_text { break; }
        let count = cp1.min(ccp_text).saturating_sub(cp0);
        let pcd = (n + 1) * 4 + k * 8;
        let raw = u32at(plc, pcd + 2).unwrap_or(0);
        if raw & 0x4000_0000 != 0 {
            // 8-bit "compressed" text, Windows-1252.
            let start = (raw & 0x3FFF_FFFF) / 2;
            if let Some(b) = wd.get(start..start + count) {
                chars.extend(b.iter().map(|&c| cp1252(c)));
            }
        } else {
            let start = raw & 0x3FFF_FFFF;
            if let Some(b) = wd.get(start..start + count * 2) {
                let units: Vec<u16> = b.chunks_exact(2).map(|x| u16::from_le_bytes([x[0], x[1]])).collect();
                chars.push_str(&String::from_utf16_lossy(&units));
            }
        }
    }

    Ok(word_controls(&chars))
}

/// Word 6.0 / Word 95. Plain files keep the main text as one 8-bit block
/// between fcMin and fcMac; "fast-saved" (complex) files use a piece table
/// that lives in the WordDocument stream itself.
fn word6_text(wd: &[u8]) -> Option<String> {
    let u16at = |o: usize| wd.get(o..o + 2).map(|x| u16::from_le_bytes([x[0], x[1]]) as usize);
    let u32at = |b: &[u8], o: usize| b.get(o..o + 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]) as usize);
    let flags = u16at(0x0A)?;
    if flags & 0x0100 != 0 { return None; } // encrypted
    let fc_min = u32at(wd, 0x18)?;
    let fc_mac = u32at(wd, 0x1C)?;
    let ccp_text = u32at(wd, 0x34).filter(|&n| n > 0 && n <= fc_mac.saturating_sub(fc_min)).unwrap_or(fc_mac.saturating_sub(fc_min));
    let mut bytes = Vec::new();
    let complex = flags & 0x0004 != 0;
    if complex {
        let (fc_clx, lcb_clx) = (u32at(wd, 0x160)?, u32at(wd, 0x164)?);
        let clx = wd.get(fc_clx..fc_clx + lcb_clx)?;
        let mut pos = 0;
        while clx.get(pos) == Some(&0x01) {
            pos += 3 + u16::from_le_bytes([*clx.get(pos + 1)?, *clx.get(pos + 2)?]) as usize;
        }
        if clx.get(pos) != Some(&0x02) { return None; }
        let lcb = u32at(clx, pos + 1)?;
        let plc = clx.get(pos + 5..pos + 5 + lcb)?;
        let n = (lcb - 4) / 12;
        for k in 0..n {
            let (cp0, cp1) = (u32at(plc, k * 4)?, u32at(plc, (k + 1) * 4)?);
            if cp0 >= ccp_text { break; }
            let fc = u32at(plc, (n + 1) * 4 + k * 8 + 2)?;
            let count = cp1.min(ccp_text) - cp0;
            bytes.extend_from_slice(wd.get(fc..fc + count)?);
        }
    } else {
        bytes.extend_from_slice(wd.get(fc_min..fc_min + ccp_text)?);
    }
    let raw: String = bytes.iter().map(|&b| cp1252(b)).collect();
    Some(word_controls(&raw))
}

/// Paragraph marks, cell marks and field codes in Word's text stream:
/// keep a field's displayed result, drop its instruction.
fn word_controls(chars: &str) -> String {
    let mut out = String::new();
    let mut hidden = 0usize;
    for c in chars.chars() {
        match c {
            '\u{13}' => hidden += 1,
            '\u{14}' => hidden = hidden.saturating_sub(1),
            '\u{15}' => {}
            _ if hidden > 0 => {}
            '\r' | '\u{0B}' | '\u{0C}' => out.push('\n'),
            '\u{07}' => out.push('\t'),
            '\u{1E}' => out.push('-'),
            '\u{1F}' | '\u{01}' | '\u{08}' | '\u{05}' => {}
            _ => out.push(c),
        }
    }
    out
}

fn cp1252(b: u8) -> char {
    const HI: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8D}', 'Ž', '\u{8F}',
        '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9D}', 'ž', 'Ÿ',
    ];
    if (0x80..0xA0).contains(&b) { HI[(b - 0x80) as usize] } else { b as char }
}

/// Generic text pull from an XML document inside a zip (docx, odt).
fn zipped_xml_text(bytes: &[u8], inner: &str, newline_tags: &[&str], text_tags: &[&str], space_tags: &[&str]) -> Result<String> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).context("not a valid document (zip)")?;
    let mut xml = String::new();
    zip.by_name(inner).with_context(|| format!("missing {inner}"))?.read_to_string(&mut xml)?;

    let mut reader = quick_xml::Reader::from_str(&xml);
    let mut out = String::new();
    let mut in_text = text_tags.is_empty(); // odt: all text nodes count
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let n = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if text_tags.contains(&n.as_str()) { in_text = true; }
                if space_tags.contains(&n.as_str()) { out.push(' '); }
            }
            Ok(Event::Empty(e)) => {
                let n = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if newline_tags.contains(&n.as_str()) { out.push('\n'); }
                if space_tags.contains(&n.as_str()) { out.push(' '); }
            }
            Ok(Event::End(e)) => {
                let n = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if text_tags.contains(&n.as_str()) { in_text = false; }
                if newline_tags.contains(&n.as_str()) { out.push('\n'); }
            }
            Ok(Event::Text(t)) if in_text => {
                out.push_str(&t.unescape().map(|c| c.to_string()).unwrap_or_default());
            }
            Ok(Event::Eof) => break,
            Err(e) => bail!("document XML error: {e}"),
            _ => {}
        }
    }
    Ok(out)
}

/// Rough RTF to text: drop control words and groups like font tables.
fn rtf_text(rtf: &str) -> String {
    let mut out = String::new();
    let mut depth_skip: Option<usize> = None;
    let mut depth = 0usize;
    let mut uc = 1usize; // fallback chars after \uN
    let mut pending_skip = 0usize;
    let chars: Vec<char> = rtf.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '{' => { depth += 1; i += 1; }
            '}' => {
                if depth_skip == Some(depth) { depth_skip = None; }
                depth = depth.saturating_sub(1);
                i += 1;
            }
            '\\' => {
                i += 1;
                if i >= chars.len() { break; }
                let n = chars[i];
                if n == '\'' && i + 2 < chars.len() {
                    let hex: String = chars[i + 1..i + 3].iter().collect();
                    if pending_skip > 0 {
                        pending_skip -= 1;
                    } else if depth_skip.is_none() {
                        if let Ok(b) = u8::from_str_radix(&hex, 16) { out.push(cp1252(b)); }
                    }
                    i += 3;
                    continue;
                }
                if !n.is_ascii_alphabetic() {
                    if depth_skip.is_none() && (n == '\\' || n == '{' || n == '}') { out.push(n); }
                    if n == '*' { depth_skip.get_or_insert(depth); }
                    i += 1;
                    continue;
                }
                let start = i;
                while i < chars.len() && chars[i].is_ascii_alphabetic() { i += 1; }
                let word: String = chars[start..i].iter().collect();
                let nstart = i;
                while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '-') { i += 1; }
                let num: Option<i32> = chars[nstart..i].iter().collect::<String>().parse().ok();
                if i < chars.len() && chars[i] == ' ' { i += 1; }
                let live = depth_skip.is_none();
                let sym = match word.as_str() {
                    "emdash" => Some('—'), "endash" => Some('–'), "lquote" => Some('‘'), "rquote" => Some('’'),
                    "ldblquote" => Some('“'), "rdblquote" => Some('”'), "bullet" => Some('•'), "emspace" | "enspace" | "qmspace" => Some(' '),
                    _ => None,
                };
                if let Some(c) = sym { if live { out.push(c); } continue; }
                if word == "uc" { uc = num.unwrap_or(1).max(0) as usize; continue; }
                if word == "u" {
                    if let Some(n) = num {
                        let code = if n < 0 { (n + 65536) as u32 } else { n as u32 };
                        if live { if let Some(c) = char::from_u32(code) { out.push(c); } }
                        pending_skip = uc; // the plain-text fallback that follows
                    }
                    continue;
                }
                match word.as_str() {
                    "fonttbl" | "colortbl" | "stylesheet" | "info" | "pict" | "header" | "footer" => {
                        depth_skip.get_or_insert(depth);
                    }
                    "par" | "line" if depth_skip.is_none() => out.push('\n'),
                    "tab" if depth_skip.is_none() => out.push('\t'),
                    _ => {}
                }
            }
            '\r' | '\n' => i += 1,
            _ => {
                if pending_skip > 0 {
                    pending_skip -= 1;
                } else if depth_skip.is_none() {
                    out.push(c);
                }
                i += 1;
            }
        }
    }
    out
}

/// Collapse runs of spaces and blank lines.
/// Some PDFs space out every digit ("4 0 0 ml", "1 3 .5 fl oz", "3 0 seconds").
/// Join runs of single digits back together, and "3 .5" to "3.5".
pub fn join_spaced_digits(text: &str) -> String {
    text.lines()
        .map(|line| {
            let words: Vec<&str> = line.split(' ').collect();
            let digit = |w: &str| w.len() == 1 && w.as_bytes()[0].is_ascii_digit();
            let mut out: Vec<String> = Vec::new();
            let mut i = 0;
            while i < words.len() {
                let w = words[i];
                if digit(w) && i + 1 < words.len() && (digit(words[i + 1]) || words[i + 1].starts_with('.') && words[i + 1].len() > 1 && words[i + 1].as_bytes()[1].is_ascii_digit()) {
                    let mut joined = w.to_string();
                    let mut j = i + 1;
                    while j < words.len() && digit(words[j]) {
                        joined.push_str(words[j]);
                        j += 1;
                    }
                    if j < words.len() && words[j].starts_with('.') && words[j].len() > 1 && words[j].as_bytes()[1].is_ascii_digit() {
                        joined.push_str(words[j]);
                        j += 1;
                    }
                    out.push(joined);
                    i = j;
                } else {
                    out.push(w.to_string());
                    i += 1;
                }
            }
            out.join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn tidy(s: &str) -> String {
    let mut out = Vec::<String>::new();
    let mut blank = 0;
    for line in s.lines() {
        let l = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if l.is_empty() {
            blank += 1;
            if blank == 1 && !out.is_empty() { out.push(String::new()); }
        } else {
            blank = 0;
            out.push(l);
        }
    }
    out.join("\n").trim().to_string()
}

/// The photos inside a PDF, largest first, as PNG/JPEG-encoded bytes. Small
/// pictures (icons, logos, buttons on a printed web page) are skipped, as are
/// transparency masks.
pub fn pdf_photos(bytes: &[u8]) -> Vec<(u32, u32, Vec<u8>)> {
    let Ok(doc) = lopdf::Document::load_mem(bytes) else { return vec![] };
    let mut out: Vec<_> = doc.objects.values().filter_map(pdf_picture).collect();
    out.sort_by_key(|(w, h, _)| std::cmp::Reverse(w * h));
    out
}

/// The pages of a scanned PDF, in order: the biggest picture on each.
pub fn pdf_scans(bytes: &[u8]) -> Vec<Vec<u8>> {
    let Ok(doc) = lopdf::Document::load_mem(bytes) else { return vec![] };
    let follow = |o: &lopdf::Object| match o {
        lopdf::Object::Reference(id) => doc.get_object(*id).ok().cloned(),
        o => Some(o.clone()),
    };
    let dict = |d: &lopdf::Dictionary, key: &[u8]| d.get(key).ok().and_then(follow).and_then(|o| o.as_dict().ok().cloned());
    let mut out = vec![];
    for id in doc.get_pages().values() {
        // Resources may be on the page or on something above it.
        let mut at = doc.get_object(*id).ok().and_then(|o| o.as_dict().ok().cloned());
        let mut found = None;
        for _ in 0..8 {
            let Some(d) = at else { break };
            found = dict(&d, b"Resources");
            if found.is_some() {
                break;
            }
            at = dict(&d, b"Parent");
        }
        let Some(pictures) = found.and_then(|r| dict(&r, b"XObject")) else { continue };
        let biggest = pictures.iter().filter_map(|(_, o)| follow(o)).filter_map(|o| pdf_picture(&o)).max_by_key(|(w, h, _)| w * h);
        if let Some((w, h, img)) = biggest {
            if w >= 800 || h >= 800 {
                out.push(img);
            }
        }
    }
    out
}

/// A picture in a PDF, if it's a real one and in a form we can read.
fn pdf_picture(obj: &lopdf::Object) -> Option<(u32, u32, Vec<u8>)> {
    let lopdf::Object::Stream(st) = obj else { return None };
    let d = &st.dict;
    if d.get(b"Subtype").and_then(|o| o.as_name_str()).ok() != Some("Image") {
        return None;
    }
    let (w, h) = (d.get(b"Width").and_then(|o| o.as_i64()).ok()?, d.get(b"Height").and_then(|o| o.as_i64()).ok()?);
    if w < 300 || h < 200 || w * h < 120_000 {
        return None;
    }
    let filter = d.get(b"Filter").ok().and_then(|f| match f {
        lopdf::Object::Name(n) => Some(String::from_utf8_lossy(n).to_string()),
        lopdf::Object::Array(a) if a.len() == 1 => a[0].as_name_str().ok().map(String::from),
        _ => None,
    });
    let space = d.get(b"ColorSpace").and_then(|o| o.as_name_str()).unwrap_or("");
    let bpc = d.get(b"BitsPerComponent").and_then(|o| o.as_i64()).unwrap_or(8);
    let encoded = match filter.as_deref() {
        // Already a JPEG file inside the PDF.
        Some("DCTDecode") => st.content.clone(),
        Some("FlateDecode") | None if bpc == 8 => {
            let raw = if filter.is_some() {
                let mut v = Vec::new();
                flate2::read::ZlibDecoder::new(&st.content[..]).read_to_end(&mut v).ok()?;
                v
            } else {
                st.content.clone()
            };
            let img = match space {
                "DeviceRGB" if raw.len() as i64 >= w * h * 3 => {
                    image25::RgbImage::from_raw(w as u32, h as u32, raw[..(w * h * 3) as usize].to_vec()).map(image25::DynamicImage::ImageRgb8)
                }
                "DeviceGray" if raw.len() as i64 >= w * h => {
                    image25::GrayImage::from_raw(w as u32, h as u32, raw[..(w * h) as usize].to_vec()).map(image25::DynamicImage::ImageLuma8)
                }
                _ => None,
            }?;
            let mut buf = std::io::Cursor::new(Vec::new());
            img.write_to(&mut buf, image25::ImageFormat::Png).ok()?;
            buf.into_inner()
        }
        _ => return None,
    };
    Some((w as u32, h as u32, encoded))
}

/// A PDF printed from a web browser carries the browser's header and footer
/// on every page: the page title or "Print" with the page's web address, and
/// "1 of 3   12/11/26, 21:49". Remove those lines, and return the address they
/// name (the recipe's real source) if it repeats.
pub fn strip_print_marks(text: &str) -> (String, Option<String>) {
    let page_line = regex::Regex::new(r"^\s*\d+\s*(of|/)\s*\d+\s+\d{1,2}[/.]\d{1,2}[/.]\d{2,4},?\s+\d{1,2}:\d{2}(\s*[AaPp][Mm])?\s*$").unwrap();
    let url_line = regex::Regex::new(r"^\s*(?:\S+(?:\s+\S+){0,5}\s+)?(https?://\S+)\s*$").unwrap();
    // Web addresses that sit alone on a line (perhaps after a few words), and how often.
    let mut seen: std::collections::HashMap<String, usize> = Default::default();
    for l in text.lines() {
        if let Some(c) = url_line.captures(l) {
            *seen.entry(c[1].to_string()).or_default() += 1;
        }
    }
    let printed = text.lines().any(|l| page_line.is_match(l));
    let source = seen.iter().filter(|(_, n)| **n >= 2 || printed).max_by_key(|(_, n)| **n).map(|(u, _)| u.clone());
    if !printed && source.is_none() {
        return (text.to_string(), None);
    }
    let kept: Vec<&str> = text
        .lines()
        .filter(|l| !page_line.is_match(l))
        .filter(|l| !url_line.captures(l).is_some_and(|c| Some(c[1].to_string()) == source))
        .collect();
    (kept.join("\n"), source)
}

#[cfg(test)]
mod print_tests {
    use super::strip_print_marks;
    #[test]
    fn browser_footers() {
        let t = "Greek almond snowballs\nIngredients\nPrint https://example.com/en/recipe/snowballs\n1 of 3 12/11/26, 21:49\n500 g butter\nPrint https://example.com/en/recipe/snowballs\n2 of 3 12/11/26, 21:49\n";
        let (clean, src) = strip_print_marks(t);
        assert_eq!(src.as_deref(), Some("https://example.com/en/recipe/snowballs"));
        assert_eq!(clean, "Greek almond snowballs\nIngredients\n500 g butter");
        // An ordinary document is left alone.
        let (same, none) = strip_print_marks("Pie crust\n2 cups flour\nSee https://x.org/tips for more\n");
        assert!(none.is_none());
        assert!(same.contains("See https://x.org/tips"));
    }
}

#[cfg(test)]
mod digit_tests {
    #[test]
    fn spaced_digits() {
        let j = super::join_spaced_digits;
        assert_eq!(j("4 0 0 ml ( 1 3 .5 fl oz) of cream"), "400 ml ( 13.5 fl oz) of cream");
        assert_eq!(j("cook for 3 0 seconds"), "cook for 30 seconds");
        assert_eq!(j("2 0 0 ml ( 6 .8 fl oz)"), "200 ml ( 6.8 fl oz)");
        // Ordinary text is left alone.
        assert_eq!(j("1 tbsp butter, 2 eggs and 3 cups"), "1 tbsp butter, 2 eggs and 3 cups");
        assert_eq!(j("Step 1 .Start"), "Step 1 .Start");
    }
}

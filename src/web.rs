//! Pull a recipe off a web page. Most recipe sites embed a schema.org
//! "Recipe" block (JSON-LD) for Google; when that's there we use it, since it
//! skips the life story and the ads. Otherwise we fall back to page text.

use anyhow::{bail, Context, Result};
use ego_tree::NodeRef;
use scraper::{Html, Node, Selector};
use serde_json::Value;

#[allow(dead_code)]
pub struct WebPage {
    pub text: String,
    pub image_url: Option<String>,
    pub title: String,
    pub structured: bool,
}

pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent("Mozilla/5.0 (Macintosh; Intel Mac OS X 14_0) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15")
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .expect("http client")
}

/// What a web address held: a page, or a file such as a PDF or a picture.
pub enum Fetched {
    Page(WebPage),
    File { bytes: Vec<u8>, name: String },
}

pub async fn fetch(url: &str) -> Result<Fetched> {
    let url = url.trim();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        bail!("That doesn't look like a web address (needs http:// or https://).");
    }
    let resp = client().get(url).send().await.context("couldn't reach the site")?;
    if !resp.status().is_success() {
        bail!("The site answered {} — it may block automated readers.", resp.status());
    }
    let final_url = resp.url().clone();
    let ctype = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_lowercase();
    let bytes = resp.bytes().await?.to_vec();
    if let Some(ext) = file_kind(&ctype, &bytes) {
        return Ok(Fetched::File { name: file_name(&final_url, ext), bytes });
    }
    Ok(Fetched::Page(parse_page(&String::from_utf8_lossy(&bytes), url)))
}

/// The file type when a download isn't a web page: by its first bytes, then
/// by what the server says it is.
fn file_kind(ctype: &str, bytes: &[u8]) -> Option<&'static str> {
    let magic: &[(&[u8], &str)] = &[(b"%PDF", "pdf"), (b"\xFF\xD8\xFF", "jpg"), (b"\x89PNG", "png"), (b"GIF8", "gif")];
    if let Some((_, ext)) = magic.iter().find(|(m, _)| bytes.starts_with(m)) {
        return Some(ext);
    }
    if bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("webp");
    }
    match ctype.split(';').next().unwrap_or("").trim() {
        "application/pdf" => Some("pdf"),
        "image/jpeg" => Some("jpg"),
        "image/png" => Some("png"),
        "image/webp" => Some("webp"),
        "image/heic" => Some("heic"),
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => Some("docx"),
        "text/plain" => Some("txt"),
        _ => None,
    }
}

/// A sensible file name from the address ("Poulet+au+Vinaigre.pdf" → "Poulet au Vinaigre.pdf").
fn file_name(url: &reqwest::Url, ext: &str) -> String {
    let last = url.path_segments().and_then(|mut s| s.next_back()).unwrap_or("").replace('+', " ");
    let mut name = percent_decode(&last).trim().to_string();
    if name.is_empty() {
        name = "download".into();
    }
    if !name.to_lowercase().ends_with(&format!(".{ext}")) {
        name = format!("{name}.{ext}");
    }
    name
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub async fn fetch_bytes(url: &str) -> Result<Vec<u8>> {
    let r = client().get(url).send().await?.error_for_status()?;
    Ok(r.bytes().await?.to_vec())
}

pub fn parse_page(html: &str, base_url: &str) -> WebPage {
    let doc = Html::parse_document(html);

    let meta = |prop: &str| -> Option<String> {
        let sel = Selector::parse(&format!(r#"meta[property="{prop}"], meta[name="{prop}"]"#)).ok()?;
        doc.select(&sel).next()?.value().attr("content").map(|s| s.trim().to_string())
    };
    let og_image = meta("og:image");
    let title = meta("og:title").unwrap_or_else(|| {
        let sel = Selector::parse("title").unwrap();
        doc.select(&sel).next().map(|t| t.text().collect::<String>().trim().to_string()).unwrap_or_default()
    });

    // 1. schema.org JSON-LD
    let sel = Selector::parse(r#"script[type="application/ld+json"]"#).unwrap();
    for script in doc.select(&sel) {
        let raw = script.text().collect::<String>();
        let Ok(v) = serde_json::from_str::<Value>(raw.trim()) else { continue };
        if let Some(recipe) = find_recipe(&v) {
            let text = recipe_json_to_text(recipe);
            let image = json_image(recipe.get("image")).or(og_image.clone());
            return WebPage {
                text,
                image_url: image.map(|u| absolutize(&u, base_url)),
                title,
                structured: true,
            };
        }
    }

    // 2. Plain page text, preferring the article body.
    let mut text = String::new();
    for candidate in ["[itemtype*='schema.org/Recipe']", "article", "main", "body"] {
        let sel = Selector::parse(candidate).unwrap();
        if let Some(el) = doc.select(&sel).next() {
            let mut t = String::new();
            walk(*el, &mut t);
            let t = crate::extract::tidy(&t);
            if t.len() > 200 {
                text = t;
                break;
            }
        }
    }
    if !title.is_empty() {
        text = format!("{title}\n\n{text}");
    }
    // Keep the AI prompt a reasonable size.
    if text.chars().count() > 15000 {
        text = text.chars().take(15000).collect();
    }
    WebPage { text, image_url: og_image.map(|u| absolutize(&u, base_url)), title, structured: false }
}

/// Text of an HTML document with sensible line breaks.
pub fn html_to_text(html: &str) -> String {
    let doc = Html::parse_document(html);
    let mut out = String::new();
    walk(doc.tree.root(), &mut out);
    crate::extract::tidy(&out)
}

const SKIP: &[&str] = &["script", "style", "noscript", "nav", "header", "footer", "aside", "form", "svg", "iframe", "button"];
const BLOCK: &[&str] = &[
    "p", "div", "section", "article", "li", "ul", "ol", "h1", "h2", "h3", "h4", "h5", "h6", "tr", "table", "blockquote", "pre", "figure", "dd", "dt",
];

fn walk(node: NodeRef<Node>, out: &mut String) {
    match node.value() {
        Node::Text(t) => out.push_str(t),
        Node::Element(e) => {
            let n = e.name();
            if SKIP.contains(&n) {
                return;
            }
            let block = BLOCK.contains(&n);
            if block || n == "br" { out.push('\n'); }
            if n == "li" { out.push_str("- "); }
            for c in node.children() { walk(c, out); }
            if block { out.push('\n'); }
            if n == "td" || n == "th" { out.push(' '); }
        }
        _ => {
            for c in node.children() { walk(c, out); }
        }
    }
}

fn is_recipe_type(v: &Value) -> bool {
    match v.get("@type") {
        Some(Value::String(s)) => s == "Recipe",
        Some(Value::Array(a)) => a.iter().any(|x| x.as_str() == Some("Recipe")),
        _ => false,
    }
}

fn find_recipe(v: &Value) -> Option<&Value> {
    match v {
        Value::Object(map) => {
            if is_recipe_type(v) {
                return Some(v);
            }
            if let Some(g) = map.get("@graph") {
                if let Some(r) = find_recipe(g) { return Some(r); }
            }
            map.get("mainEntity").and_then(find_recipe)
        }
        Value::Array(items) => items.iter().find_map(find_recipe),
        _ => None,
    }
}

/// Strip any HTML inside JSON-LD strings and decode entities.
fn clean(s: &str) -> String {
    let frag = Html::parse_fragment(s);
    frag.root_element().text().collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ")
}

fn as_text(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => clean(s),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Array(a)) => a.iter().map(|x| as_text(Some(x))).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", "),
        Some(Value::Object(o)) => as_text(o.get("name").or(o.get("text"))),
        _ => String::new(),
    }
}

/// "PT1H20M" -> "1 hr 20 min"
fn duration(s: &str) -> String {
    let re = regex::Regex::new(r"(?i)P(?:(\d+)D)?T?(?:(\d+)H)?(?:(\d+)M)?").unwrap();
    let Some(c) = re.captures(s) else { return s.to_string() };
    let mut parts = vec![];
    if let Some(d) = c.get(1) { parts.push(format!("{} day", d.as_str())); }
    if let Some(h) = c.get(2) { parts.push(format!("{} hr", h.as_str())); }
    if let Some(m) = c.get(3) { if m.as_str() != "0" { parts.push(format!("{} min", m.as_str())); } }
    if parts.is_empty() { s.to_string() } else { parts.join(" ") }
}

fn json_image(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => Some(s.clone()),
        Value::Array(a) => a.iter().find_map(|x| json_image(Some(x))),
        Value::Object(o) => o.get("url").and_then(|u| u.as_str()).map(String::from),
        _ => None,
    }
}

fn instructions(v: Option<&Value>, out: &mut Vec<String>) {
    match v {
        Some(Value::String(s)) => {
            for line in clean_lines(s) { out.push(line); }
        }
        Some(Value::Array(a)) => {
            for x in a { instructions(Some(x), out); }
        }
        Some(Value::Object(o)) => {
            let t = o.get("@type").and_then(|t| t.as_str()).unwrap_or("");
            if t == "HowToSection" {
                let name = as_text(o.get("name"));
                if !name.is_empty() { out.push(format!("### {name}")); }
                instructions(o.get("itemListElement"), out);
            } else {
                let txt = as_text(o.get("text").or(o.get("name")));
                if !txt.is_empty() { out.push(txt); }
            }
        }
        _ => {}
    }
}

fn clean_lines(s: &str) -> Vec<String> {
    // Some sites put all steps in one string separated by newlines or <br>.
    let s = s.replace("<br>", "\n").replace("<br/>", "\n").replace("<br />", "\n");
    s.lines().map(clean).filter(|l| !l.is_empty()).collect()
}

fn recipe_json_to_text(r: &Value) -> String {
    let mut t = vec![as_text(r.get("name"))];
    let desc = as_text(r.get("description"));
    if !desc.is_empty() { t.push(desc); }
    t.push(String::new());
    for (key, label) in [("recipeYield", "Yield"), ("prepTime", "Prep time"), ("cookTime", "Cook time"), ("totalTime", "Total time")] {
        let mut v = as_text(r.get(key));
        if key.ends_with("Time") { v = duration(&v); }
        if !v.is_empty() { t.push(format!("{label}: {v}")); }
    }
    for (key, label) in [("recipeCategory", "Category"), ("recipeCuisine", "Cuisine"), ("keywords", "Keywords")] {
        let v = as_text(r.get(key));
        if !v.is_empty() { t.push(format!("{label}: {v}")); }
    }
    t.push(String::new());
    t.push("Ingredients".into());
    if let Some(Value::Array(items)) = r.get("recipeIngredient").or(r.get("ingredients")) {
        for i in items { t.push(format!("- {}", as_text(Some(i)))); }
    }
    t.push(String::new());
    t.push("Instructions".into());
    let mut steps = vec![];
    instructions(r.get("recipeInstructions"), &mut steps);
    let mut n = 0;
    for s in steps {
        if s.starts_with("###") {
            t.push(s);
        } else {
            n += 1;
            t.push(format!("{n}. {s}"));
        }
    }
    t.join("\n")
}

fn absolutize(u: &str, base: &str) -> String {
    reqwest::Url::parse(base).and_then(|b| b.join(u)).map(|x| x.to_string()).unwrap_or_else(|_| u.to_string())
}


#[cfg(test)]
mod fetch_tests {
    use super::*;

    #[test]
    fn files_are_recognised() {
        assert_eq!(file_kind("text/html; charset=utf-8", b"<!DOCTYPE html>"), None);
        assert_eq!(file_kind("application/octet-stream", b"%PDF-1.4 ..."), Some("pdf"));
        assert_eq!(file_kind("application/pdf", b"xx"), Some("pdf"));
        assert_eq!(file_kind("", b"\xFF\xD8\xFF\xE0"), Some("jpg"));
        let u = reqwest::Url::parse("https://static1.squarespace.com/static/x/t/y/1644818253333/Poulet+au+Vinaigre.pdf").unwrap();
        assert_eq!(file_name(&u, "pdf"), "Poulet au Vinaigre.pdf");
        let u = reqwest::Url::parse("https://example.com/files/").unwrap();
        assert_eq!(file_name(&u, "pdf"), "download.pdf");
        let u = reqwest::Url::parse("https://example.com/Cr%C3%AApes").unwrap();
        assert_eq!(file_name(&u, "jpg"), "Crêpes.jpg");
    }
}

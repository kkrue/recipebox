//! Talks to Ollama. Two jobs:
//!   1. read the text off a photo/scan (vision model)
//!   2. turn raw recipe text into the standard format + tags (text model)
//! If Ollama isn't running, `structure` falls back to a simple rule-based parser
//! so ingestion still works, just with less clever tagging.

use anyhow::{anyhow, bail, Result};
use base64::Engine;
use serde_json::{json, Value};
use std::time::Duration;

use crate::model::{Draft, Fact};

#[derive(Clone)]
pub struct Ai {
    pub url: String,
    http: reqwest::Client,
    caps: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, Vec<String>>>>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct ModelInfo {
    pub name: String,
    pub caps: Vec<String>,
}

impl ModelInfo {
    pub fn has(&self, c: &str) -> bool {
        self.caps.iter().any(|x| x == c)
    }
}

/// For old Ollama versions that don't report capabilities.
fn guess_caps(name: &str) -> Vec<String> {
    let n = name.to_lowercase();
    if ["embed", "flux", "stable-diffusion", "sdxl", "whisper", "z-image", "x/"].iter().any(|k| n.contains(k)) {
        return vec![];
    }
    let mut c = vec!["completion".to_string()];
    if ["vision", "llava", "moondream", "minicpm-v", "qwen2.5vl", "qwen3-vl", "qwen3.5", "qwen3.6", "qwen4", "gemma3", "gemma4", "bakllava"].iter().any(|k| n.contains(k)) {
        c.push("vision".into());
    }
    c
}

/// What vision models are asked to do with a photo of a recipe.
pub const TRANSCRIBE: &str = "This is a photo or scan of a recipe. Transcribe ALL of its text exactly, top to bottom, keeping line breaks. Include the title, ingredient amounts, and every step. Output only the transcribed text.";

pub const SYSTEM: &str = r####"You turn recipe documents into a standard recipe card. Reply with JSON only.

Rules:
- Copy ingredient amounts, ingredient names, temperatures and steps faithfully. NEVER invent ingredients, steps, times, temperatures or yields. If the document has no instructions, instructions must be an empty string; do not write your own. Recipes from family members are often incomplete on purpose.
- Keep the author's personal remarks (for example "(I think this is the secret)" or "I put this in the microwave for 55 sec"): leave them on the ingredient line they belong to, or put them in notes. Fix obvious OCR/PDF glitches (broken words, stray page headers, repeated titles) but keep the author's wording.
- title: the recipe's name in Title Case. If the document has no title, make one from the file name (e.g. "egg_bread.doc" -> "Egg Bread").
- description: one short line under the title, e.g. "A cinnamon-pecan coated cookie • Makes approximately 20 cookies". Use the document's own if it has one. Never just repeat the title.
- category: the kind of dish, one or two words. Prefer one of: Cookies, Cakes, Bars, Pies & Tarts, Breads, Desserts, Candy, Breakfast, Appetizers, Soups & Stews, Salads, Main Dishes, Side Dishes, Vegetables, Pasta, Sauces & Condiments, Beverages, Preserves, Snacks, Casseroles. Use something else only if none fit.
- cuisine: the ethnic or regional style if the recipe clearly has one (Italian, Chinese, Mexican, Cajun, German, Indian, Greek, Thai, Polish...). Dishes that come from a cuisine count even when Americanized: lasagna, manicotti, and spaghetti are Italian; enchiladas and tacos are Mexican; chow mein is Chinese. Empty string for ordinary American/home-style dishes with no particular origin (meatloaf, egg bread, pumpkin pie).
- tags: 3 to 8 lowercase search keywords: main ingredients, method (baked, grilled, slow cooker, no-bake), occasion (christmas, thanksgiving), diet (vegetarian, gluten-free) when obvious.
- facts: short label/value pairs that the recipe actually states, such as Oven, Prep time, Cook time, Baking time, Total time, Yield, Servings. Leave out anything not stated; never use values like "not specified". Empty list if none.
- ingredients: plain text, one ingredient per line starting with "- ". If the recipe groups them (e.g. dough / filling / frosting), put "### Group Name" on its own line before each group.
- instructions: numbered lines "1. ...", "2. ...". If a step has a short lead-in title, write it as "**Cream butter and sugar.** In a mixing bowl...". If the recipe has sections, "### Section" lines may separate them.
- notes: tips, variations, storage, or source remarks from the document. Empty string if none.
- If the document starts with "Take only this recipe", do exactly that: the card is for that recipe alone, and everything that belongs to the others is left out.
- is_recipe: false if the text is not a recipe at all."####;

/// Asked first, on its own: small models lose track if it's part of the big job.
pub const LIST: &str = r####"You look through a document and list the recipes in it. Reply with JSON only: {"titles": [...]}.

- One title for each complete, separate recipe, in order, copied as printed.
- A recipe has its own title and its own ingredient list. Two facing cookbook pages, or a sheet of family recipes, may hold two or more.
- Most documents hold just one recipe: then list just that one.
- Parts of a dish are not recipes: its sauce, dough, filling, frosting, topping, garnish. Neither are variations, tips, nutrition notes, chapter names, or dishes that are only mentioned."####;

pub fn list_schema() -> Value {
    json!({"type": "object", "properties": {"titles": {"type": "array", "items": {"type": "string"}}}, "required": ["titles"], "additionalProperties": false})
}

/// The reply to LIST, without repeats. Empty if it made no sense.
pub fn titles_from_reply(reply: &str) -> Vec<String> {
    let reply = strip_thinking(reply);
    let (Some(a), Some(b)) = (reply.find('{'), reply.rfind('}')) else { return vec![] };
    let v: Value = serde_json::from_str(reply.get(a..=b).unwrap_or("")).unwrap_or_default();
    let mut seen: Vec<String> = vec![];
    v["titles"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| t.as_str())
        .map(|t| t.trim().to_string())
        .filter(|t| {
            let k = crate::engine::title_key(t);
            let new = !k.is_empty() && !seen.contains(&k);
            seen.push(k);
            new
        })
        .collect()
}

/// Several recipes on one card, each under its own heading.
pub fn together(all: &[Draft]) -> Draft {
    let mut d = all[0].clone();
    let join = |f: fn(&Draft) -> &str| all.iter().filter(|x| !f(x).trim().is_empty()).map(|x| format!("### {}\n{}", x.title, f(x))).collect::<Vec<_>>().join("\n\n");
    d.title = all.iter().map(|x| x.title.as_str()).collect::<Vec<_>>().join(" / ");
    d.description.clear();
    d.facts.clear();
    for x in all {
        d.facts.extend(x.facts.iter().map(|f| Fact { label: format!("{}, {}", x.title, f.label), value: f.value.clone() }));
        d.tags.extend(x.tags.iter().filter(|t| !all[0].tags.contains(t)).cloned());
    }
    d.ingredients = join(|x| &x.ingredients);
    // Steps keep counting from one recipe to the next, so each has its own number.
    let mut n = 0;
    d.instructions = join(|x| &x.instructions)
        .lines()
        .map(|l| match l.split_once(['.', ')']) {
            Some((num, rest)) if !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()) => {
                n += 1;
                format!("{n}.{rest}")
            }
            _ => l.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n");
    d.notes = join(|x| &x.notes);
    d
}

/// First line of a document that holds several recipes, once it's settled
/// which one this is. Kept with the text, so Re-run AI takes the same one.
const ONLY: &str = "Take only this recipe from the document below, and ignore the others: ";

pub fn only(title: &str, text: &str) -> String {
    format!("{ONLY}{}\n\n{}", title.replace('\n', " "), whole(text))
}

/// The document without that line.
pub fn whole(text: &str) -> &str {
    if is_only(text) { text.split_once("\n\n").map_or("", |t| t.1) } else { text }
}

pub fn is_only(text: &str) -> bool {
    text.starts_with(ONLY)
}

pub fn schema() -> Value {
    json!({
      "type": "object",
      "properties": {
        "is_recipe": {"type": "boolean"},
        "title": {"type": "string"},
        "description": {"type": "string"},
        "category": {"type": "string"},
        "cuisine": {"type": "string"},
        "tags": {"type": "array", "items": {"type": "string"}},
        "facts": {"type": "array", "items": {"type": "object",
            "properties": {"label": {"type": "string"}, "value": {"type": "string"}},
            "required": ["label", "value"], "additionalProperties": false}},
        "ingredients": {"type": "string"},
        "instructions": {"type": "string"},
        "notes": {"type": "string"}
      },
      "required": ["is_recipe", "title", "description", "category", "cuisine", "tags", "facts", "ingredients", "instructions", "notes"],
      "additionalProperties": false
    })
}

impl Ai {
    pub fn new(url: &str) -> Self {
        Self {
            url: url.trim_end_matches('/').to_string(),
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(900)) // local models can be slow
                .build()
                .expect("http client"),
            caps: Default::default(),
        }
    }

    /// Installed models with what each can do ("completion", "vision", ...),
    /// or an error if Ollama isn't reachable. Capabilities come from
    /// /api/show; they're cached since they never change for a given model.
    pub async fn models(&self) -> Result<Vec<ModelInfo>> {
        let v: Value = self
            .http
            .get(format!("{}/api/tags", self.url))
            .timeout(Duration::from_secs(3))
            .send()
            .await?
            .json()
            .await?;
        let names: Vec<String> = v["models"]
            .as_array()
            .map(|a| a.iter().filter_map(|m| m["name"].as_str().map(String::from)).collect())
            .unwrap_or_default();
        let mut out = vec![];
        for name in names {
            let cached = self.caps.lock().unwrap().get(&name).cloned();
            let caps = match cached {
                Some(c) => c,
                None => {
                    let c = self.show_caps(&name).await.unwrap_or_else(|| guess_caps(&name));
                    self.caps.lock().unwrap().insert(name.clone(), c.clone());
                    c
                }
            };
            out.push(ModelInfo { name, caps });
        }
        Ok(out)
    }

    /// Download a model through Ollama, reporting progress (0-100) as it goes.
    pub async fn pull(&self, model: &str, progress: impl Fn(u8, &str)) -> Result<()> {
        let mut resp = self
            .http
            .post(format!("{}/api/pull", self.url))
            .json(&json!({ "model": model, "stream": true }))
            .timeout(Duration::from_secs(6 * 3600))
            .send()
            .await?;
        if !resp.status().is_success() {
            bail!("Ollama couldn't download {model} ({})", resp.status());
        }
        let mut buf = Vec::<u8>::new();
        while let Some(chunk) = resp.chunk().await? {
            buf.extend_from_slice(&chunk);
            while let Some(nl) = buf.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = buf.drain(..=nl).collect();
                let Ok(v) = serde_json::from_slice::<Value>(&line) else { continue };
                if let Some(e) = v["error"].as_str() {
                    bail!("{e}");
                }
                let status = v["status"].as_str().unwrap_or("");
                let pct = match (v["completed"].as_f64(), v["total"].as_f64()) {
                    (Some(c), Some(t)) if t > 0.0 => (c / t * 100.0) as u8,
                    _ => 0,
                };
                progress(pct, status);
            }
        }
        self.caps.lock().unwrap().remove(model);
        Ok(())
    }

    async fn show_caps(&self, name: &str) -> Option<Vec<String>> {
        let v: Value = self
            .http
            .post(format!("{}/api/show", self.url))
            .json(&json!({ "model": name }))
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .ok()?
            .json()
            .await
            .ok()?;
        let caps: Vec<String> = v["capabilities"].as_array()?.iter().filter_map(|c| c.as_str().map(String::from)).collect();
        if caps.is_empty() { None } else { Some(caps) }
    }

    /// Use the configured model if it can do the job; otherwise the closest
    /// suitable one. Image generators and embedding models are never picked.
    pub fn pick(wanted: &str, installed: &[ModelInfo], vision: bool) -> Option<String> {
        let ok: Vec<&ModelInfo> = installed
            .iter()
            .filter(|m| m.has("completion") && (!vision || m.has("vision")))
            .collect();
        if let Some(m) = ok.iter().find(|m| m.name == wanted) {
            return Some(m.name.clone());
        }
        let base = |n: &str| n.split(':').next().unwrap_or(n).to_string();
        if let Some(m) = ok.iter().find(|m| base(&m.name) == base(wanted)) {
            return Some(m.name.clone());
        }
        // Families known to follow instructions and produce JSON well, best
        // first (newer Qwen and Gemma also read images well).
        let prefer = ["qwen4", "qwen3.6", "qwen3.5", "gemma4", "qwen3", "gemma3", "llama3.1", "qwen2.5", "llama3.2", "mistral", "phi4", "llama3", "gpt-oss", "deepseek"];
        for fam in prefer {
            if let Some(m) = ok.iter().find(|m| base(&m.name).ends_with(fam) || base(&m.name).contains(fam)) {
                return Some(m.name.clone());
            }
        }
        ok.first().map(|m| m.name.clone())
    }

    async fn chat(&self, model: &str, messages: Value, format: Option<Value>) -> Result<String> {
        let mut body = json!({
            "model": model,
            "stream": false,
            "messages": messages,
            "options": {"temperature": 0.1, "num_ctx": 16384}
        });
        if let Some(f) = format.clone() {
            body["format"] = f;
        }
        // Models that "think" first (Qwen, DeepSeek...) don't need to for
        // reading a recipe: it only costs time. Only sent to models that think,
        // since others may reject it.
        let thinks = self.caps.lock().unwrap().get(model).is_some_and(|c| c.iter().any(|x| x == "thinking"));
        if thinks {
            body["think"] = json!(false);
        }
        let resp = self.http.post(format!("{}/api/chat", self.url)).json(&body).send().await?;
        let status = resp.status();
        let v: Value = resp.json().await.unwrap_or(Value::Null);
        if !status.is_success() {
            // Older Ollama versions don't accept a JSON schema; retry with plain JSON mode.
            if format.as_ref().is_some_and(|f| f.is_object()) {
                body["format"] = json!("json");
                let v2: Value = self.http.post(format!("{}/api/chat", self.url)).json(&body).send().await?.json().await?;
                return v2["message"]["content"].as_str().map(String::from).ok_or_else(|| anyhow!("Ollama: {}", v2));
            }
            bail!("Ollama error {status}: {}", v["error"].as_str().unwrap_or(""));
        }
        v["message"]["content"].as_str().map(String::from).ok_or_else(|| anyhow!("Ollama gave no reply"))
    }

    /// Read the text off a photo or scan of a recipe.
    pub async fn transcribe_image(&self, model: &str, bytes: &[u8]) -> Result<String> {
        let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
        let msgs = json!([{
            "role": "user",
            "content": TRANSCRIBE,
            "images": [b64]
        }]);
        let t = self.chat(model, msgs, None).await?;
        if t.trim().len() < 20 {
            bail!("The vision model couldn't read any text in that image.");
        }
        Ok(t)
    }

    /// The titles of the recipes in a document.
    pub async fn list(&self, model: &str, text: &str) -> Result<Vec<String>> {
        let msgs = json!([{"role": "system", "content": LIST}, {"role": "user", "content": format!("Document:\n\n{text}")}]);
        Ok(titles_from_reply(&self.chat(model, msgs, Some(list_schema())).await?))
    }

    /// Raw text -> standard recipe card.
    pub async fn structure(&self, model: &str, text: &str, file_name: &str) -> Result<Draft> {
        let msgs = json!([
            {"role": "system", "content": SYSTEM},
            {"role": "user", "content": format!("File name: {file_name}\n\nRecipe document:\n\n{text}")}
        ]);
        let reply = self.chat(model, msgs, Some(schema())).await?;
        draft_from_reply(&reply, text, file_name)
    }
}

/// The AI's JSON reply -> a cleaned-up recipe card. Shared by every AI provider.
pub fn draft_from_reply(reply: &str, text: &str, file_name: &str) -> Result<Draft> {
    let reply = strip_thinking(reply);
        let v: Value = serde_json::from_str(reply.trim())
            .or_else(|_| {
                // Some models wrap JSON in prose or ``` fences; grab the outermost object.
                let (a, b) = (reply.find('{'), reply.rfind('}'));
                match (a, b) {
                    (Some(a), Some(b)) if b > a => serde_json::from_str(&reply[a..=b]),
                    _ => serde_json::from_str::<Value>("x"),
                }
            })
            .map_err(|_| anyhow!("The AI reply wasn't valid JSON"))?;
        if v["is_recipe"] == json!(false) && v["ingredients"].as_str().unwrap_or("").trim().is_empty() {
            bail!("The AI says this doesn't look like a recipe.");
        }
        let s = |k: &str| v[k].as_str().unwrap_or("").trim().to_string();
        let mut d = Draft {
            title: s("title"),
            description: s("description"),
            category: s("category"),
            cuisine: s("cuisine"),
            tags: v["tags"].as_array().map(|a| a.iter().filter_map(|t| t.as_str().map(|x| x.trim().to_lowercase())).collect()).unwrap_or_default(),
            facts: v["facts"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|f| Fact { label: f["label"].as_str().unwrap_or("").trim().into(), value: f["value"].as_str().unwrap_or("").trim().into() })
                        .filter(|f| !f.label.is_empty() && !f.value.is_empty())
                        .filter(|f| {
                            let v = f.value.to_lowercase();
                            !["not specified", "not stated", "unknown", "n/a", "none", "not given", "varies", "-"].iter().any(|x| v == *x || v.starts_with("not "))
                        })
                        .collect()
                })
                .unwrap_or_default(),
            ingredients: s("ingredients"),
            instructions: s("instructions"),
            notes: s("notes"),
        };
        if d.description.eq_ignore_ascii_case(&d.title) {
            d.description.clear();
        }
        d.ingredients = join_wrapped(&d.ingredients, |l| l.starts_with(['-', '*', '•', '#']));
        d.instructions = join_wrapped(&d.instructions, |l| l.starts_with('#') || l.split_once(['.', ')']).is_some_and(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())));
        // A heading that only says what the list is (the card has its own).
        let plain = |t: &str| {
            let bare = |l: &str| l.starts_with('#') && ["ingredients", "instructions", "directions", "method", "steps"].contains(&l.trim_matches(['#', ' ', ':', '*']).to_lowercase().as_str());
            t.lines().filter(|l| !bare(l)).collect::<Vec<_>>().join("\n").trim().to_string()
        };
        d.ingredients = plain(&d.ingredients);
        d.instructions = plain(&d.instructions);
        // Models sometimes say "American" or "None" for plain home cooking.
        if ["none", "n/a", "american", "general", "unknown", "home-style"].contains(&d.cuisine.to_lowercase().as_str()) {
            d.cuisine.clear();
        }
        if d.title.is_empty() {
            d.title = basic_parse(text, file_name).title;
        }
        Ok(d)
}

// ---------------------------------------------------------------------------
// Fallback: no AI. Finds the title and the Ingredients / Instructions sections
// by their headings and guesses a category from keywords.
// ---------------------------------------------------------------------------

pub fn basic_parse(text: &str, file_name: &str) -> Draft {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let is_ing = |l: &str| regex::Regex::new(r"(?i)^(ingredients?)\s*:?$").unwrap().is_match(l);
    let is_dir = |l: &str| regex::Regex::new(r"(?i)^(instructions|directions|method|preparation|steps|procedure)\s*:?$").unwrap().is_match(l);

    // Title: first line; if the next line repeats it (page header + title), take the nicer one.
    let mut start = 0;
    let mut title = lines.first().map(|s| s.to_string()).unwrap_or_else(|| "Untitled Recipe".into());
    if lines.len() > 1 && lines[1].eq_ignore_ascii_case(&title) {
        title = lines[1].to_string();
        start = 1;
    }
    if let Some((k, v)) = title.split_once(':') {
        if ["title", "recipe", "name"].contains(&k.trim().to_lowercase().as_str()) && !v.trim().is_empty() {
            title = v.trim().to_string();
        }
    }
    // A first line that's an ingredient or a long sentence isn't a title;
    // fall back to the file name ("egg_bread.doc" -> "Egg Bread").
    let looks_like_title = !title.starts_with(|c: char| c.is_ascii_digit() || "½¼¾⅓⅔*-•".contains(c)) && title.len() <= 80;
    if !looks_like_title {
        let stem = file_name.rsplit('/').next().unwrap_or(file_name);
        let stem = stem.rsplit_once('.').map(|(a, _)| a).unwrap_or(stem).replace(['_', '-'], " ");
        if !stem.trim().is_empty() && !stem.starts_with("pasted") && !stem.starts_with("upload") {
            title = stem.trim().to_string();
            start = usize::MAX; // no line was used as the title
        }
    }
    if title.chars().all(|c| !c.is_lowercase()) || title.chars().all(|c| !c.is_uppercase()) {
        title = title_case(&title);
    }

    let ing_at = lines.iter().position(|l| is_ing(l));
    let dir_at = lines.iter().position(|l| is_dir(l));
    let description = if start == usize::MAX {
        String::new()
    } else {
        lines.get(start + 1).filter(|l| Some(start + 1) != ing_at && l.len() < 140).map(|s| s.to_string()).unwrap_or_default()
    };

    let ing_lines: &[&str] = match (ing_at, dir_at) {
        (Some(a), Some(b)) if b > a => &lines[a + 1..b],
        (Some(a), _) => &lines[a + 1..],
        (None, None) if start == usize::MAX => &lines[..],
        _ => &[],
    };
    let dir_lines: &[&str] = match dir_at { Some(b) => &lines[b + 1..], None => &[] };

    let bullet = regex::Regex::new(r"^[•\-\*·▪◦]\s*").unwrap();
    let qty = regex::Regex::new(r"^[\d½¼¾⅓⅔⅛]").unwrap();
    let mut ingredients = vec![];
    for (i, l) in ing_lines.iter().enumerate() {
        if bullet.is_match(l) || qty.is_match(l) {
            ingredients.push(format!("- {}", bullet.replace(l, "")));
        } else {
            let next_is_item = ing_lines.get(i + 1).is_some_and(|n| bullet.is_match(n) || qty.is_match(n));
            if next_is_item && l.len() < 50 {
                if !ingredients.is_empty() { ingredients.push(String::new()); }
                ingredients.push(format!("### {}", l.trim_end_matches(':')));
            } else {
                ingredients.push(format!("- {l}"));
            }
        }
    }

    // Steps: join wrapped lines back to their numbered step, then renumber.
    let num = regex::Regex::new(r"^(\d+)[\.\)]\s*").unwrap();
    let mut steps: Vec<String> = vec![];
    for l in dir_lines {
        if num.is_match(l) || steps.is_empty() {
            steps.push(num.replace(l, "").to_string());
        } else if let Some(last) = steps.last_mut() {
            last.push(' ');
            last.push_str(l);
        }
    }
    // A step number alone on its line (common in PDFs) leaves an empty step.
    steps.retain(|s| !s.trim().is_empty());
    let instructions = steps.iter().enumerate().map(|(i, s)| format!("{}. {}", i + 1, s.trim())).collect::<Vec<_>>().join("\n");

    let lower = text.to_lowercase();
    let mut facts = vec![];
    if let Some(c) = regex::Regex::new(r"(\d{3})\s*°?\s*F\b").unwrap().captures(text) {
        facts.push(Fact { label: "Oven".into(), value: format!("{}°F", &c[1]) });
    }
    if let Some(c) = regex::Regex::new(r"(?i)\b(?:makes|yield:?|serves)\s+(?:about\s+|approximately\s+)?([^\n.•]{1,40})").unwrap().captures(text) {
        facts.push(Fact { label: "Yield".into(), value: c[1].trim().to_string() });
    }

    // Category: look in the title first, then the whole text; whole words only
    // (so "breadcrumbs" doesn't make meatballs a bread).
    let cats: &[(&str, &str)] = &[
        ("cookie", "Cookies"), ("brownie", "Bars"), ("bar", "Bars"), ("cupcake", "Cakes"), ("cake", "Cakes"),
        ("pie", "Pies & Tarts"), ("tart", "Pies & Tarts"), ("bread", "Breads"), ("muffin", "Breads"), ("biscuit", "Breads"),
        ("soup", "Soups & Stews"), ("stew", "Soups & Stews"), ("chili", "Soups & Stews"), ("salad", "Salads"),
        ("fudge", "Candy"), ("candy", "Candy"), ("pancake", "Breakfast"), ("casserole", "Casseroles"),
        ("meatball", "Main Dishes"), ("sauce", "Sauces & Condiments"), ("jam", "Preserves"), ("pickle", "Preserves"), ("pasta", "Pasta"),
    ];
    let find_cat = |hay: &str| {
        cats.iter()
            .find(|(k, _)| regex::Regex::new(&format!(r"\b{k}s?\b")).unwrap().is_match(hay))
            .map(|(_, v)| v.to_string())
    };
    let category = find_cat(&title.to_lowercase()).or_else(|| find_cat(&lower)).unwrap_or_default();

    let cuisine = [
        "italian", "chinese", "mexican", "german", "french", "indian", "greek", "thai", "japanese", "korean",
        "polish", "cajun", "creole", "irish", "swedish", "norwegian", "vietnamese", "spanish", "czech", "hungarian",
    ]
    .iter()
    .find(|c| lower.contains(*c))
    .map(|c| title_case(c))
    .unwrap_or_default();

    let mut tags: Vec<String> = vec![];
    if !category.is_empty() { tags.push(category.to_lowercase()); }
    for k in ["chocolate", "cinnamon", "pecan", "peanut butter", "chicken", "beef", "pork", "apple", "pumpkin", "lemon", "christmas", "slow cooker", "no-bake"] {
        if lower.contains(k) { tags.push(k.into()); }
    }

    Draft {
        title,
        description,
        category,
        cuisine,
        tags,
        facts,
        ingredients: ingredients.join("\n"),
        instructions,
        notes: if ing_at.is_none() && dir_at.is_none() && start != usize::MAX { text.to_string() } else { String::new() },
    }
}

/// Re-join lines that were wrapped mid-item (common in old documents):
/// any line that doesn't start a new item is appended to the one before.
fn join_wrapped(text: &str, starts_item: impl Fn(&str) -> bool) -> String {
    let mut out: Vec<String> = vec![];
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() {
            out.push(String::new());
        } else if starts_item(t) || out.last().is_none_or(|l| l.is_empty()) {
            out.push(t.to_string());
        } else {
            let last = out.last_mut().unwrap();
            last.push(' ');
            last.push_str(t);
        }
    }
    out.join("\n").trim().to_string()
}

fn title_case(s: &str) -> String {
    s.split_whitespace()
        .map(|w| {
            let w = w.to_lowercase();
            let mut c = w.chars();
            match c.next() { Some(f) => f.to_uppercase().collect::<String>() + c.as_str(), None => String::new() }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

// ---------------------------------------------------------------------------
// Step-by-step photos: which step does each photo on a scanned page show?
// ---------------------------------------------------------------------------

/// The recipe's steps, in the order (and with the numbers) the app shows them:
/// section headings ("# ...") don't count, leading "3." numbers are dropped.
pub fn steps(instructions: &str) -> Vec<String> {
    instructions
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let digits = l.chars().take_while(|c| c.is_ascii_digit()).count();
            let rest = &l[digits..];
            match rest.strip_prefix('.').or_else(|| rest.strip_prefix(')')) {
                Some(r) if digits > 0 => r.trim_start().to_string(),
                _ => l.to_string(),
            }
        })
        .collect()
}

/// Some local servers pass a model's thinking along in the reply, wrapped in
/// <think>...</think>. Drop it.
pub fn strip_thinking(reply: &str) -> &str {
    match reply.rfind("</think>") {
        Some(i) => &reply[i + "</think>".len()..],
        None => reply,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_that_say_nothing_are_dropped() {
        let d = draft_from_reply(r####"{"title":"Soup","ingredients":"### Ingredients\n- 1 leek\n### Topping\n- 1 chive","instructions":"## Method:\n1. Boil."}"####, "", "").unwrap();
        assert_eq!(d.ingredients, "- 1 leek\n### Topping\n- 1 chive");
        assert_eq!(d.instructions, "1. Boil.");
        assert_eq!(whole(&only("Soup", &only("Stew", "text\n\nmore"))), "text\n\nmore");
    }

    #[test]
    fn titles_are_listed_once() {
        assert_eq!(titles_from_reply(r#"Sure! {"titles": ["Lemon Rice", " The Lemon Rice ", "", "Mint Chutney"]}"#), ["Lemon Rice", "Mint Chutney"]);
        assert!(titles_from_reply("no idea").is_empty());
    }

    #[test]
    fn together_keeps_everything_and_counts_on() {
        let d = |t: &str, i: &str, s: &str| Draft { title: t.into(), ingredients: i.into(), instructions: s.into(), ..Default::default() };
        let all = together(&[d("Rice", "- 1 cup rice", "1. Boil.\n2. Drain."), d("Chutney", "- 1 bunch mint", "1. Grind.")]);
        assert_eq!(all.title, "Rice / Chutney");
        assert_eq!(all.ingredients, "### Rice\n- 1 cup rice\n\n### Chutney\n- 1 bunch mint");
        assert_eq!(all.instructions, "### Rice\n1. Boil.\n2. Drain.\n\n### Chutney\n3. Grind.");
    }
}

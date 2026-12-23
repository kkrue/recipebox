//! Cloud AI: Google Gemini and Anthropic Claude, as alternatives to Ollama for
//! computers without a local model. Both get the same instructions and the same
//! JSON recipe format as Ollama (see ai.rs), and both can read photos.
//! Calls cost money (a fraction of a cent per recipe), so nothing here runs
//! unless the user picked the provider in Settings and gave an API key.

use anyhow::{anyhow, bail, Result};
use base64::Engine;
use serde_json::{json, Value};
use std::time::Duration;

use crate::ai::{self, SYSTEM, TRANSCRIBE};
use crate::model::Draft;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    Gemini,
    Claude,
    /// OpenAI's ChatGPT models, through the same OpenAI-style API as Local.
    OpenAI,
    /// Any local server with an OpenAI-style API: LM Studio, llama.cpp's
    /// llama-server, mlx-lm, vLLM, Jan...
    Local,
}

impl Provider {
    pub fn from_setting(s: &str) -> Option<Self> {
        match s {
            "gemini" => Some(Self::Gemini),
            "claude" => Some(Self::Claude),
            "openai" => Some(Self::OpenAI),
            "local" => Some(Self::Local),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Gemini => "Gemini",
            Self::Claude => "Claude",
            Self::OpenAI => "ChatGPT",
            Self::Local => "Local server",
        }
    }
}

#[derive(Clone)]
pub struct Cloud {
    pub provider: Provider,
    key: String,
    /// The local server's address (Local only), e.g. http://localhost:1234/v1
    url: String,
    http: reqwest::Client,
}

const GEMINI_URL: &str = "https://generativelanguage.googleapis.com/v1beta";
const CLAUDE_URL: &str = "https://api.anthropic.com/v1";
const OPENAI_URL: &str = "https://api.openai.com/v1";

/// The service address (overridable for testing).
fn base(p: Provider) -> String {
    let (var, default) = match p {
        Provider::Gemini => ("RECIPEBOX_GEMINI_URL", GEMINI_URL),
        Provider::Claude => ("RECIPEBOX_CLAUDE_URL", CLAUDE_URL),
        Provider::OpenAI => ("RECIPEBOX_OPENAI_URL", OPENAI_URL),
        Provider::Local => return String::new(), // set per Cloud, from Settings
    };
    std::env::var(var).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| default.to_string())
}
const CLAUDE_VERSION: &str = "2023-06-01";

impl Cloud {
    pub fn new(provider: Provider, key: &str) -> Self {
        Self {
            provider,
            key: key.trim().to_string(),
            // OpenAI talks the same API as local servers, at its own address.
            url: if provider == Provider::OpenAI { base(Provider::OpenAI) } else { String::new() },
            http: reqwest::Client::builder().timeout(Duration::from_secs(900)).build().expect("http client"),
        }
    }

    /// A local OpenAI-style server at `url` (the key is often not needed).
    pub fn local(url: &str, key: &str) -> Self {
        let mut c = Self::new(Provider::Local, key);
        let mut u = url.trim().trim_end_matches('/').to_string();
        if !u.contains("://") {
            u = format!("http://{u}");
        }
        // People paste the server's root; the API lives under /v1.
        if !u.ends_with("/v1") && !u.contains("/v1/") {
            u.push_str("/v1");
        }
        c.url = u;
        c
    }

    pub fn has_key(&self) -> bool {
        !self.key.is_empty()
    }

    /// Models this key can use for recipes, best guess first. Also serves as
    /// the "is the key good?" check.
    pub async fn models(&self) -> Result<Vec<String>> {
        if !self.has_key() && self.provider != Provider::Local {
            bail!("No API key entered.");
        }
        match self.provider {
            Provider::OpenAI => {
                let v = self.send(self.local_req(self.http.get(format!("{}/models", self.url))), Duration::from_secs(15), 0).await?;
                let mut names: Vec<String> = v["data"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|m| m["id"].as_str().map(String::from))
                    .filter(|n| openai_usable(n))
                    .collect();
                names.sort_by_key(|n| std::cmp::Reverse(openai_rank(n)));
                Ok(names)
            }
            Provider::Local => {
                let v = self.send(self.local_req(self.http.get(format!("{}/models", self.url))), Duration::from_secs(10), 0).await?;
                Ok(v["data"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|m| m["id"].as_str().map(String::from))
                    .filter(|n| !n.to_lowercase().contains("embed"))
                    .collect())
            }
            Provider::Gemini => {
                let v = self.send(self.http.get(format!("{}/models?pageSize=1000", base(Provider::Gemini))).header("x-goog-api-key", &self.key), Duration::from_secs(15), 0).await?;
                let mut names: Vec<String> = v["models"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|m| m["supportedGenerationMethods"].as_array().is_some_and(|a| a.iter().any(|x| x == "generateContent")))
                    .filter_map(|m| m["name"].as_str().map(|n| n.trim_start_matches("models/").to_string()))
                    .filter(|n| gemini_usable(n))
                    .collect();
                names.sort_by_key(|n| std::cmp::Reverse(gemini_rank(n)));
                names.dedup();
                Ok(names)
            }
            Provider::Claude => {
                let v = self.send(self.claude(self.http.get(format!("{}/models?limit=100", base(Provider::Claude)))), Duration::from_secs(15), 0).await?;
                // The API lists newest first; put the cheap Haiku models up top,
                // they're plenty for recipes.
                let mut names: Vec<String> = v["data"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str().map(String::from)).collect();
                names.sort_by_key(|n| if n.contains("haiku") { 0 } else if n.contains("sonnet") { 1 } else { 2 });
                Ok(names)
            }
        }
    }

    /// Raw text -> standard recipe card.
    pub async fn structure(&self, model: &str, text: &str, file_name: &str) -> Result<Draft> {
        let prompt = format!("File name: {file_name}\n\nRecipe document:\n\n{text}");
        ai::draft_from_reply(&self.ask(model, SYSTEM, &prompt, ai::schema()).await?, text, file_name)
    }

    /// The titles of the recipes in a document.
    pub async fn list(&self, model: &str, text: &str) -> Result<Vec<String>> {
        let reply = self.ask(model, ai::LIST, &format!("Document:\n\n{text}"), ai::list_schema()).await?;
        Ok(ai::titles_from_reply(&reply))
    }

    /// One question with a JSON answer.
    async fn ask(&self, model: &str, system: &str, prompt: &str, schema: Value) -> Result<String> {
        match self.provider {
            Provider::Gemini => {
                let body = json!({
                    "systemInstruction": {"parts": [{"text": system}]},
                    "contents": [{"role": "user", "parts": [{"text": prompt}]}],
                    "generationConfig": {
                        "responseMimeType": "application/json",
                        "responseJsonSchema": schema,
                        "temperature": 0.2
                    }
                });
                self.gemini(model, body).await
            }
            Provider::Local | Provider::OpenAI => {
                let msgs = json!([{"role": "system", "content": system}, {"role": "user", "content": prompt}]);
                self.local_chat(model, msgs, Some(schema)).await
            }
            Provider::Claude => {
                let body = json!({
                    "model": model,
                    "max_tokens": 8192,
                    "system": system,
                    "messages": [{"role": "user", "content": prompt}],
                    "output_config": {"format": {"type": "json_schema", "schema": schema}}
                });
                self.claude_message(body).await
            }
        }
    }

    /// Read the text off a photo or scan (JPEG bytes).
    pub async fn transcribe_image(&self, model: &str, jpeg: &[u8]) -> Result<String> {
        let b64 = base64::engine::general_purpose::STANDARD.encode(jpeg);
        let t = match self.provider {
            Provider::Gemini => {
                let body = json!({
                    "contents": [{"role": "user", "parts": [
                        {"inline_data": {"mime_type": "image/jpeg", "data": b64}},
                        {"text": TRANSCRIBE}
                    ]}]
                });
                self.gemini(model, body).await?
            }
            Provider::Claude => {
                let body = json!({
                    "model": model,
                    "max_tokens": 8192,
                    "messages": [{"role": "user", "content": [
                        {"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": b64}},
                        {"type": "text", "text": TRANSCRIBE}
                    ]}]
                });
                self.claude_message(body).await?
            }
            Provider::Local | Provider::OpenAI => {
                let msgs = json!([{"role": "user", "content": [
                    {"type": "image_url", "image_url": {"url": format!("data:image/jpeg;base64,{b64}")}},
                    {"type": "text", "text": TRANSCRIBE}
                ]}]);
                ai::strip_thinking(&self.local_chat(model, msgs, None).await?).trim().to_string()
            }
        };
        if t.trim().len() < 20 {
            bail!("{} couldn't read any text in that image.", self.provider.name());
        }
        Ok(t)
    }

    // ---------- plumbing ----------

    async fn gemini(&self, model: &str, body: Value) -> Result<String> {
        let req = self.http.post(format!("{}/models/{model}:generateContent", base(Provider::Gemini))).header("x-goog-api-key", &self.key).json(&body);
        let v = self.send(req, Duration::from_secs(150), 3).await?;
        let cand = &v["candidates"][0];
        let text: String = cand["content"]["parts"].as_array().into_iter().flatten().filter_map(|p| p["text"].as_str()).collect();
        if text.trim().is_empty() {
            let why = cand["finishReason"].as_str().or(v["promptFeedback"]["blockReason"].as_str()).unwrap_or("no reply");
            bail!("Gemini gave no answer ({why}).");
        }
        Ok(text)
    }

    async fn claude_message(&self, body: Value) -> Result<String> {
        let v = self.send(self.claude(self.http.post(format!("{}/messages", base(Provider::Claude))).json(&body)), Duration::from_secs(150), 3).await?;
        let text: String = v["content"].as_array().into_iter().flatten().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect();
        match v["stop_reason"].as_str() {
            Some("refusal") => bail!("Claude declined to process this document."),
            Some("max_tokens") if text.trim().is_empty() => bail!("Claude's answer was cut off."),
            _ => {}
        }
        if text.trim().is_empty() {
            bail!("Claude gave no answer.");
        }
        Ok(text)
    }

    /// OpenAI-style chat completion on a local server. Asks for JSON matching
    /// `schema` when given; servers that don't support that get asked again
    /// for plain JSON, then without a format. Thinking is switched off where
    /// the server understands the switch (llama.cpp, vLLM).
    async fn local_chat(&self, model: &str, messages: Value, schema: Option<Value>) -> Result<String> {
        let mut formats = vec![];
        if let Some(sc) = schema {
            formats.push(json!({"type": "json_schema", "json_schema": {"name": "recipe", "strict": true, "schema": sc}}));
            formats.push(json!({"type": "json_object"}));
        }
        formats.push(Value::Null);
        let mut last_err = None;
        for f in formats {
            let mut body = json!({"model": model, "messages": messages, "stream": false});
            // Local servers: steady answers, thinking off. OpenAI refuses the
            // thinking switch, and its newer models refuse a set temperature.
            if self.provider == Provider::Local {
                body["temperature"] = json!(0.1);
                body["chat_template_kwargs"] = json!({"enable_thinking": false});
            }
            if !f.is_null() {
                body["response_format"] = f;
            }
            let req = self.local_req(self.http.post(format!("{}/chat/completions", self.url)).json(&body));
            match self.send(req, Duration::from_secs(900), 1).await {
                Ok(v) => {
                    let text = v["choices"][0]["message"]["content"].as_str().unwrap_or("").to_string();
                    if text.trim().is_empty() {
                        bail!("{} gave no answer.", if self.provider == Provider::Local { "The local server" } else { self.provider.name() });
                    }
                    return Ok(text);
                }
                // A 400 usually means "I don't know that response_format": try the next.
                Err(e) if e.to_string().contains("400") || e.to_string().to_lowercase().contains("response_format") => last_err = Some(e),
                Err(e) => return Err(e),
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow!("The local server gave no answer.")))
    }

    fn local_req(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if self.key.is_empty() { req } else { req.bearer_auth(&self.key) }
    }

    fn claude(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        req.header("x-api-key", &self.key).header("anthropic-version", CLAUDE_VERSION)
    }

    /// Send, retrying when the service is busy (common on Gemini's free tier):
    /// rate limits (429), server trouble (5xx), timeouts and dropped connections
    /// get up to `retries` more tries, waiting longer each time (or as long as
    /// the service asks). Other errors come back at once, as a sentence a
    /// person can act on.
    async fn send(&self, req: reqwest::RequestBuilder, timeout: Duration, retries: usize) -> Result<Value> {
        const WAITS: [u64; 3] = [5, 20, 45];
        let mut attempt = 0;
        loop {
            let this = req.try_clone().ok_or_else(|| anyhow!("internal: request can't be repeated"))?;
            match self.send_once(this, timeout).await {
                Ok(v) => return Ok(v),
                Err(f) if f.retry && attempt < retries.min(WAITS.len()) => {
                    let wait = f.wait.unwrap_or(WAITS[attempt]).min(60);
                    eprintln!("{} busy ({}); trying again in {wait} s", self.provider.name(), f.message);
                    tokio::time::sleep(wait_unit() * wait as u32).await;
                    attempt += 1;
                }
                Err(f) => {
                    let tries = if attempt > 0 { format!(" (tried {} times)", attempt + 1) } else { String::new() };
                    return Err(anyhow!("{}{tries}", f.message));
                }
            }
        }
    }

    async fn send_once(&self, req: reqwest::RequestBuilder, timeout: Duration) -> std::result::Result<Value, Failure> {
        let name = self.provider.name();
        let resp = match req.timeout(timeout).send().await {
            Ok(r) => r,
            Err(e) if e.is_timeout() => return Err(Failure::retry(format!("{name} took too long to answer."), None)),
            Err(e) if self.provider == Provider::Local => {
                return Err(Failure::retry(format!("Couldn't reach the local AI server at {}. Is it running? ({e})", self.url), None))
            }
            Err(e) => return Err(Failure::retry(format!("Couldn't reach {name}. Is this computer online? ({e})"), None)),
        };
        let status = resp.status();
        let retry_after = resp.headers().get("retry-after").and_then(|h| h.to_str().ok()).and_then(|s| s.trim().parse::<u64>().ok());
        let v: Value = resp.json().await.unwrap_or(Value::Null);
        if status.is_success() {
            return Ok(v);
        }
        let msg = v["error"]["message"].as_str().unwrap_or("").trim().to_string();
        let low = msg.to_lowercase();
        // Gemini says how long to wait in the error details ("retryDelay": "37s").
        let asked = retry_after.or_else(|| {
            v["error"]["details"].as_array().into_iter().flatten().find_map(|d| d["retryDelay"].as_str()).and_then(|d| d.trim_end_matches('s').parse::<f64>().ok()).map(|f| f.ceil() as u64)
        });
        let daily = low.contains("per day") || low.contains("perday") || low.contains("per_day") || low.contains("daily");
        let (hint, retry) = match status.as_u16() {
            400 if low.contains("api key") => ("The API key isn't valid.".to_string(), false),
            400 if low.contains("credit") => ("The account is out of credit.".to_string(), false),
            401 | 403 => ("The API key isn't valid, or isn't allowed to use this.".to_string(), false),
            404 if self.provider == Provider::Local && low.is_empty() => ("Nothing answered at that address; check the server address in Settings.".to_string(), false),
            404 => ("That model isn't available. Pick another in Settings.".to_string(), false),
            429 if daily => ("The daily limit for this key is used up; try again tomorrow.".to_string(), false),
            429 => ("Too many requests right now; try again later.".to_string(), true),
            500..=599 => ("Busy or having trouble right now; try again later.".to_string(), true),
            _ => (String::new(), false),
        };
        // Our plain-English hint if we have one; otherwise the service's own words.
        let text = if !hint.is_empty() {
            hint
        } else if !msg.is_empty() {
            format!("{msg} (HTTP {})", status.as_u16())
        } else {
            format!("HTTP {status}")
        };
        let f = Failure { message: format!("{name}: {text}"), retry, wait: asked };
        Err(f)
    }
}

/// One failed try: what to tell the person, and whether trying again could help.
struct Failure {
    message: String,
    retry: bool,
    wait: Option<u64>,
}

impl Failure {
    fn retry(message: String, wait: Option<u64>) -> Self {
        Self { message, retry: true, wait }
    }
}

/// One "second" of waiting between tries (shortened in tests).
fn wait_unit() -> Duration {
    if cfg!(test) { Duration::from_millis(5) } else { Duration::from_secs(1) }
}

/// Gemini models that make sense for reading recipes (not image, speech,
/// embedding... models).
/// ChatGPT models that can read recipes and photos: the "gpt-" chat models,
/// not the audio, image, search or other special-purpose ones.
fn openai_usable(n: &str) -> bool {
    n.starts_with("gpt-")
        && !["audio", "realtime", "search", "transcribe", "tts", "image", "embedding", "instruct", "codex", "oss", "chat-latest", "vision-preview"]
            .iter()
            .any(|w| n.contains(w))
}

/// Higher is a better default: the newest version first, and within it the
/// low-cost "mini" model (plenty for recipes), then nano, standard, pro.
/// Dated snapshots and previews come after the plain names.
fn openai_rank(n: &str) -> i64 {
    let rest = n.trim_start_matches("gpt-");
    let version: i64 = rest
        .split('-')
        .next()
        .and_then(|v| {
            let v = v.trim_end_matches(|c: char| c.is_ascii_alphabetic());
            let mut it = v.split('.');
            let major = it.next()?.parse::<i64>().ok()?;
            let minor = it.next().and_then(|m| m.parse::<i64>().ok()).unwrap_or(0);
            Some(major * 100 + minor)
        })
        .unwrap_or(0);
    let kind = if n.contains("-mini") { 4 } else if n.contains("-nano") { 3 } else if n.contains("-pro") { 1 } else { 2 };
    let dated = n.split('-').any(|p| p.len() >= 4 && p.chars().all(|c| c.is_ascii_digit()));
    let preview = n.contains("preview");
    version * 100 + kind * 10 - if dated { 3 } else { 0 } - if preview { 5 } else { 0 }
}

fn gemini_usable(n: &str) -> bool {
    n.starts_with("gemini-")
        && !["image", "tts", "live", "audio", "embedding", "transcribe", "robotics", "omni", "translate", "computer-use", "banana"]
            .iter()
            .any(|w| n.contains(w))
}

/// Higher is a better default: stable Flash, newest version first; then the
/// rolling "latest" alias, Flash-Lite, Pro, and previews last.
fn gemini_rank(n: &str) -> i64 {
    let version: i64 = n
        .trim_start_matches("gemini-")
        .split('-')
        .next()
        .and_then(|v| {
            let mut it = v.split('.');
            let major = it.next()?.parse::<i64>().ok()?;
            let minor = it.next().and_then(|m| m.parse::<i64>().ok()).unwrap_or(0);
            Some(major * 100 + minor)
        })
        .unwrap_or(0);
    let preview = n.contains("preview") || n.contains("exp");
    let kind = if n.contains("flash-lite") {
        3
    } else if n.contains("flash") {
        if n.contains("latest") { 4 } else { 5 }
    } else if n.contains("pro") {
        2
    } else {
        1
    };
    (if preview { 0 } else { 10 }) * 1_000_000 + kind * 10_000 + version
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gemini_default_is_newest_stable_flash() {
        let mut v: Vec<String> = ["gemini-3.5-flash-lite", "gemini-3-flash-preview", "gemini-3.8-flash", "gemini-3.6-flash", "gemini-2.5-pro", "gemini-flash-latest"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        v.sort_by_key(|n| std::cmp::Reverse(gemini_rank(n)));
        assert_eq!(v[0], "gemini-3.8-flash");
        assert!(!gemini_usable("gemini-3.1-flash-image"));
        assert!(gemini_usable("gemini-3.5-flash-lite"));
    }
}

#[cfg(test)]
mod mock_tests {
    // Run against the stand-in server: cargo test -- --ignored (needs it on :11600).
    use super::*;
    #[tokio::test]
    #[ignore]
    async fn photos_and_errors_against_mock() {
        std::env::set_var("RECIPEBOX_GEMINI_URL", "http://127.0.0.1:11600/gemini");
        std::env::set_var("RECIPEBOX_CLAUDE_URL", "http://127.0.0.1:11600/claude");
        let jpeg = b"\xff\xd8\xff\xe0 pretend jpeg";
        let g = Cloud::new(Provider::Gemini, "GOODKEY");
        assert!(g.transcribe_image("gemini-3.8-flash", jpeg).await.unwrap().contains("rhubarb"));
        let c = Cloud::new(Provider::Claude, "GOODKEY");
        assert!(c.transcribe_image("claude-haiku-5-5", jpeg).await.unwrap().contains("rhubarb"));
        // Busy twice, then fine: the retries hide it.
        assert!(g.transcribe_image("flaky-model", jpeg).await.unwrap().contains("rhubarb"));
        // Always busy: gives up after 4 tries and says so.
        let e = g.transcribe_image("busy-model", jpeg).await.unwrap_err().to_string();
        println!("always busy -> {e}");
        assert!(e.contains("tried 4 times"));
        // Daily quota used up: no point retrying.
        let e = g.transcribe_image("daily-model", jpeg).await.unwrap_err().to_string();
        println!("daily limit -> {e}");
        assert!(e.contains("tomorrow") && !e.contains("tried"));
        // A local OpenAI-style server: model list (embeddings left out), a
        // recipe with <think> stripped, a photo, and an older server that
        // only knows plain JSON mode.
        let l = Cloud::local("127.0.0.1:11600/local", "");
        assert_eq!(l.models().await.unwrap(), vec!["qwen4-35b-a3b".to_string(), "old-server-model".to_string()]);
        assert_eq!(l.structure("qwen4-35b-a3b", "rhubarb crisp text", "x.txt").await.unwrap().title, "Local Rhubarb Crisp");
        assert_eq!(l.structure("old-server-model", "rhubarb crisp text", "x.txt").await.unwrap().title, "Local Rhubarb Crisp");
        let t = l.transcribe_image("qwen4-35b-a3b", jpeg).await.unwrap();
        assert!(t.starts_with("Rhubarb Crisp"), "{t}");
        let e = Cloud::local("127.0.0.1:9", "").models().await.unwrap_err().to_string();
        println!("local server down -> {e}");
        assert!(e.contains("Is it running"));
        let e = Cloud::new(Provider::Claude, "nope").models().await.unwrap_err().to_string();
        println!("bad Claude key -> {e}");
        assert!(e.contains("isn't valid"));
    }
}

#[cfg(test)]
mod openai_tests {
    use super::*;

    #[test]
    fn picks_a_sensible_model() {
        let mut names: Vec<String> = ["gpt-4o-mini", "gpt-9.1", "gpt-9.1-mini", "gpt-9.1-mini-2026-10-01", "gpt-9.1-pro", "gpt-9-nano", "gpt-realtime", "gpt-image-2", "gpt-9.1-codex", "o5-mini"]
            .iter()
            .map(|s| s.to_string())
            .filter(|n| openai_usable(n))
            .collect();
        names.sort_by_key(|n| std::cmp::Reverse(openai_rank(n)));
        // Newest version's low-cost "mini" first; special-purpose models left out.
        assert_eq!(names[0], "gpt-9.1-mini");
        assert_eq!(names[1], "gpt-9.1-mini-2026-10-01");
        assert!(!names.iter().any(|n| n.contains("realtime") || n.contains("image") || n.contains("codex") || n.starts_with("o5")));
        assert_eq!(names.last().unwrap(), "gpt-4o-mini");
    }

    /// Against a stand-in for OpenAI's API (cargo test -- --ignored, with
    /// openai_mock.py on :11601): no parameters OpenAI would refuse, the
    /// schema asked for, photos as image_url, and a bad key explained.
    #[tokio::test]
    #[ignore]
    async fn chatgpt_against_mock() {
        std::env::set_var("RECIPEBOX_OPENAI_URL", "http://127.0.0.1:11601/v1");
        let c = Cloud::new(Provider::OpenAI, "sk-GOOD");
        let models = c.models().await.unwrap();
        assert_eq!(models[0], "gpt-9.1-mini");
        let d = c.structure(&models[0], "rhubarb crisp text", "x.txt").await.unwrap();
        assert_eq!(d.title, "ChatGPT Rhubarb Crisp");
        let t = c.transcribe_image(&models[0], b"\xff\xd8\xff\xe0 pretend jpeg").await.unwrap();
        assert!(t.starts_with("Rhubarb Crisp"), "{t}");
        let e = Cloud::new(Provider::OpenAI, "sk-BAD").models().await.unwrap_err().to_string();
        println!("bad OpenAI key -> {e}");
        assert!(e.to_lowercase().contains("key"));
    }
}

use serde::{Deserialize, Serialize};

/// A labelled fact shown in the bar under the title: "Oven: 350°F", "Yield: 20 cookies".
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Fact {
    pub label: String,
    pub value: String,
}

/// What the AI (or the basic parser) produces from raw text. Also what the
/// editor sends back when you save.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Draft {
    pub title: String,
    pub description: String,
    pub category: String,
    pub cuisine: String,
    pub tags: Vec<String>,
    pub facts: Vec<Fact>,
    /// Plain text / light markdown. Optional "### Group" headings, "- item" lines.
    pub ingredients: String,
    /// Numbered lines: "1. Do this."  `**Bold lead-in.**` allowed.
    pub instructions: String,
    pub notes: String,
}

/// Fields the editor may change (Draft + source).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct RecipeUpdate {
    #[serde(flatten)]
    pub draft: Draft,
    pub source: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Photo {
    pub id: i64,
    pub is_cover: bool,
    /// The step this photo illustrates (1, 2, ...), or 0 for an ordinary photo.
    pub step: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Recipe {
    pub id: i64,
    #[serde(flatten)]
    pub draft: Draft,
    pub source: String,
    pub source_url: String,
    pub original_name: String,
    pub parsed_by: String,
    pub created_at: String,
    pub updated_at: String,
    /// "queued" | "processing" | "ready" | "failed"
    pub status: String,
    /// Failure reason, or a warning on a ready recipe (e.g. basic parser used).
    pub error: String,
    /// "upload" | "web" | "text" (internal; never printed)
    pub origin: String,
    /// Measurement choice for this recipe: '' (app default), "metric", "us".
    pub units: String,
    pub photos: Vec<Photo>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RecipeSummary {
    pub id: i64,
    pub title: String,
    pub description: String,
    pub category: String,
    pub cuisine: String,
    pub cover_photo: Option<i64>,
    pub updated_at: String,
    pub status: String,
    pub error: String,
    /// "flour, butter, eggs" for list view.
    pub ingredient_names: String,
}

pub fn split_tags(s: &str) -> Vec<String> {
    s.split(',')
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect()
}

pub fn join_tags(tags: &[String]) -> String {
    let mut seen = Vec::<String>::new();
    for t in tags {
        let t = t.trim().to_lowercase();
        if !t.is_empty() && !seen.contains(&t) {
            seen.push(t);
        }
    }
    seen.join(", ")
}

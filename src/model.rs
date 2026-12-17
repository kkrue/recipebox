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

impl Draft {
    /// Is there a recipe here, or just a title waiting to be filled in?
    pub fn has_recipe(&self) -> bool {
        !self.ingredients.trim().is_empty() || !self.instructions.trim().is_empty()
    }

    /// The recipe as plain text, for the AI to read when there's no document
    /// (it was typed in). Empty if there's nothing but a title.
    pub fn as_text(&self) -> String {
        let details: Vec<String> = self
            .facts
            .iter()
            .map(|f| if f.label.trim().is_empty() { f.value.clone() } else { format!("{}: {}", f.label, f.value) })
            .collect();
        if !self.has_recipe() && details.is_empty() && self.notes.trim().is_empty() {
            return String::new();
        }
        let mut t = format!("{}\n\n", self.title);
        if !details.is_empty() {
            t.push_str(&format!("Details (oven, times, yield…):\n{}\n\n", details.join("\n")));
        }
        t.push_str(&format!("Ingredients:\n{}\n\nInstructions:\n{}\n\n{}", self.ingredients, self.instructions, self.notes));
        t
    }
}

/// Fields the editor may change (Draft + source).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct RecipeUpdate {
    #[serde(flatten)]
    pub draft: Draft,
    pub source: String,
    pub stub: bool,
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
    /// "upload" | "web" | "text" | "manual" (internal; never printed)
    pub origin: String,
    /// Measurement choice for this recipe: '' (app default), "metric", "us".
    pub units: String,
    /// Incomplete on purpose: a recipe known by heart, here to be put in groups.
    pub stub: bool,
    pub photos: Vec<Photo>,
}

/// Waiting for the AI, or being read by it.
pub fn is_busy(status: &str) -> bool {
    matches!(status, "queued" | "processing")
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
    pub stub: bool,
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

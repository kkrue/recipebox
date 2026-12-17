//! Reading ingredient lines and converting measurements.
//!
//! An ingredient line like "2 ¼ cups all-purpose flour, sifted" is read as
//! quantity (2.25), unit (cup) and name ("all-purpose flour"). That powers:
//!   * metric/US display: weights and liquids convert; solids measured by
//!     volume (cups of flour, tablespoons of butter) stay as written
//!   * the ingredient names in list view
//!   * shopping lists for meal plans
//!
//! Nothing here needs the AI, so it works the same on every computer and for
//! lines edited by hand.

use regex::Regex;
use std::collections::BTreeMap;
use std::sync::OnceLock;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum System {
    Metric,
    Us,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Volume, // factor = millilitres per unit
    Weight, // factor = grams per unit
    Other,  // cans, cloves, pinches...
}

#[derive(Debug)]
pub struct Unit {
    aliases: &'static [&'static str],
    /// Single letters like "t" (teaspoon) vs "T" (tablespoon) must match case.
    case_sensitive: bool,
    pub singular: &'static str,
    pub plural: &'static str,
    pub kind: Kind,
    pub factor: f64,
    pub metric: bool,
}

const fn u(aliases: &'static [&'static str], cs: bool, singular: &'static str, plural: &'static str, kind: Kind, factor: f64, metric: bool) -> Unit {
    Unit { aliases, case_sensitive: cs, singular, plural, kind, factor, metric }
}

static UNITS: &[Unit] = &[
    u(&["teaspoons", "teaspoon", "teasp.", "teasp", "tsps.", "tsps", "tsp.", "tsp",
        "c. à thé", "c. à café", "c. à c.", "c.à.c.", "cuillères à thé", "cuillère à thé", "cuillères à café", "cuillère à café"], false, "tsp", "tsp", Kind::Volume, 4.92892, false),
    u(&["t.", "t"], true, "tsp", "tsp", Kind::Volume, 4.92892, false),
    u(&["tablespoons", "tablespoon", "tablesp.", "tablesp", "tbsps.", "tbsps", "tbsp.", "tbsp", "tbs.", "tbs", "tbl.", "tbl", "tb.", "tb",
        "c. à table", "c. à soupe", "c. à s.", "c.à.s.", "cuillères à soupe", "cuillère à soupe", "cuillères à table", "cuillère à table"], false, "tbsp", "tbsp", Kind::Volume, 14.7868, false),
    u(&["T.", "T"], true, "tbsp", "tbsp", Kind::Volume, 14.7868, false),
    u(&["fluid ounces", "fluid ounce", "fl. oz.", "fl. oz", "fl oz.", "fl oz", "fl.oz."], false, "fl oz", "fl oz", Kind::Volume, 29.5735, false),
    u(&["cups", "cup", "c.", "tasses", "tasse"], false, "cup", "cups", Kind::Volume, 236.588, false),
    u(&["c", "C"], true, "cup", "cups", Kind::Volume, 236.588, false),
    u(&["pints", "pint", "pts.", "pts", "pt.", "pt"], false, "pint", "pints", Kind::Volume, 473.176, false),
    u(&["quarts", "quart", "qts.", "qts", "qt.", "qt"], false, "quart", "quarts", Kind::Volume, 946.353, false),
    u(&["gallons", "gallon", "gal.", "gal"], false, "gallon", "gallons", Kind::Volume, 3785.41, false),
    u(&["millilitres", "milliliters", "millilitre", "milliliter", "ml.", "ml"], false, "ml", "ml", Kind::Volume, 1.0, true),
    u(&["decilitres", "deciliters", "dl"], false, "dl", "dl", Kind::Volume, 100.0, true),
    u(&["litres", "liters", "litre", "liter", "l.", "l"], false, "l", "l", Kind::Volume, 1000.0, true),
    u(&["ounces", "ounce", "oz.", "oz"], false, "oz", "oz", Kind::Weight, 28.3495, false),
    u(&["pounds", "pound", "lbs.", "lbs", "lb.", "lb"], false, "lb", "lb", Kind::Weight, 453.592, false),
    u(&["kilograms", "kilogram", "kilos", "kilo", "kg.", "kg"], false, "kg", "kg", Kind::Weight, 1000.0, true),
    u(&["grams", "gram", "gr.", "g."], false, "g", "g", Kind::Weight, 1.0, true),
    u(&["g"], true, "g", "g", Kind::Weight, 1.0, true),
    u(&["cloves", "clove", "gousses", "gousse"], false, "clove", "cloves", Kind::Other, 1.0, false),
    u(&["cans", "can", "boîtes", "boîte"], false, "can", "cans", Kind::Other, 1.0, false),
    u(&["packages", "package", "pkgs.", "pkgs", "pkg.", "pkg"], false, "package", "packages", Kind::Other, 1.0, false),
    u(&["sticks", "stick"], false, "stick", "sticks", Kind::Other, 1.0, false),
    u(&["slices", "slice"], false, "slice", "slices", Kind::Other, 1.0, false),
    u(&["sprigs", "sprig"], false, "sprig", "sprigs", Kind::Other, 1.0, false),
    u(&["bunches", "bunch"], false, "bunch", "bunches", Kind::Other, 1.0, false),
    u(&["cartons", "carton"], false, "carton", "cartons", Kind::Other, 1.0, false),
    u(&["jars", "jar"], false, "jar", "jars", Kind::Other, 1.0, false),
    u(&["bottles", "bottle"], false, "bottle", "bottles", Kind::Other, 1.0, false),
    u(&["envelopes", "envelope"], false, "envelope", "envelopes", Kind::Other, 1.0, false),
    u(&["packets", "packet"], false, "packet", "packets", Kind::Other, 1.0, false),
    u(&["heads", "head"], false, "head", "heads", Kind::Other, 1.0, false),
    u(&["pinches", "pinch", "pincées", "pincée"], false, "pinch", "pinches", Kind::Other, 1.0, false),
    u(&["dashes", "dash"], false, "dash", "dashes", Kind::Other, 1.0, false),
    u(&["pieces", "piece"], false, "piece", "pieces", Kind::Other, 1.0, false),
    u(&["boxes", "box"], false, "box", "boxes", Kind::Other, 1.0, false),
    u(&["bags", "bag"], false, "bag", "bags", Kind::Other, 1.0, false),
    u(&["containers", "container"], false, "container", "containers", Kind::Other, 1.0, false),
    u(&["loaves", "loaf"], false, "loaf", "loaves", Kind::Other, 1.0, false),
    u(&["stalks", "stalk"], false, "stalk", "stalks", Kind::Other, 1.0, false),
    u(&["handfuls", "handful"], false, "handful", "handfuls", Kind::Other, 1.0, false),
    u(&["drops", "drop"], false, "drop", "drops", Kind::Other, 1.0, false),
];

/// All aliases, longest first, so "tablespoons" wins over "t".
fn aliases() -> &'static Vec<(&'static str, &'static Unit)> {
    static A: OnceLock<Vec<(&'static str, &'static Unit)>> = OnceLock::new();
    A.get_or_init(|| {
        let mut v: Vec<_> = UNITS.iter().flat_map(|u| u.aliases.iter().map(move |a| (*a, u))).collect();
        v.sort_by(|a, b| b.0.len().cmp(&a.0.len()));
        v
    })
}

/// One ingredient line, read.
#[derive(Debug, Clone)]
pub struct Ingredient {
    /// The line without its "- " bullet.
    pub text: String,
    pub qty: Option<f64>,
    /// Upper end of a range ("2-3 cups").
    pub qty_hi: Option<f64>,
    pub unit: Option<&'static Unit>,
    /// Byte offset in `text` where the words after the quantity/unit start.
    pub rest_at: usize,
    /// Shopping-list name: "all-purpose flour", "eggs".
    pub name: String,
    /// Name for matching the same ingredient across recipes ("egg").
    pub key: String,
    pub liquid: bool,
}

fn frac_char(c: char) -> Option<f64> {
    Some(match c {
        '½' => 0.5,
        '¼' => 0.25,
        '¾' => 0.75,
        '⅓' => 1.0 / 3.0,
        '⅔' => 2.0 / 3.0,
        '⅛' => 0.125,
        '⅜' => 0.375,
        '⅝' => 0.625,
        '⅞' => 0.875,
        '⅕' => 0.2,
        '⅖' => 0.4,
        '⅗' => 0.6,
        '⅘' => 0.8,
        '⅙' => 1.0 / 6.0,
        '⅚' => 5.0 / 6.0,
        _ => return None,
    })
}

/// "½" or "3/4" only.
fn parse_fraction(s: &str) -> Option<(f64, usize)> {
    let c = s.chars().next()?;
    if let Some(v) = frac_char(c) {
        return Some((v, c.len_utf8()));
    }
    let num_len = s.bytes().take_while(|b| b.is_ascii_digit()).count();
    if num_len == 0 || s.as_bytes().get(num_len) != Some(&b'/') {
        return None;
    }
    let den_len = s[num_len + 1..].bytes().take_while(|b| b.is_ascii_digit()).count();
    if den_len == 0 {
        return None;
    }
    let n: f64 = s[..num_len].parse().ok()?;
    let d: f64 = s[num_len + 1..num_len + 1 + den_len].parse().ok()?;
    if d == 0.0 {
        return None;
    }
    Some((n / d, num_len + 1 + den_len))
}

/// "2", "1.5", "½", "3/4", "1½", "1 1/2", "1-1/2", "1 ½".
fn parse_number(s: &str) -> Option<(f64, usize)> {
    if let Some(f) = parse_fraction(s) {
        return Some(f);
    }
    let int_len = s.bytes().take_while(|b| b.is_ascii_digit()).count();
    if int_len == 0 {
        return None;
    }
    let mut end = int_len;
    let mut v: f64 = s[..int_len].parse().ok()?;
    // decimal
    if s.as_bytes().get(end) == Some(&b'.') {
        let d = s[end + 1..].bytes().take_while(|b| b.is_ascii_digit()).count();
        if d > 0 {
            v = s[..end + 1 + d].parse().ok()?;
            return Some((v, end + 1 + d));
        }
    }
    // whole number followed by a fraction: "1½", "1 1/2", "1-1/2", "1—3/4"
    let rest = &s[end..];
    if let Some(c) = rest.chars().next() {
        if let Some(fv) = frac_char(c) {
            return Some((v + fv, end + c.len_utf8()));
        }
    }
    for sep in [" ", "-", "–", "—", "\u{a0}"] {
        if let Some(after) = rest.strip_prefix(sep) {
            if let Some((fv, n)) = parse_fraction(after) {
                if fv < 1.0 {
                    v += fv;
                    end += sep.len() + n;
                    return Some((v, end));
                }
            }
        }
    }
    Some((v, end))
}

/// Quantity at the start of `s`, with an optional range. Returns (low, high, bytes used).
fn parse_qty(s: &str) -> Option<(f64, Option<f64>, usize)> {
    let (lo, n) = match parse_number(s) {
        Some(x) => x,
        None => {
            // "a pinch", "an envelope", "one egg"
            let lower = s.to_ascii_lowercase();
            let words = [("a ", 1.0), ("an ", 1.0), ("une ", 1.0), ("un ", 1.0), ("one ", 1.0), ("two ", 2.0), ("three ", 3.0), ("four ", 4.0), ("five ", 5.0), ("six ", 6.0), ("half ", 0.5)];
            let (w, v) = words.iter().find(|(w, _)| lower.starts_with(w))?;
            // Only when a unit follows ("a pinch of salt"), or it's a number word.
            let after = &s[w.len() - 1..];
            if matches!(*w, "a " | "an " | "une " | "un ") && match_unit(after.trim_start()).is_none() {
                return None;
            }
            return Some((*v, None, w.len() - 1));
        }
    };
    let rest = &s[n..];
    let trimmed = rest.trim_start();
    let skipped = rest.len() - trimmed.len();
    for sep in ["-", "–", "—", "to "] {
        if let Some(after) = trimmed.strip_prefix(sep) {
            let after_t = after.trim_start();
            if let Some((hi, m)) = parse_number(after_t) {
                if hi > lo {
                    let used = n + skipped + sep.len() + (after.len() - after_t.len()) + m;
                    return Some((lo, Some(hi), used));
                }
            }
        }
    }
    Some((lo, None, n))
}

fn match_unit(s: &str) -> Option<(&'static Unit, usize)> {
    for (alias, unit) in aliases() {
        let n = alias.len();
        if s.len() < n || !s.is_char_boundary(n) {
            continue;
        }
        let head = &s[..n];
        let hit = if unit.case_sensitive { head == *alias } else { head.to_lowercase() == alias.to_lowercase() };
        if !hit {
            continue;
        }
        // Must end at a word boundary ("l" must not match "large").
        let next = s[n..].chars().next();
        if alias.ends_with('.') || next.is_none_or(|c| !c.is_alphanumeric()) {
            return Some((unit, n));
        }
    }
    None
}

static DESCRIPTORS: &[&str] = &[
    "large", "medium", "small", "extra-large", "extra", "jumbo", "fresh", "freshly", "chopped", "minced", "diced", "sliced", "grated",
    "finely", "coarsely", "thinly", "roughly", "packed", "firmly", "lightly", "softened", "melted", "cold", "warm", "hot", "beaten",
    "slightly", "sifted", "cubed", "crushed", "peeled", "heaping", "heaped", "level", "scant", "good", "about", "approximately",
    "uncooked", "cooked", "drained", "rinsed", "shredded", "whole", "of",
];

static DROP_PHRASES: &[&str] = &[
    "to taste", "optional", "for garnish", "for serving", "divided", "plus more", "or more", "if desired", "as needed",
    "at room temperature", "room temperature", "or to taste",
];

fn singular(word: &str) -> String {
    let w = word;
    if w.len() > 4 && w.ends_with("ies") {
        return format!("{}y", &w[..w.len() - 3]);
    }
    if w.len() > 4 && w.ends_with("oes") {
        return w[..w.len() - 2].to_string();
    }
    for es in ["ches", "shes", "sses", "xes"] {
        if w.ends_with(es) {
            return w[..w.len() - 2].to_string();
        }
    }
    if w.len() > 3 && w.ends_with('s') && !w.ends_with("ss") && !w.ends_with("us") && !w.ends_with("is") {
        return w[..w.len() - 1].to_string();
    }
    w.to_string()
}

/// "Hunt's Tomato Sauce, Italian" -> ("hunt's tomato sauce", key)
fn clean_name(rest: &str) -> (String, String) {
    static PARENS: OnceLock<Regex> = OnceLock::new();
    let parens = PARENS.get_or_init(|| Regex::new(r"\([^)]*\)|\(\S*").unwrap());
    let mut s = parens.replace_all(rest, " ").to_string();
    for cut in [",", ";", " - ", " – ", " — ", " -- "] {
        if let Some(i) = s.find(cut) {
            s.truncate(i);
        }
    }
    let mut s = s.to_lowercase();
    for p in DROP_PHRASES {
        s = s.replace(p, " ");
    }
    s = s.replace("freshly ground", " ");
    let mut words: Vec<&str> = s.split_whitespace().map(|w| w.trim_matches(|c: char| ".,:;!*".contains(c))).filter(|w| !w.is_empty()).collect();
    while words.first().is_some_and(|w| DESCRIPTORS.contains(w) || *w == "de") {
        words.remove(0);
    }
    while words.last().is_some_and(|w| ["or", "and", "of"].contains(w)) {
        words.pop();
    }
    let name = words.join(" ");
    let mut key_words: Vec<String> = words.iter().map(|w| w.to_string()).collect();
    if let Some(last) = key_words.last_mut() {
        *last = singular(last);
    }
    (name, key_words.join(" "))
}

fn liquid_re() -> &'static (Regex, Regex) {
    static R: OnceLock<(Regex, Regex)> = OnceLock::new();
    R.get_or_init(|| {
        (
            Regex::new(
                r"\b(water|milk|buttermilk|cream|half-and-half|half and half|oil|broth|stock|juice|vinegar|wine|beer|extract|vanilla|syrup|honey|molasses|liqueur|rum|brandy|bourbon|whiskey|vodka|coffee|tea|soy sauce|worcestershire|sauce|liquid|bouillon|espresso|lemonade|club soda|cider)\b",
            )
            .unwrap(),
            Regex::new(r"\b(cream cheese|sour cream|ice cream|cream of tartar|milk chocolate|chocolate|powder|powdered|crackers|crumbs|flakes|tea bags?|baking soda|baking powder)\b").unwrap(),
        )
    })
}

pub fn is_liquid(name: &str) -> bool {
    let (yes, no) = liquid_re();
    yes.is_match(name) && !no.is_match(name)
}

/// Read one ingredient line. Returns None for headings and blank lines.
pub fn parse(line: &str) -> Option<Ingredient> {
    let t = line.trim();
    if t.is_empty() || t.starts_with('#') {
        return None;
    }
    let t = t.trim_start_matches(['-', '*', '•', '·']).trim_start();
    let text = t.to_string();
    let mut pos = 0;
    let mut qty = None;
    let mut qty_hi = None;
    let mut unit = None;
    if let Some((lo, hi, n)) = parse_qty(t) {
        qty = Some(lo);
        qty_hi = hi;
        pos = n;
        let mut rest = &t[pos..];
        let trimmed = rest.trim_start();
        pos += rest.len() - trimmed.len();
        rest = trimmed;
        // Package size between quantity and unit: "2 (15-oz.) cans".
        // Old scans sometimes lose the ")": then skip just that one word.
        if rest.starts_with('(') {
            let close = rest.find(')').map(|c| c + 1).or_else(|| rest.find(' '));
            if let Some(close) = close {
                pos += close;
                rest = &t[pos..];
                let tr = rest.trim_start();
                pos += rest.len() - tr.len();
                rest = tr;
            }
        }
        if let Some((un, n)) = match_unit(rest) {
            unit = Some(un);
            pos += n;
            let r2 = &t[pos..];
            let tr = r2.trim_start();
            pos += r2.len() - tr.len();
            let lower = tr.to_lowercase();
            for of in ["of ", "de ", "d'", "d’"] {
                if lower.starts_with(of) {
                    pos += of.len();
                    break;
                }
            }
        }
    }
    let (mut name, mut key) = clean_name(&t[pos..]);
    // "12 oz. can evaporated milk": the container word isn't part of the name.
    if unit.is_some() {
        for c in ["can ", "cans ", "jar ", "jars ", "package ", "packages ", "bottle ", "box ", "bag ", "carton ", "container "] {
            if let (Some(n), Some(k)) = (name.strip_prefix(c), key.strip_prefix(c)) {
                (name, key) = (n.to_string(), k.to_string());
                break;
            }
        }
    }
    let liquid = is_liquid(&name) || unit.is_some_and(|u| u.singular == "fl oz");
    Some(Ingredient { text, qty, qty_hi, unit, rest_at: pos, name, key, liquid })
}

// ---------- number formatting ----------

/// The value `fraction` would show (nearest eighth or third), as a number.
fn snap(v: f64) -> f64 {
    let whole = v.floor();
    let f = v - whole;
    let opts = [0.0, 0.125, 0.25, 1.0 / 3.0, 0.375, 0.5, 0.625, 2.0 / 3.0, 0.75, 0.875, 1.0];
    whole + opts.iter().copied().min_by(|a, b| (a - f).abs().total_cmp(&(b - f).abs())).unwrap()
}

/// The largest clean amount (eighths and thirds) not above `v`.
fn snap_down(v: f64) -> f64 {
    let whole = v.floor();
    let f = v - whole;
    let opts = [0.0, 0.125, 0.25, 1.0 / 3.0, 0.375, 0.5, 0.625, 2.0 / 3.0, 0.75, 0.875];
    whole + opts.iter().copied().filter(|o| *o <= f + 1e-9).fold(0.0, f64::max)
}

/// 1.5 -> "1 ½", 0.333 -> "⅓", 2.0 -> "2"
pub fn fraction(v: f64) -> String {
    let whole = v.floor();
    let f = v - whole;
    let options: [(f64, &str); 11] = [
        (0.0, ""),
        (0.125, "⅛"),
        (0.25, "¼"),
        (1.0 / 3.0, "⅓"),
        (0.375, "⅜"),
        (0.5, "½"),
        (0.625, "⅝"),
        (2.0 / 3.0, "⅔"),
        (0.75, "¾"),
        (0.875, "⅞"),
        (1.0, ""),
    ];
    let (best, sym) = options.iter().min_by(|a, b| (a.0 - f).abs().total_cmp(&(b.0 - f).abs())).unwrap();
    let whole = if *best == 1.0 { whole + 1.0 } else { whole };
    match (whole as i64, sym.is_empty()) {
        (0, true) => "0".into(),
        (0, false) => sym.to_string(),
        (w, true) => w.to_string(),
        (w, false) => format!("{w} {sym}"),
    }
}

fn metric_number(v: f64) -> String {
    let r = if v < 10.0 {
        (v * 2.0).round() / 2.0
    } else if v < 30.0 {
        v.round()
    } else {
        // nearest 5 keeps can and package sizes recognizable (15 oz -> 425 g)
        (v / 5.0).round() * 5.0
    };
    if r.fract() == 0.0 { format!("{}", r as i64) } else { format!("{r:.1}") }
}

fn big_metric(v: f64) -> String {
    let r = (v * 100.0).round() / 100.0;
    let s = format!("{r:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Grams or millilitres -> "450 g", "1.2 kg", "250 ml", "1.5 l"
pub fn metric_amount(base: f64, kind: Kind) -> String {
    let (small, big) = if kind == Kind::Weight { ("g", "kg") } else { ("ml", "l") };
    if base >= 1000.0 {
        format!("{} {big}", big_metric(base / 1000.0))
    } else {
        format!("{} {small}", metric_number(base))
    }
}

/// Grams or millilitres -> "3 ½ oz", "1 ¼ lb", "⅔ cup", "2 tbsp"
pub fn us_amount(base: f64, kind: Kind) -> String {
    if kind == Kind::Weight {
        let oz = base / 28.3495;
        if oz < 16.0 {
            return format!("{} oz", fraction((oz * 4.0).round() / 4.0));
        }
        return format!("{} lb", fraction(((oz / 16.0) * 4.0).round() / 4.0));
    }
    // fraction() snaps to the nearest eighth or third, so ⅔ cup stays ⅔.
    let tsp = base / 4.92892;
    if tsp < 2.9 {
        return format!("{} tsp", fraction(tsp));
    }
    let tbsp = base / 14.7868;
    if tbsp < 3.9 {
        return format!("{} tbsp", fraction(tbsp));
    }
    // Cups, plus leftover tablespoons when they matter ("1 cup + 1 tbsp").
    let cups = base / 236.588;
    let near = snap(cups);
    if ((near - cups) * 16.0).abs() < 0.5 {
        // Within half a tablespoon of a clean amount: "1 ⅔ cups".
        return format!("{} {}", fraction(near), if near > 1.0 { "cups" } else { "cup" });
    }
    // Otherwise a clean amount plus the leftover: "1 cup + 1 tbsp".
    let down = snap_down(cups);
    let leftover_tbsp = (cups - down) * 16.0;
    format!("{} {} + {} tbsp", fraction(down), if down > 1.0 { "cups" } else { "cup" }, fraction(leftover_tbsp))
}

/// An amount as written, tidied: "2 ¼ cups", "3 eggs"-style counts as "3".
fn as_written(v: f64, unit: Option<&Unit>) -> String {
    let n = if unit.is_some_and(|u| u.metric) { metric_number(v) } else { fraction(v) };
    match unit {
        Some(u) => format!("{n} {}", if v > 1.0 { u.plural } else { u.singular }),
        None => n,
    }
}

/// Should this quantity convert for `target`? Returns the new amount text.
fn convert_amount(v: f64, unit: &Unit, liquid: bool, target: System) -> Option<String> {
    let base = v * unit.factor;
    match (unit.kind, unit.metric, target) {
        (Kind::Weight, false, System::Metric) => Some(metric_amount(base, Kind::Weight)),
        (Kind::Weight, true, System::Us) => Some(us_amount(base, Kind::Weight)),
        // Volumes convert only for liquids; a cup of flour stays a cup.
        (Kind::Volume, false, System::Metric) if liquid => Some(metric_amount(base, Kind::Volume)),
        (Kind::Volume, true, System::Us) => Some(us_amount(base, Kind::Volume)),
        _ => None,
    }
}

fn amount_text(ing: &Ingredient, target: Option<System>) -> Option<String> {
    let v = ing.qty?;
    let unit = ing.unit;
    let one = |x: f64| -> String {
        match (unit, target) {
            (Some(u), Some(t)) => convert_amount(x, u, ing.liquid, t).unwrap_or_else(|| as_written(x, Some(u))),
            _ => as_written(x, unit),
        }
    };
    match ing.qty_hi {
        Some(hi) => {
            let (a, b) = (one(v), one(hi));
            // "2–3 cups" rather than "2 cups–3 cups" when the units agree
            match (a.split_once(' '), b.split_once(' ')) {
                (Some((an, au)), Some((bn, bu))) if au == bu || au.trim_end_matches('s') == bu.trim_end_matches('s') => Some(format!("{an}–{bn} {bu}")),
                _ => Some(format!("{a}–{b}")),
            }
        }
        None => Some(one(v)),
    }
}

/// The amount on an ingredient line as written ("⅔ cup", "2"), or "" if none.
pub fn amount_of(ing: &Ingredient) -> String {
    amount_text(ing, None).unwrap_or_default()
}

// ---------- converting text for display ----------

/// One ingredient line in `target` measurements (unchanged if nothing applies).
pub fn convert_line(line: &str, target: System) -> String {
    let Some(ing) = parse(line) else { return line.to_string() };
    let bullet = if line.trim_start().starts_with(['-', '*', '•']) { "- " } else { "" };
    let changes = match (ing.qty, ing.unit) {
        (Some(v), Some(u)) => convert_amount(v, u, ing.liquid, target).is_some() || ing.qty_hi.is_some_and(|h| convert_amount(h, u, ing.liquid, target).is_some()),
        _ => false,
    };
    let body = if changes {
        let rest = &ing.text[ing.rest_at..];
        format!("{} {}", amount_text(&ing, Some(target)).unwrap_or_default(), rest)
    } else {
        ing.text.clone()
    };
    format!("{bullet}{}", convert_text(&body, target))
}

pub fn convert_ingredients(text: &str, target: System) -> String {
    text.lines()
        .map(|l| if l.trim().starts_with('#') || l.trim().is_empty() { l.to_string() } else { convert_line(l, target) })
        .collect::<Vec<_>>()
        .join("\n")
}

struct TextRules {
    metric_amount: Regex,
    us_amount: Regex,
    f_temp: Regex,
    bare_deg: Regex,
    c_temp: Regex,
    inch_box: Regex,
    inch_one: Regex,
    cm_box: Regex,
    cm_one: Regex,
}

fn text_rules() -> &'static TextRules {
    static R: OnceLock<TextRules> = OnceLock::new();
    R.get_or_init(|| TextRules {
        // "(15 ml)", "250 g", "1,5 l" inside a sentence or note
        metric_amount: Regex::new(r"(\d+(?:[.,]\d+)?)[\s-]*(millilitres|milliliters|millilitre|milliliter|ml|mL|litres|liters|litre|liter|kilograms|kilogram|kg|grams|gram|g|l|L)\b\.?").unwrap(),
        // "8 oz", "(15-oz.)", "1 lb", "4 fl oz"
        us_amount: Regex::new(r"(\d+(?:\.\d+)?(?:\s+\d+/\d+)?|\d+/\d+|\d*[½¼¾⅓⅔⅛])[\s-]*(fl\.?\s?oz|ounces|ounce|oz|pounds|pound|lbs|lb)\b\.?").unwrap(),
        f_temp: Regex::new(r"(\d{2,3})(?:\s*°\s*F|\s*º\s*F|\s*degrees?\s*F(?:ahrenheit)?|\s+F)\b").unwrap(),
        bare_deg: Regex::new(r"(\d{3})\s*°").unwrap(),
        c_temp: Regex::new(r"(\d{2,3})(?:\s*°\s*C|\s*º\s*C|\s*degrees?\s*C(?:elsius)?|\s+C)\b").unwrap(),
        inch_box: Regex::new(r#"(\d+(?:\.\d+)?)\s*[x×]\s*(\d+(?:\.\d+)?)(?:\s*[x×]\s*(\d+(?:\.\d+)?))?\s*[- ]?\s*(?:inches|inch|in\.|")"#).unwrap(),
        inch_one: Regex::new(r"(\d+(?:\.\d+)?[½¼¾⅓⅔⅛]?|[½¼¾⅓⅔⅛])\s*[- ]?\s*(?:inches|inch|in\.)").unwrap(),
        cm_box: Regex::new(r"(\d+)\s*[x×]\s*(\d+)(?:\s*[x×]\s*(\d+))?\s*cm\b").unwrap(),
        cm_one: Regex::new(r"(\d+(?:\.\d+)?)\s*cm\b").unwrap(),
    })
}

fn f_to_c(f: f64) -> String {
    format!("{}°C", (((f - 32.0) * 5.0 / 9.0) / 5.0).round() as i64 * 5)
}

fn c_to_f(c: f64) -> String {
    format!("{}°F", ((c * 9.0 / 5.0 + 32.0) / 25.0).round() as i64 * 25)
}

/// Oven temperatures and pan sizes in free text (instructions, notes, facts).
pub fn convert_text(text: &str, target: System) -> String {
    let r = text_rules();
    let num = |c: &regex::Captures, i: usize| c.get(i).and_then(|m| m.as_str().parse::<f64>().ok());
    match target {
        System::Metric => {
            let s = r.us_amount.replace_all(text, |c: &regex::Captures| {
                let v = parse_number(c[1].trim()).map(|x| x.0).unwrap_or(0.0);
                let u = c[2].to_lowercase();
                if u.starts_with("fl") {
                    metric_amount(v * 29.5735, Kind::Volume)
                } else if u.starts_with('l') || u.starts_with("pound") {
                    metric_amount(v * 453.592, Kind::Weight)
                } else {
                    metric_amount(v * 28.3495, Kind::Weight)
                }
            });
            let s = r.f_temp.replace_all(&s, |c: &regex::Captures| f_to_c(num(c, 1).unwrap_or(0.0)));
            // "Bake in 425° oven": a bare three-digit degree reading is Fahrenheit.
            let s = r.bare_deg.replace_all(&s, |c: &regex::Captures| {
                let v = num(c, 1).unwrap_or(0.0);
                if (200.0..=550.0).contains(&v) { f_to_c(v) } else { c[0].to_string() }
            });
            let s = r.inch_box.replace_all(&s, |c: &regex::Captures| {
                let dims: Vec<String> = (1..=3).filter_map(|i| num(c, i)).map(|v| format!("{}", (v * 2.54).round() as i64)).collect();
                format!("{} cm", dims.join("×"))
            });
            r.inch_one
                .replace_all(&s, |c: &regex::Captures| {
                    let v = parse_number(&c[1]).map(|x| x.0).unwrap_or(0.0);
                    format!("{} cm", (v * 2.54).round() as i64)
                })
                .to_string()
        }
        System::Us => {
            let s = r.metric_amount.replace_all(text, |c: &regex::Captures| {
                let v: f64 = c[1].replace(',', ".").parse().unwrap_or(0.0);
                let u = c[2].to_lowercase();
                match u.as_str() {
                    "g" | "gram" | "grams" => us_amount(v, Kind::Weight),
                    "kg" | "kilogram" | "kilograms" => us_amount(v * 1000.0, Kind::Weight),
                    "l" | "litre" | "liter" | "litres" | "liters" => us_amount(v * 1000.0, Kind::Volume),
                    _ => us_amount(v, Kind::Volume),
                }
            });
            let s = r.c_temp.replace_all(&s, |c: &regex::Captures| c_to_f(num(c, 1).unwrap_or(0.0)));
            let s = r.cm_box.replace_all(&s, |c: &regex::Captures| {
                let dims: Vec<String> = (1..=3).filter_map(|i| num(c, i)).map(|v| fraction((v / 2.54 * 2.0).round() / 2.0)).collect();
                format!("{} in", dims.join("×"))
            });
            r.cm_one.replace_all(&s, |c: &regex::Captures| format!("{} in", fraction((num(c, 1).unwrap_or(0.0) / 2.54 * 2.0).round() / 2.0))).to_string()
        }
    }
}

/// Which system a recipe is mostly written in (by its ingredient units).
pub fn written_in(ingredients: &str) -> System {
    let (mut metric, mut us) = (0, 0);
    for line in ingredients.lines() {
        if let Some(u) = parse(line).and_then(|i| i.unit) {
            if u.kind != Kind::Other {
                if u.metric { metric += 1 } else { us += 1 }
            }
        }
    }
    if metric > us { System::Metric } else { System::Us }
}

/// "flour, butter, eggs" for list view.
pub fn ingredient_names(ingredients: &str) -> String {
    let mut seen: Vec<String> = vec![];
    let mut out: Vec<String> = vec![];
    for line in ingredients.lines() {
        if let Some(i) = parse(line) {
            if !i.name.is_empty() && !seen.contains(&i.key) {
                seen.push(i.key.clone());
                out.push(i.name.clone());
            }
        }
    }
    out.join(", ")
}

// ---------- shopping lists ----------

#[derive(Debug, Clone)]
pub struct ShoppingRow {
    pub name: String,
    pub key: String,
    /// "Egg Bread (⅔ cup), Pancakes (1 cup)"
    pub recipes: String,
    pub total: String,
}

/// Merge the ingredients of several recipes: one row per ingredient, sorted.
/// `recipes` is (title, ingredients text).
pub fn shopping_list(recipes: &[(String, String)], target: System) -> Vec<ShoppingRow> {
    struct Acc {
        name: String,
        key: String,
        uses: Vec<String>,
        // bucket -> base amount
        weight: f64,
        liquid: f64,
        solid_volume: f64,
        count: f64,
        others: BTreeMap<String, (f64, &'static Unit)>,
        any_amount: bool,
    }
    let mut map: BTreeMap<String, Acc> = BTreeMap::new();
    for (title, text) in recipes {
        for line in text.lines() {
            let Some(ing) = parse(line) else { continue };
            if ing.name.is_empty() {
                continue;
            }
            let acc = map.entry(ing.key.clone()).or_insert_with(|| Acc {
                name: ing.name.clone(),
                key: ing.key.clone(),
                uses: vec![],
                weight: 0.0,
                liquid: 0.0,
                solid_volume: 0.0,
                count: 0.0,
                others: BTreeMap::new(),
                any_amount: false,
            });
            let use_text = match amount_text(&ing, Some(target)) {
                Some(a) => format!("{title} ({a})"),
                None => title.clone(),
            };
            acc.uses.push(use_text);
            let Some(lo) = ing.qty else { continue };
            let v = ing.qty_hi.unwrap_or(lo); // buy enough for the top of a range
            acc.any_amount = true;
            match ing.unit {
                None => acc.count += v,
                Some(u) => match u.kind {
                    Kind::Weight => acc.weight += v * u.factor,
                    Kind::Volume if ing.liquid || u.metric => acc.liquid += v * u.factor,
                    Kind::Volume => acc.solid_volume += v * u.factor,
                    Kind::Other => {
                        let e = acc.others.entry(u.singular.to_string()).or_insert((0.0, u));
                        e.0 += v;
                    }
                },
            }
        }
    }
    map.into_values()
        .map(|a| {
            let mut parts = vec![];
            if a.weight > 0.0 {
                parts.push(if target == System::Metric { metric_amount(a.weight, Kind::Weight) } else { us_amount(a.weight, Kind::Weight) });
            }
            if a.liquid > 0.0 {
                parts.push(if target == System::Metric { metric_amount(a.liquid, Kind::Volume) } else { us_amount(a.liquid, Kind::Volume) });
            }
            if a.solid_volume > 0.0 {
                parts.push(us_amount(a.solid_volume, Kind::Volume));
            }
            for (_, (v, u)) in &a.others {
                parts.push(format!("{} {}", fraction(*v), if *v > 1.0 { u.plural } else { u.singular }));
            }
            if a.count > 0.0 {
                parts.push(fraction(a.count));
            }
            ShoppingRow {
                name: a.name,
                key: a.key,
                recipes: a.uses.join(", "),
                total: if a.any_amount { parts.join(" + ") } else { String::new() },
            }
        })
        .collect()
}

// ---------- shopping list quantities ----------

/// "2 cups" -> (2.0, cup). Just an amount, nothing else.
fn parse_amount(s: &str) -> Option<(f64, Option<&'static Unit>)> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let ing = parse(&format!("{s} zzitem"))?;
    if ing.name != "zzitem" {
        return None;
    }
    Some((ing.qty?, ing.unit))
}

/// Add one quantity to another for the shopping list:
/// "1 cup" + "1 cup" = "2 cups", "2" + "1" = "3", "1 cup" + "2 tbsp" = "1 cup + 2 tbsp",
/// and anything unreadable is kept side by side.
pub fn add_quantities(a: &str, b: &str, liquid: bool) -> String {
    let (a, b) = (a.trim(), b.trim());
    if a.is_empty() {
        return b.to_string();
    }
    if b.is_empty() {
        return a.to_string();
    }
    if b.contains(" + ") {
        return b.split(" + ").fold(a.to_string(), |sum, part| add_quantities(&sum, part, liquid));
    }
    let Some((bv, bu)) = parse_amount(b) else { return format!("{a} + {b}") };
    let mut parts: Vec<String> = a.split(" + ").map(|p| p.to_string()).collect();
    for part in parts.iter_mut() {
        let Some((av, au)) = parse_amount(part) else { continue };
        let merged = match (au, bu) {
            (None, None) => Some(fraction(av + bv)),
            (Some(x), Some(y)) if x.kind == y.kind && x.kind != Kind::Other => {
                let base = av * x.factor + bv * y.factor;
                Some(match (x.kind, x.metric) {
                    (Kind::Weight, true) => metric_amount(base, Kind::Weight),
                    (Kind::Weight, false) => us_amount(base, Kind::Weight),
                    (_, true) => metric_amount(base, Kind::Volume),
                    // US volumes: liquids may become cups; tsp/tbsp/cups read naturally either way
                    (_, false) => {
                        let _ = liquid;
                        us_amount(base, Kind::Volume)
                    }
                })
            }
            (Some(x), Some(y)) if x.singular == y.singular => {
                let t = av + bv;
                Some(format!("{} {}", fraction(t), if t > 1.0 { x.plural } else { x.singular }))
            }
            _ => None,
        };
        if let Some(m) = merged {
            *part = m;
            return parts.join(" + ");
        }
    }
    parts.push(b.to_string());
    parts.join(" + ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Ingredient {
        parse(s).unwrap()
    }

    #[test]
    fn reads_quantities() {
        assert_eq!(p("- 2 1/4 cups all-purpose flour, sifted").qty, Some(2.25));
        assert_eq!(p("1½ tsp salt").qty, Some(1.5));
        assert_eq!(p("1-1/2 cups milk").qty, Some(1.5));
        assert_eq!(p("1—3/4 cup shortening").qty, Some(1.75));
        assert_eq!(p("½ Tablesp. packed light brown sugar").qty, Some(0.5));
        assert_eq!(p("2.5 tbs sugar").qty, Some(2.5));
        let r = p("2-3 cloves garlic");
        assert_eq!((r.qty, r.qty_hi), (Some(2.0), Some(3.0)));
        assert_eq!(p("a pinch of salt").qty, Some(1.0));
        assert_eq!(p("salt to taste").qty, None);
    }

    #[test]
    fn reads_units_and_names() {
        let i = p("- 2 1/4 cups all-purpose flour, sifted");
        assert_eq!((i.unit.unwrap().singular, i.name.as_str()), ("cup", "all-purpose flour"));
        let i = p("2 (15-oz.) cans Hunt's Tomato Sauce, Italian");
        assert_eq!((i.unit.unwrap().singular, i.name.as_str()), ("can", "hunt's tomato sauce"));
        assert_eq!(p("1 T butter").unit.unwrap().singular, "tbsp");
        assert_eq!(p("1 t baking soda").unit.unwrap().singular, "tsp");
        assert!(p("2 large eggs").unit.is_none());
        assert_eq!(p("2 large eggs").name, "eggs");
        assert_eq!(p("2 large eggs").key, "egg");
        assert_eq!(p("1 egg").key, "egg");
        assert_eq!(p("1 lb. mild bulk pork sausage").unit.unwrap().singular, "lb");
        assert_eq!(p("12 manicotti noodles, cooked, rinsed and drained").name, "manicotti noodles");
        assert_eq!(p("freshly ground black pepper").name, "black pepper");
        assert_eq!(p("1 1/2 c spicy sausage").unit.unwrap().singular, "cup");
        assert_eq!(p("250 g flour").unit.unwrap().singular, "g");
        assert!(p("1 garlic bulb").unit.is_none());
        let f = p("1 c. à table (15 ml) de beurre salé");
        assert_eq!((f.unit.unwrap().singular, f.name.as_str()), ("tbsp", "beurre salé"));
        let f = p("Une pincée de sel");
        assert_eq!((f.qty, f.unit.unwrap().singular, f.name.as_str()), (Some(1.0), "pinch", "sel"));
        assert_eq!(p("3 œufs").name, "œufs");
        assert_eq!(p("2 tasses de lait").unit.unwrap().singular, "cup");
        assert_eq!(p("12 oz. can evaporated milk").name, "evaporated milk");
        assert_eq!(p("2 tb chicken base").unit.unwrap().singular, "tbsp");
        let i = p("7 (6-oz. can Hunt's Tomato Paste");
        assert_eq!((i.unit.unwrap().singular, i.name.as_str()), ("can", "hunt's tomato paste"));
    }

    #[test]
    fn liquids() {
        assert!(p("2/3 cup milk").liquid);
        assert!(p("1 tsp vanilla extract").liquid);
        assert!(!p("1 cup flour").liquid);
        assert!(!p("8 oz cream cheese").liquid);
        assert!(!p("1 cup milk chocolate chips").liquid);
        assert!(!p("1 teaspoon Baking soda").liquid);
    }

    #[test]
    fn converts_lines() {
        assert_eq!(convert_line("- 2/3 cup milk", System::Metric), "- 160 ml milk");
        assert_eq!(convert_line("- 2 cups flour", System::Metric), "- 2 cups flour"); // solids stay
        assert_eq!(convert_line("- 1 lb. mild bulk pork sausage", System::Metric), "- 455 g mild bulk pork sausage");
        assert_eq!(convert_line("- 8 oz cream cheese", System::Metric), "- 225 g cream cheese");
        assert_eq!(convert_line("- 250 g butter", System::Us), "- 8 ¾ oz butter");
        assert_eq!(convert_line("- 500 ml milk", System::Us), "- 2 ⅛ cups milk");
        assert_eq!(convert_line("- 1 tsp vanilla", System::Metric), "- 5 ml vanilla");
        assert_eq!(convert_line("- 2 large eggs", System::Metric), "- 2 large eggs");
        assert_eq!(convert_line("- 1 qt water", System::Metric), "- 945 ml water");
        assert_eq!(convert_line("- 1 c. à table (15 ml) de beurre salé", System::Us), "- 1 c. à table (1 tbsp) de beurre salé");
    }

    #[test]
    fn converts_text() {
        assert_eq!(convert_text("Bake at 350°F for 40 minutes.", System::Metric), "Bake at 175°C for 40 minutes.");
        assert_eq!(convert_text("Bake in 425° oven", System::Metric), "Bake in 220°C oven");
        assert_eq!(convert_text("Preheat to 180°C.", System::Us), "Preheat to 350°F.");
        assert_eq!(convert_text("In 13x9x2-inch baking dish", System::Metric), "In 33×23×5 cm baking dish");
        assert_eq!(convert_text("a 9-inch pie plate", System::Metric), "a 23 cm pie plate");
        assert_eq!(convert_text("about 2½ inches apart", System::Metric), "about 6 cm apart");
        assert_eq!(convert_text("350°F", System::Metric), "175°C");
        assert_eq!(convert_text("1 c. à table (15 ml) de beurre salé", System::Us), "1 c. à table (1 tbsp) de beurre salé");
        assert_eq!(convert_text("2 (15-oz.) cans tomato sauce", System::Metric), "2 (425 g) cans tomato sauce");
        assert_eq!(convert_text("add 250 g of sugar", System::Us), "add 8 ¾ oz of sugar");
    }

    #[test]
    fn shopping_totals() {
        let rows = shopping_list(
            &[
                ("Egg Bread".into(), "- 2/3 cup milk\n- 2 large eggs\n- 3 cups bread flour".into()),
                ("Pancakes".into(), "- 1 cup milk\n- 1 egg\n- 1 1/2 cups bread flour".into()),
            ],
            System::Us,
        );
        let milk = rows.iter().find(|r| r.name == "milk").unwrap();
        assert_eq!(milk.recipes, "Egg Bread (⅔ cup), Pancakes (1 cup)");
        assert_eq!(milk.total, "1 ⅔ cups");
        let eggs = rows.iter().find(|r| r.name == "eggs").unwrap();
        assert_eq!(eggs.total, "3");
        let flour = rows.iter().find(|r| r.name == "bread flour").unwrap();
        assert_eq!(flour.total, "4 ½ cups");
        let mix = shopping_list(&[("A".into(), "- 1 cup sugar\n- 1 tbsp cinnamon".into()), ("B".into(), "- 1 tablespoon sugar\n- 1 tsp cinnamon".into())], System::Us);
        assert_eq!(mix.iter().find(|r| r.name == "sugar").unwrap().total, "1 cup + 1 tbsp");
        assert_eq!(mix.iter().find(|r| r.name == "cinnamon").unwrap().total, "1 ⅓ tbsp");
        // Metric: milk in ml, flour stays in cups
        let m = shopping_list(&[("A".into(), "- 1 cup milk\n- 2 cups flour".into()), ("B".into(), "- 250 ml milk".into())], System::Metric);
        assert_eq!(m.iter().find(|r| r.name == "milk").unwrap().total, "485 ml");
        assert_eq!(m.iter().find(|r| r.name == "flour").unwrap().total, "2 cups");
    }

    #[test]
    fn adding_quantities() {
        assert_eq!(add_quantities("1 cup", "1 cup", false), "2 cups");
        assert_eq!(add_quantities("2", "1", false), "3");
        assert_eq!(add_quantities("1 cup", "2 tbsp", false), "1 ⅛ cups");
        assert_eq!(add_quantities("1 cup", "1 tbsp", false), "1 cup + 1 tbsp");
        assert_eq!(add_quantities("450 g", "1 lb", false), "905 g");
        assert_eq!(add_quantities("1 lb", "8 oz", false), "1 ½ lb");
        assert_eq!(add_quantities("1 can", "2 cans", false), "3 cans");
        assert_eq!(add_quantities("2 cans + 1 cup", "1 cup", false), "2 cans + 2 cups");
        assert_eq!(add_quantities("", "2 eggs", false), "2 eggs");
        assert_eq!(add_quantities("a few", "2", false), "a few + 2");
    }

    #[test]
    fn names_for_list_view() {
        assert_eq!(ingredient_names("- 2 cups flour\n- 2 large eggs\n- 1 egg yolk\n- 1 egg\n### Topping\n- 1 tsp cinnamon"), "flour, eggs, egg yolk, cinnamon");
    }
}


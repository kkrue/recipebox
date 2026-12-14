//! Turning a recipe typed into the New Recipe form into the app's format.
//!
//! The form is forgiving: one ingredient or step per line, with or without
//! bullets or numbers. Step photos are placed with "[Photo 3]" markers in the
//! instructions, which go with the step they follow.

/// A step photo's marker in the instructions box.
pub fn marker(n: u32) -> String {
    format!("[Photo {n}]")
}

/// "[Photo 3]" markers in a line, and the line without them.
fn take_markers(line: &str) -> (Vec<u32>, String) {
    let mut found = Vec::new();
    let mut rest = String::new();
    let mut s = line;
    while let Some(i) = s.find("[Photo ") {
        let after = &s[i + 7..];
        let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() && after[digits.len()..].starts_with(']') {
            rest.push_str(&s[..i]);
            found.push(digits.parse().unwrap_or(0));
            s = &after[digits.len() + 1..];
        } else {
            rest.push_str(&s[..i + 7]);
            s = after;
        }
    }
    rest.push_str(s);
    (found, rest.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// Drop a leading "1.", "1)", "Step 1:", "-", "•" or "*".
fn strip_lead(line: &str) -> &str {
    let mut l = line.trim();
    for b in ["- ", "• ", "* ", "– "] {
        if let Some(r) = l.strip_prefix(b) {
            l = r.trim_start();
        }
    }
    let lower = l.to_lowercase();
    if lower.starts_with("step ") {
        let after = &l[5..];
        let d = after.chars().take_while(|c| c.is_ascii_digit()).count();
        if d > 0 {
            let r = after[d..].trim_start_matches([':', '.', ')', ' ']);
            return r.trim_start();
        }
    }
    let d = l.chars().take_while(|c| c.is_ascii_digit()).count();
    if d > 0 {
        if let Some(r) = l[d..].strip_prefix('.').or_else(|| l[d..].strip_prefix(')')) {
            return r.trim_start();
        }
    }
    l
}

/// A first go at the tan box from free text, until the AI has a look:
/// "Oven: 350°F" lines become a label and value, other lines just a value.
pub fn facts(text: &str) -> Vec<crate::model::Fact> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| match l.split_once(':') {
            Some((a, b)) if !a.trim().is_empty() && a.len() <= 30 && !b.trim().is_empty() => {
                crate::model::Fact { label: a.trim().to_string(), value: b.trim().to_string() }
            }
            _ => crate::model::Fact { label: String::new(), value: l.to_string() },
        })
        .collect()
}

/// Ingredients: "- item" lines, and "### Group" for lines starting with "#".
pub fn ingredients(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| match l.strip_prefix('#') {
            Some(h) => format!("### {}", h.trim_start_matches('#').trim()),
            None => format!("- {}", strip_lead(l)),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Instructions as numbered steps ("# Heading" lines kept), and which step
/// each step photo goes with: (photo number, step number from 1).
/// A marker on a line of its own goes with the step before it (or the first
/// step, if it comes before any).
pub fn instructions(text: &str) -> (String, Vec<(u32, i64)>) {
    let mut out = Vec::new();
    let mut places = Vec::new();
    let mut waiting = Vec::new(); // markers seen before the first step
    let mut n = 0i64;
    for line in text.lines() {
        let (marks, rest) = take_markers(line.trim());
        if let Some(h) = rest.strip_prefix('#') {
            out.push(format!("# {}", h.trim_start_matches('#').trim()));
            for m in marks {
                if n == 0 { waiting.push(m) } else { places.push((m, n)) }
            }
            continue;
        }
        let step = strip_lead(&rest);
        if !step.is_empty() {
            n += 1;
            out.push(format!("{n}. {step}"));
            for m in waiting.drain(..) {
                places.push((m, n));
            }
        }
        for m in marks {
            if n == 0 { waiting.push(m) } else { places.push((m, n)) }
        }
    }
    // Markers with no step at all go with step 1.
    places.extend(waiting.into_iter().map(|m| (m, 1)));
    (out.join("\n"), places)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_details() {
        let f = facts("Oven: 350°F\nmakes 2 quarts\n\nChill: 1 hour");
        assert_eq!(f.len(), 3);
        assert_eq!((f[0].label.as_str(), f[0].value.as_str()), ("Oven", "350°F"));
        assert_eq!((f[1].label.as_str(), f[1].value.as_str()), ("", "makes 2 quarts"));
    }

    #[test]
    fn ingredient_lines() {
        let t = "1 cup butter\n\n- 2 eggs\n• 1 tsp vanilla\n# Frosting\n2 cups sugar";
        assert_eq!(ingredients(t), "- 1 cup butter\n- 2 eggs\n- 1 tsp vanilla\n### Frosting\n- 2 cups sugar");
    }

    #[test]
    fn steps_and_photos() {
        let t = "[Photo 4]\nCream the butter.\n[Photo 1]\n2) Add the eggs. [Photo 2]\n\n# Baking\nStep 3: Bake 10 minutes.\n[Photo 3]\n[Photo 7";
        let (s, p) = instructions(t);
        assert_eq!(s, "1. Cream the butter.\n2. Add the eggs.\n# Baking\n3. Bake 10 minutes.\n4. [Photo 7");
        assert_eq!(p, vec![(4, 1), (1, 1), (2, 2), (3, 3)]);
        // Steps count the way the app numbers them.
        assert_eq!(crate::ai::steps(&s).len(), 4);
    }

    #[test]
    fn photos_without_steps() {
        let (s, p) = instructions("[Photo 1]");
        assert_eq!(s, "");
        assert_eq!(p, vec![(1, 1)]);
    }
}

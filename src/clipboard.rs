//! A web address on the clipboard, for Actions → Add URL.

/// The web address in this text, if that's what it is: the text itself, or
/// the first http(s) address in it.
pub fn url_in(text: &str) -> Option<String> {
    let t = text.trim();
    if let Some(u) = t.split_whitespace().find(|w| w.starts_with("http://") || w.starts_with("https://")) {
        return Some(u.to_string());
    }
    // "www.example.com/pie" or "example.com/pie", the way browsers show it.
    let host = t.split('/').next().unwrap_or("");
    let ok = !t.contains(char::is_whitespace)
        && !t.contains('@')
        && host.split('.').count() >= 2
        && host.split('.').all(|p| !p.is_empty())
        && host.rsplit('.').next().is_some_and(|p| p.len() >= 2 && p.chars().all(|c| c.is_ascii_alphabetic()))
        && (host.starts_with("www.") || t.contains('/'));
    ok.then(|| format!("https://{t}"))
}

/// The address to add, read when the user asks for it.
pub fn read_url() -> Option<String> {
    url_in(&arboard::Clipboard::new().ok()?.get_text().ok()?)
}

/// Find out whether there's a web address on the clipboard, then call `then`
/// (maybe a moment later, on another thread).
#[cfg(target_os = "macos")]
pub fn check(then: impl Fn(bool) + Send + Sync + 'static) {
    use objc2::runtime::NSObjectProtocol;
    use objc2::sel;
    use objc2_app_kit::{NSPasteboard, NSPasteboardDetectionPattern, NSPasteboardDetectionPatternProbableWebURL};
    use objc2_foundation::{NSError, NSSet};
    let board = NSPasteboard::generalPasteboard();
    // macOS can ask the user before letting an app read the clipboard. This
    // only asks what kind of thing is on it, so it never bothers anyone.
    if board.respondsToSelector(sel!(detectPatternsForPatterns:completionHandler:)) {
        let block = block2::RcBlock::new(move |found: *mut NSSet<NSPasteboardDetectionPattern>, _: *mut NSError| {
            // Safety: the system passes a valid set, or null on failure.
            then(unsafe { found.as_ref() }.is_some_and(|s| s.count() > 0));
        });
        unsafe { board.detectPatternsForPatterns_completionHandler(&NSSet::from_slice(&[NSPasteboardDetectionPatternProbableWebURL]), &block) };
    } else {
        then(read_url().is_some());
    }
}

#[cfg(not(target_os = "macos"))]
pub fn check(then: impl Fn(bool) + Send + Sync + 'static) {
    then(read_url().is_some());
}

#[cfg(test)]
mod tests {
    use super::url_in;

    #[test]
    fn finds_addresses() {
        assert_eq!(url_in(" https://example.com/pie \n").as_deref(), Some("https://example.com/pie"));
        assert_eq!(url_in("Best Pie\nhttps://example.com/pie").as_deref(), Some("https://example.com/pie"));
        assert_eq!(url_in("www.example.com").as_deref(), Some("https://www.example.com"));
        assert_eq!(url_in("example.com/pie").as_deref(), Some("https://example.com/pie"));
        for no in ["", "Meatloaf", "2 lb ground beef", "1/2 cup", "mom@example.com", "notes.txt", "1.5/2"] {
            assert_eq!(url_in(no), None, "{no}");
        }
    }
}

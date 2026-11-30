/// Lowercase, ASCII-only identifier suitable for file names and CLI arguments.
pub fn slugify(title: &str) -> String {
    let mut slug = String::with_capacity(title.len());
    let mut pending_dash = false;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            if pending_dash && !slug.is_empty() {
                slug.push('-');
            }
            pending_dash = false;
            slug.push(ch.to_ascii_lowercase());
        } else if !matches!(ch, '\'' | '\u{2019}') {
            pending_dash = true;
        }
    }
    if slug.is_empty() { "game".into() } else { slug }
}

/// Key used for alphabetical ordering: case-folded with leading English articles removed.
pub fn sort_title(title: &str) -> String {
    let lowered = title.trim().to_lowercase();
    for article in ["the ", "a ", "an "] {
        if let Some(rest) = lowered.strip_prefix(article)
            && !rest.trim().is_empty()
        {
            return rest.trim_start().to_string();
        }
    }
    lowered
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugify_collapses_punctuation() {
        assert_eq!(slugify("Baldur's Gate 3"), "baldurs-gate-3");
        assert_eq!(
            slugify("  Hades II: Early Access "),
            "hades-ii-early-access"
        );
        assert_eq!(slugify("???"), "game");
    }

    #[test]
    fn sort_title_drops_leading_articles() {
        assert_eq!(sort_title("The Witcher 3"), "witcher 3");
        assert_eq!(sort_title("An Untitled Story"), "untitled story");
        assert_eq!(sort_title("The"), "the");
        assert_eq!(sort_title("Theme Hospital"), "theme hospital");
    }
}

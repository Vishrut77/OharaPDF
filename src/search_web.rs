//! Pure search-in-browser query preparation, percent-encoding, and engine templates.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchEngine {
    Google,
    Bing,
    DuckDuckGo,
    Brave,
    Custom,
}

impl SearchEngine {
    pub const ALL: [Self; 5] = [
        Self::Google,
        Self::Bing,
        Self::DuckDuckGo,
        Self::Brave,
        Self::Custom,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Google => "Google",
            Self::Bing => "Bing",
            Self::DuckDuckGo => "DuckDuckGo",
            Self::Brave => "Brave",
            Self::Custom => "Custom",
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::Bing => "bing",
            Self::DuckDuckGo => "duckduckgo",
            Self::Brave => "brave",
            Self::Custom => "custom",
        }
    }

    pub fn from_id(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "bing" => Self::Bing,
            "duckduckgo" => Self::DuckDuckGo,
            "brave" => Self::Brave,
            "custom" => Self::Custom,
            _ => Self::Google,
        }
    }

    pub const fn template(self) -> &'static str {
        match self {
            Self::Google => "https://www.google.com/search?q=%s",
            Self::Bing => "https://www.bing.com/search?q=%s",
            Self::DuckDuckGo => "https://duckduckgo.com/?q=%s",
            Self::Brave => "https://search.brave.com/search?q=%s",
            Self::Custom => "",
        }
    }
}

/// Normalize whitespace, trim, and cut to 300 characters on a char boundary.
pub fn prepare_search_query(raw: &str) -> Option<String> {
    let mut out = String::new();
    for word in raw.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    if out.is_empty() {
        return None;
    }
    if out.chars().count() > 300 {
        let end = out.char_indices().nth(300).map_or(out.len(), |(i, _)| i);
        out.truncate(end);
    }
    Some(out)
}

/// UTF-8 percent-encode a query string so ASCII, Hindi, Gujarati, and symbols are safe in URLs.
pub fn percent_encode_query(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(*b as char),
            b' ' => out.push_str("%20"),
            other => {
                out.push('%');
                out.push(hex_upper(other >> 4));
                out.push(hex_upper(other & 0x0F));
            }
        }
    }
    out
}

fn hex_upper(n: u8) -> char {
    match n {
        0..=9 => (b'0' + n) as char,
        _ => (b'A' + (n - 10)) as char,
    }
}

pub fn validate_custom_template(tpl: &str) -> Result<(), &'static str> {
    let t = tpl.trim();
    if !t.starts_with("https://") {
        return Err("Custom URL must start with https://");
    }
    if !t.contains("%s") {
        return Err("Custom URL must contain %s");
    }
    Ok(())
}

pub fn build_search_url(engine: SearchEngine, custom_tpl: &str, selected_text: &str) -> Result<String, &'static str> {
    let query = prepare_search_query(selected_text).ok_or("No text selected.")?;
    let tpl = if engine == SearchEngine::Custom {
        validate_custom_template(custom_tpl)?;
        custom_tpl.trim()
    } else {
        engine.template()
    };
    let encoded = percent_encode_query(&query);
    let url = tpl.replacen("%s", &encoded, 1);
    if !url.starts_with("https://") {
        return Err("Only https:// search URLs are allowed.");
    }
    Ok(url)
}

/// First 40 characters of the prepared selection text for the menu tooltip.
pub fn tooltip_preview_40(raw: &str) -> String {
    let Some(clean) = prepare_search_query(raw) else {
        return String::new();
    };
    if clean.chars().count() <= 40 {
        return clean;
    }
    let end = clean.char_indices().nth(40).map_or(clean.len(), |(i, _)| i);
    format!("{}...", &clean[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepares_and_encodes_unicode_queries_and_rejects_empty() {
        assert_eq!(prepare_search_query("   \n\t  "), None);
        assert_eq!(
            prepare_search_query("  hello \n\t world   pdf  "),
            Some("hello world pdf".to_string())
        );
        let long_hi: String = std::iter::repeat('क').take(350).collect();
        assert_eq!(prepare_search_query(&long_hi).unwrap().chars().count(), 300);

        let url = build_search_url(SearchEngine::Google, "", "हिन्दी ગુજરાતી").unwrap();
        assert!(url.starts_with("https://www.google.com/search?q=%E0%A4%B9"));
        assert!(url.contains("%20%E0%AA%97"));
    }

    #[test]
    fn validates_custom_https_templates_and_tooltip_preview() {
        assert!(validate_custom_template("http://example.com/?q=%s").is_err());
        assert!(validate_custom_template("https://example.com/?q=abc").is_err());
        assert!(validate_custom_template("https://kagi.com/search?q=%s").is_ok());
        assert_eq!(
            build_search_url(SearchEngine::Custom, "https://kagi.com/search?q=%s", "rust pdf").unwrap(),
            "https://kagi.com/search?q=rust%20pdf"
        );
        assert_eq!(tooltip_preview_40("a".repeat(50).as_str()).chars().count(), 43);
    }
}

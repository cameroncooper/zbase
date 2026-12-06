//! The person's own API key. It is only ever held in this type, whose `Debug`
//! never prints it, and in the OS secret store.
use std::fmt;

#[derive(Clone)]
pub struct ApiKey(String);

impl ApiKey {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into().trim().to_string())
    }

    /// The raw key. Call this only where it is sent in its one header or
    /// saved to the secret store.
    pub fn expose_secret(&self) -> &str {
        &self.0
    }

    /// The last four characters (or the whole key if shorter), for "Key saved
    /// (ends …1234)".
    pub fn last_four(&self) -> String {
        let count = self.0.chars().count();
        self.0.chars().skip(count.saturating_sub(4)).collect()
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiKey(<redacted>)")
    }
}

/// Pasted text as a key would have been copied: whitespace, invisible
/// characters a web page may add (zero-width spaces, a byte-order mark) and
/// one pair of quotes around it removed. The service's own shape check
/// (`service::looks_like_key`) then decides whether it is a key.
pub fn clean_pasted(text: &str) -> &str {
    fn invisible(c: char) -> bool {
        c.is_whitespace()
            || matches!(
                c,
                '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{2060}' | '\u{feff}' | '\u{00ad}'
            )
    }
    let text = text.trim_matches(invisible);
    let unquoted = text
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .or_else(|| {
            text.strip_prefix('\'')
                .and_then(|rest| rest.strip_suffix('\''))
        });
    unquoted.unwrap_or(text).trim_matches(invisible)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token() -> String {
        format!(
            "sk-{}",
            "a1b2c3d4e5".repeat(5).chars().take(42).collect::<String>()
        )
    }

    #[test]
    fn debug_never_shows_the_key() {
        let key = ApiKey::new(token());
        let shown = format!("{key:?}");
        assert_eq!(shown, "ApiKey(<redacted>)");
        assert!(!shown.contains(&token()));
        assert!(!format!("{:?}", Some(key)).contains("a1b2"));
    }

    #[test]
    fn new_trims_and_last_four_works() {
        let key = ApiKey::new(format!("  {}\n", token()));
        assert_eq!(key.expose_secret(), token());
        assert_eq!(key.last_four(), "e5a1");
        assert_eq!(ApiKey::new("ab").last_four(), "ab");
    }

    #[test]
    fn clean_pasted_removes_what_a_copy_adds_and_nothing_else() {
        let text = token();
        assert_eq!(clean_pasted(&text), text);
        assert_eq!(clean_pasted(&format!("  {text}\n")), text);
        assert_eq!(clean_pasted(&format!("\u{feff}{text}\u{200b}")), text);
        assert_eq!(clean_pasted(&format!("\"{text}\"")), text);
        assert_eq!(clean_pasted(&format!(" '{text}' \u{a0}")), text);
        // An unmatched or inner quote is part of the text, not a wrapper.
        assert_eq!(clean_pasted(&format!("\"{text}")), format!("\"{text}"));
        assert_eq!(clean_pasted("a\"b"), "a\"b");
        assert_eq!(clean_pasted(""), "");
        assert_eq!(clean_pasted("\"\""), "");
    }
}

//! The saved preferences of Catch me up: whether it is on, whether a key is
//! saved, and the conversations the person chose not to be asked about again.
//! The key itself is never here; it lives in the OS secret store.
use std::collections::HashSet;

use super::key::{ApiKey, clean_pasted};
use super::secret_store::{SecretError, SecretStore};
use super::service::looks_like_key;

const ENABLED_KEY: &str = "catch_up.enabled";
const KEY_SAVED_KEY: &str = "catch_up.key_saved";
const DONT_ASK_KEY: &str = "catch_up.dont_ask";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CatchUpSettings {
    /// Off for everyone until turned on in Settings.
    pub enabled: bool,
    /// Only the fact that a key is saved; the key is in the secret store.
    pub key_saved: bool,
    /// Conversation ids for which the person chose "Don't ask again".
    pub dont_ask: HashSet<String>,
}

impl CatchUpSettings {
    /// Turns the feature on or off. Turning it off forgets every
    /// "Don't ask again", so the next use asks first.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.dont_ask.clear();
        }
    }

    /// Records whether a key is saved. Removing the key forgets every
    /// "Don't ask again".
    pub fn set_key_saved(&mut self, saved: bool) {
        self.key_saved = saved;
        if !saved {
            self.dont_ask.clear();
        }
    }

    /// Applies one `key=value` line of the settings file if it belongs to
    /// Catch me up; returns whether it did. Unknown `catch_up.*` lines are
    /// claimed and dropped, so nothing else is ever read from them.
    pub(crate) fn parse_line(&mut self, key: &str, value: &str) -> bool {
        match key {
            ENABLED_KEY => self.enabled = value == "true",
            KEY_SAVED_KEY => self.key_saved = value == "true",
            DONT_ASK_KEY => {
                self.dont_ask = value
                    .split(',')
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .map(str::to_string)
                    .collect();
            }
            other if other.starts_with("catch_up.") => {}
            _ => return false,
        }
        true
    }

    /// Called once every line of the settings file has been read: a "Don't ask
    /// again" list is only ever kept while the feature is on and a key is
    /// saved, however the file came to say otherwise (a hand edit, a restored
    /// backup, a second Zbase writing it).
    pub(crate) fn finish_parse(&mut self) {
        if !self.enabled || !self.key_saved {
            self.dont_ask.clear();
        }
    }

    /// Appends this feature's lines to the settings file text.
    pub(crate) fn serialize_into(&self, content: &mut String) {
        content.push_str(&format!(
            "{ENABLED_KEY}={}\n{KEY_SAVED_KEY}={}\n",
            self.enabled, self.key_saved
        ));
        if self.enabled && self.key_saved && !self.dont_ask.is_empty() {
            let mut ids = self.dont_ask.iter().cloned().collect::<Vec<_>>();
            ids.sort();
            content.push_str(&format!("{DONT_ASK_KEY}={}\n", ids.join(",")));
        }
    }
}

/// The one gate the Catch me up control, its keystroke and its command-palette
/// entry all use (E6): the feature is on. Without a key the control still shows
/// and the panel says no key is saved.
pub fn catch_up_commands_available(settings: &CatchUpSettings) -> bool {
    settings.enabled
}

/// Saves a pasted key to the secret store and records that one is saved.
/// Text that does not look like a key is refused and nothing is stored.
/// Returns the key as saved (invisible characters and quotes around it
/// removed), so the caller can show its last four characters.
pub fn paste_key(
    store: &dyn SecretStore,
    settings: &mut CatchUpSettings,
    pasted: &str,
) -> Result<ApiKey, SecretError> {
    let cleaned = clean_pasted(pasted);
    if !looks_like_key(cleaned) {
        return Err(SecretError::NotAKey);
    }
    let key = ApiKey::new(cleaned);
    store.save(&key)?;
    settings.set_key_saved(true);
    Ok(key)
}

/// Removes the key from the secret store and records that none is saved,
/// even if the store said the item was already missing.
pub fn remove_key(
    store: &dyn SecretStore,
    settings: &mut CatchUpSettings,
) -> Result<(), SecretError> {
    store.remove()?;
    settings.set_key_saved(false);
    Ok(())
}

/// The line shown beside a saved key: only its last four characters.
pub fn key_status_label(key: &ApiKey) -> String {
    key_status_label_ending(&key.last_four())
}

/// The same line from the last four characters alone, so the Settings window
/// never has to hold the key to draw it.
pub fn key_status_label_ending(last_four: &str) -> String {
    format!("Key saved (ends \u{2026}{last_four})")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catch_up::secret_store::MemorySecretStore;

    const GOOD: &str = "sk-fictional-test-key-0000000000001234";

    #[test]
    fn paste_refuses_non_keys_and_saves_good_ones() {
        let store = MemorySecretStore::new();
        let mut settings = CatchUpSettings::default();
        assert!(matches!(
            paste_key(&store, &mut settings, "hello there"),
            Err(SecretError::NotAKey)
        ));
        assert!(!settings.key_saved);
        assert!(store.load().unwrap().is_none());

        let saved = paste_key(&store, &mut settings, &format!("  {GOOD}\n")).unwrap();
        assert!(settings.key_saved);
        assert_eq!(saved.expose_secret(), GOOD);
        assert_eq!(store.load().unwrap().unwrap().expose_secret(), GOOD);
    }

    #[test]
    fn paste_strips_invisible_characters_and_quotes_copied_from_a_web_page() {
        let store = MemorySecretStore::new();
        let mut settings = CatchUpSettings::default();
        for pasted in [
            format!("\u{feff}{GOOD}\u{200b}"),
            format!("\"{GOOD}\""),
            format!("'{GOOD}'\u{a0}"),
        ] {
            let saved = paste_key(&store, &mut settings, &pasted).unwrap();
            assert_eq!(saved.expose_secret(), GOOD, "{pasted:?}");
        }
    }

    #[test]
    fn remove_clears_both_even_when_the_store_was_empty() {
        let store = MemorySecretStore::new();
        let mut settings = CatchUpSettings::default();
        paste_key(&store, &mut settings, GOOD).unwrap();
        remove_key(&store, &mut settings).unwrap();
        assert!(!settings.key_saved);
        assert!(store.load().unwrap().is_none());

        settings.key_saved = true;
        remove_key(&store, &mut settings).unwrap();
        assert!(!settings.key_saved);
    }

    #[test]
    fn label_shows_only_the_last_four() {
        let label = key_status_label(&ApiKey::new(GOOD));
        assert_eq!(label, "Key saved (ends \u{2026}1234)");
        assert!(!label.contains("fictional"));
    }

    fn parsed(raw: &str) -> CatchUpSettings {
        let mut settings = CatchUpSettings::default();
        for line in raw.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            settings.parse_line(key.trim(), value.trim());
        }
        settings
    }

    fn serialized(settings: &CatchUpSettings) -> String {
        let mut content = String::new();
        settings.serialize_into(&mut content);
        content
    }

    #[test]
    fn off_by_default_with_nothing_saved() {
        let settings = CatchUpSettings::default();
        assert!(!settings.enabled);
        assert!(!settings.key_saved);
        assert!(settings.dont_ask.is_empty());
        assert_eq!(parsed(""), settings);
    }

    #[test]
    fn round_trips_every_field() {
        let mut settings = CatchUpSettings::default();
        settings.set_enabled(true);
        settings.set_key_saved(true);
        settings.dont_ask.insert("lighthouse.general".into());
        settings.dont_ask.insert("dm.alicej".into());
        let text = serialized(&settings);
        assert!(text.contains("catch_up.enabled=true\n"));
        assert!(text.contains("catch_up.key_saved=true\n"));
        assert!(text.contains("catch_up.dont_ask=dm.alicej,lighthouse.general\n"));
        assert_eq!(parsed(&text), settings);
    }

    #[test]
    fn turning_off_or_removing_the_key_forgets_dont_ask_again() {
        let mut settings = CatchUpSettings::default();
        settings.set_enabled(true);
        settings.set_key_saved(true);
        settings.dont_ask.insert("lighthouse.general".into());
        settings.set_enabled(false);
        assert!(settings.dont_ask.is_empty());

        settings.set_enabled(true);
        settings.dont_ask.insert("lighthouse.general".into());
        settings.set_key_saved(false);
        assert!(settings.dont_ask.is_empty());
        assert!(settings.enabled);
    }

    #[test]
    fn unknown_catch_up_lines_are_claimed_and_dropped() {
        let mut settings = CatchUpSettings::default();
        assert!(settings.parse_line("catch_up.api_key", "sk-fictional-0000"));
        assert!(settings.parse_line("catch_up.url", "https://evil.example"));
        assert!(!settings.parse_line("theme", "dark"));
        assert_eq!(settings, CatchUpSettings::default());
        let text = serialized(&settings);
        assert!(!text.contains("fictional"));
        assert!(!text.contains("evil.example"));
    }

    #[test]
    fn a_dont_ask_list_in_the_file_is_dropped_while_off_or_without_a_key() {
        for raw in [
            "catch_up.enabled=false\ncatch_up.key_saved=true\ncatch_up.dont_ask=conv1,conv2\n",
            "catch_up.enabled=true\ncatch_up.key_saved=false\ncatch_up.dont_ask=conv1,conv2\n",
            "catch_up.dont_ask=conv1\ncatch_up.enabled=false\n",
        ] {
            let mut settings = parsed(raw);
            settings.finish_parse();
            assert!(settings.dont_ask.is_empty(), "{raw:?}");
            assert!(!serialized(&settings).contains("conv1"));
        }
        // The list is written only while it can apply.
        let mut settings = CatchUpSettings::default();
        settings.dont_ask.insert("conv1".into());
        assert!(!serialized(&settings).contains("conv1"));
        settings.enabled = true;
        settings.key_saved = true;
        assert!(serialized(&settings).contains("catch_up.dont_ask=conv1\n"));
    }

    #[test]
    fn nonsense_values_are_off_and_empty_ids_are_skipped() {
        let settings =
            parsed("catch_up.enabled=yes\ncatch_up.key_saved=1\ncatch_up.dont_ask=, a ,,b,\n");
        assert!(!settings.enabled);
        assert!(!settings.key_saved);
        assert_eq!(
            settings.dont_ask,
            HashSet::from(["a".to_string(), "b".to_string()])
        );
    }
}

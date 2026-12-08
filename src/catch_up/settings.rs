//! The saved preferences of Catch me up: whether it is on, whether Claude Code
//! was found signed in (checked afresh, never saved), and the conversations
//! the person chose not to be asked about again. No key, token or password is
//! ever here.
use std::collections::HashSet;

const ENABLED_KEY: &str = "catch_up.enabled";
const DONT_ASK_KEY: &str = "catch_up.dont_ask";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CatchUpSettings {
    /// Off for everyone until turned on in Settings.
    pub enabled: bool,
    /// Claude Code was found installed and signed in by the latest check. Held
    /// only while Zbase runs: never written to or read from the settings file.
    pub assistant_ready: bool,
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

    /// Records what the latest check of Claude Code found.
    pub fn set_assistant_ready(&mut self, ready: bool) {
        self.assistant_ready = ready;
    }

    /// Applies one `key=value` line of the settings file if it belongs to
    /// Catch me up; returns whether it did. Unknown `catch_up.*` lines (an old
    /// saved-key line included) are claimed and dropped, so nothing else is
    /// ever read from them.
    pub(crate) fn parse_line(&mut self, key: &str, value: &str) -> bool {
        match key {
            ENABLED_KEY => self.enabled = value == "true",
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
    /// again" list is only ever kept while the feature is on, however the file
    /// came to say otherwise (a hand edit, a restored backup, a second Zbase
    /// writing it).
    pub(crate) fn finish_parse(&mut self) {
        if !self.enabled {
            self.dont_ask.clear();
        }
    }

    /// Appends this feature's lines to the settings file text.
    pub(crate) fn serialize_into(&self, content: &mut String) {
        content.push_str(&format!("{ENABLED_KEY}={}\n", self.enabled));
        if self.enabled && !self.dont_ask.is_empty() {
            let mut ids = self.dont_ask.iter().cloned().collect::<Vec<_>>();
            ids.sort();
            content.push_str(&format!("{DONT_ASK_KEY}={}\n", ids.join(",")));
        }
    }
}

/// The one gate the Catch me up control, its keystroke and its command-palette
/// entry all use: the feature is on and Claude Code was found signed in.
pub fn catch_up_commands_available(settings: &CatchUpSettings) -> bool {
    settings.enabled && settings.assistant_ready
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn off_by_default_with_nothing_found() {
        let settings = CatchUpSettings::default();
        assert!(!settings.enabled);
        assert!(!settings.assistant_ready);
        assert!(settings.dont_ask.is_empty());
        assert_eq!(parsed(""), settings);
    }

    #[test]
    fn round_trips_what_is_saved_and_never_the_readiness() {
        let mut settings = CatchUpSettings::default();
        settings.set_enabled(true);
        settings.set_assistant_ready(true);
        settings.dont_ask.insert("lighthouse.general".into());
        settings.dont_ask.insert("dm.alicej".into());
        let text = serialized(&settings);
        assert!(text.contains("catch_up.enabled=true\n"));
        assert!(text.contains("catch_up.dont_ask=dm.alicej,lighthouse.general\n"));
        assert!(!text.contains("assistant_ready"));
        let back = parsed(&text);
        assert!(back.enabled);
        assert!(!back.assistant_ready);
        assert_eq!(back.dont_ask, settings.dont_ask);
    }

    #[test]
    fn turning_off_forgets_dont_ask_again_but_a_lapse_of_the_sign_in_does_not() {
        let mut settings = CatchUpSettings::default();
        settings.set_enabled(true);
        settings.set_assistant_ready(true);
        settings.dont_ask.insert("lighthouse.general".into());
        settings.set_enabled(false);
        assert!(settings.dont_ask.is_empty());

        settings.set_enabled(true);
        settings.dont_ask.insert("lighthouse.general".into());
        settings.set_assistant_ready(false);
        assert!(!settings.dont_ask.is_empty());
        assert!(settings.enabled);
    }

    #[test]
    fn unknown_and_old_catch_up_lines_are_claimed_and_dropped() {
        let mut settings = CatchUpSettings::default();
        assert!(settings.parse_line("catch_up.api_key", "fictional-0000"));
        assert!(settings.parse_line("catch_up.key_saved", "true"));
        assert!(settings.parse_line("catch_up.assistant_ready", "true"));
        assert!(settings.parse_line("catch_up.program", "/Users/fictional/claude"));
        assert!(!settings.parse_line("theme", "dark"));
        assert_eq!(settings, CatchUpSettings::default());
        let text = serialized(&settings);
        assert!(!text.contains("fictional"));
    }

    #[test]
    fn a_dont_ask_list_in_the_file_is_dropped_while_off() {
        let mut settings = parsed("catch_up.dont_ask=conv1,conv2\ncatch_up.enabled=false\n");
        settings.finish_parse();
        assert!(settings.dont_ask.is_empty());
        // The list is written only while it can apply.
        let mut settings = CatchUpSettings::default();
        settings.dont_ask.insert("conv1".into());
        assert!(!serialized(&settings).contains("conv1"));
        settings.enabled = true;
        assert!(serialized(&settings).contains("catch_up.dont_ask=conv1\n"));
    }

    #[test]
    fn the_commands_need_the_feature_on_and_a_signed_in_assistant() {
        let mut settings = CatchUpSettings::default();
        assert!(!catch_up_commands_available(&settings));
        settings.enabled = true;
        assert!(!catch_up_commands_available(&settings));
        settings.assistant_ready = true;
        assert!(catch_up_commands_available(&settings));
    }

    #[test]
    fn nonsense_values_are_off_and_empty_ids_are_skipped() {
        let settings = parsed("catch_up.enabled=yes\ncatch_up.dont_ask=, a ,,b,\n");
        assert!(!settings.enabled);
        assert_eq!(
            settings.dont_ask,
            HashSet::from(["a".to_string(), "b".to_string()])
        );
    }
}

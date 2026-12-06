//! What the Settings window needs to manage the person's key: the saved-key
//! label, the Paste / Check / Remove actions and the one-line notice under the
//! row. Holds no key: the key is read from the secret store when an action
//! needs it and dropped right after. The window owns one of these and drains
//! it on every tick.
use std::sync::{
    Arc,
    mpsc::{self, Receiver},
};

use super::{
    http::HttpTransport,
    secret_store::{SecretError, SecretStore},
    service::{self, VENDOR_NAME},
    settings::{CatchUpSettings, key_status_label_ending, paste_key, remove_key},
    summarizer::SummarizeError,
};

/// The one-line notice shown under the key row after an action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyNotice {
    /// Pasted and stored; the clipboard was emptied so the key does not sit there.
    Saved,
    NotAKey,
    /// The store could not be reached; `String` is its label, never a key.
    StoreUnavailable(String),
    /// The record said a key was saved, but the store holds none (deleted
    /// outside Zbase); the record has been corrected.
    Missing,
    Checking,
    Accepted,
    NotAccepted,
    /// The check did not get an answer about the key; the kind is kept for the
    /// debug log, the person reads one line.
    CouldNotCheck(SummarizeError),
    Removed,
}

/// How the notice is colored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeTone {
    Neutral,
    Good,
    Warning,
    Bad,
}

impl KeyNotice {
    pub fn words(&self) -> String {
        match self {
            Self::Saved => "Key saved. Your clipboard was cleared.".into(),
            Self::NotAKey => format!(
                "That doesn't look like a key. Copy it from {VENDOR_NAME}'s site, then click Paste key."
            ),
            Self::StoreUnavailable(label) => format!("Couldn't reach {label}. Try again."),
            Self::Missing => "No key saved.".into(),
            Self::Checking => "Checking…".into(),
            Self::Accepted => "Key accepted.".into(),
            Self::NotAccepted => "Key not accepted.".into(),
            Self::CouldNotCheck(_) => {
                "Couldn't check the key right now. Try again in a minute.".into()
            }
            Self::Removed => "Key removed.".into(),
        }
    }

    pub fn tone(&self) -> NoticeTone {
        match self {
            Self::Saved | Self::Accepted => NoticeTone::Good,
            Self::NotAKey | Self::Missing | Self::CouldNotCheck(_) => NoticeTone::Warning,
            Self::StoreUnavailable(_) | Self::NotAccepted => NoticeTone::Bad,
            Self::Checking | Self::Removed => NoticeTone::Neutral,
        }
    }
}

/// What the key row shows, computed for one render.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeyRowState {
    /// "No key saved" or "Key saved (ends …ab12)".
    pub status: String,
    pub has_key: bool,
    pub checking: bool,
    pub notice: Option<KeyNotice>,
}

/// Outcome of Paste key, so the window knows whether to empty the clipboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PasteOutcome {
    pub saved: bool,
}

pub struct KeyManagement {
    store: Box<dyn SecretStore>,
    /// The last four characters of the saved key, once read from the store.
    hint: Option<String>,
    hint_loaded: bool,
    notice: Option<KeyNotice>,
    check: Option<Receiver<Result<(), SummarizeError>>>,
}

impl KeyManagement {
    pub fn new(store: Box<dyn SecretStore>) -> Self {
        Self {
            store,
            hint: None,
            hint_loaded: false,
            notice: None,
            check: None,
        }
    }

    /// Reads the store once and makes the record match it: the saved key's
    /// last four characters are kept for the row; a record with nothing behind
    /// it (the item deleted outside Zbase) and an item with no record (a
    /// settings file reset or written by another Zbase) are both corrected.
    /// Returns whether `settings` changed. A store that cannot be reached
    /// leaves the record alone, shows a notice and is not asked again until
    /// the next action or `forget_hint`, so a denied Keychain prompt does not
    /// come back every time Settings opens.
    pub fn refresh_hint(&mut self, settings: &mut CatchUpSettings) -> bool {
        if self.hint_loaded {
            return false;
        }
        self.hint_loaded = true;
        match self.store.load() {
            Ok(Some(key)) => {
                self.hint = Some(key.last_four());
                if settings.key_saved {
                    false
                } else {
                    settings.set_key_saved(true);
                    true
                }
            }
            Ok(None) => {
                self.hint = None;
                if settings.key_saved {
                    settings.set_key_saved(false);
                    true
                } else {
                    false
                }
            }
            Err(error) => {
                // Unknown, not absent: leave the record alone and say so.
                self.notice = Some(Self::store_notice(error));
                false
            }
        }
    }

    /// Makes the next `refresh_hint` read the store again.
    pub fn forget_hint(&mut self) {
        self.hint_loaded = false;
    }

    /// A summary request found the store empty: the record and the key row
    /// say so too, so the panel's "No key saved" and Settings never disagree.
    /// Returns whether `settings` changed.
    pub fn note_missing(&mut self, settings: &mut CatchUpSettings) -> bool {
        self.hint = None;
        self.hint_loaded = true;
        if settings.key_saved {
            settings.set_key_saved(false);
            true
        } else {
            false
        }
    }

    /// Demo scenes about having no key empty the in-memory store, so Settings
    /// shows "No key saved" as the panel does.
    #[cfg(any(test, feature = "demo-fixtures"))]
    pub fn demo_empty_store(&mut self, settings: &mut CatchUpSettings) {
        let _ = self.store.remove();
        self.check = None;
        self.notice = None;
        self.note_missing(settings);
    }

    /// The saved key, read from the store now, for one summary request; the
    /// caller drops it when the request is made. `Ok(None)` only when the
    /// store truly holds none; a store that cannot be read just now (a locked
    /// Keychain, a refused prompt) is its own failure, never "no key" (S20e).
    pub fn load_key(
        &self,
    ) -> Result<Option<super::key::ApiKey>, super::summarizer::SummarizeError> {
        self.store.load().map_err(|error| {
            tracing::debug!(%error, "catch_up.key.load_failed");
            match error {
                SecretError::Unavailable(label) => {
                    super::summarizer::SummarizeError::KeyStoreUnavailable(label)
                }
                SecretError::NotAKey => super::summarizer::SummarizeError::NoKey,
            }
        })
    }

    pub fn row_state(&self, settings: &CatchUpSettings) -> KeyRowState {
        let has_key = settings.key_saved;
        let status = match (&self.hint, has_key) {
            (Some(last_four), true) => key_status_label_ending(last_four),
            (None, true) => "Key saved".into(),
            (_, false) => "No key saved".into(),
        };
        KeyRowState {
            status,
            has_key,
            checking: self.check.is_some(),
            notice: self.notice.clone(),
        }
    }

    /// Paste key: stores the clipboard's text if it is key-shaped. A check of
    /// the previous key still running is dropped, so its verdict is never
    /// shown under the new key.
    pub fn paste(
        &mut self,
        settings: &mut CatchUpSettings,
        clipboard: Option<String>,
    ) -> PasteOutcome {
        self.check = None;
        let pasted = clipboard.unwrap_or_default();
        match paste_key(self.store.as_ref(), settings, &pasted) {
            Ok(key) => {
                self.hint = Some(key.last_four());
                self.hint_loaded = true;
                self.notice = Some(KeyNotice::Saved);
                PasteOutcome { saved: true }
            }
            Err(SecretError::NotAKey) => {
                self.notice = Some(KeyNotice::NotAKey);
                PasteOutcome { saved: false }
            }
            Err(error) => {
                self.notice = Some(Self::store_notice(error));
                PasteOutcome { saved: false }
            }
        }
    }

    pub fn remove(&mut self, settings: &mut CatchUpSettings) {
        self.check = None;
        match remove_key(self.store.as_ref(), settings) {
            Ok(()) => {
                self.hint = None;
                self.hint_loaded = true;
                self.notice = Some(KeyNotice::Removed);
            }
            Err(error) => self.notice = Some(Self::store_notice(error)),
        }
    }

    /// Check key: reads the key from the store and tries it on a free call, off
    /// the UI thread. Returns whether a check started. A record with no key
    /// behind it is corrected (the caller persists `settings` when it changed).
    pub fn start_check(
        &mut self,
        settings: &mut CatchUpSettings,
        transport: Arc<dyn HttpTransport>,
    ) -> bool {
        if self.check.is_some() {
            return false;
        }
        let key = match self.store.load() {
            Ok(Some(key)) => key,
            Ok(None) => {
                self.hint = None;
                self.hint_loaded = true;
                settings.set_key_saved(false);
                self.notice = Some(KeyNotice::Missing);
                return false;
            }
            Err(error) => {
                self.notice = Some(Self::store_notice(error));
                return false;
            }
        };
        let (sender, receiver) = mpsc::channel();
        self.check = Some(receiver);
        self.notice = Some(KeyNotice::Checking);
        std::thread::spawn(move || {
            let result = service::check_key(transport, &key);
            let _ = sender.send(result);
        });
        true
    }

    /// Applies a finished check; returns whether anything changed.
    pub fn drain(&mut self) -> bool {
        let Some(receiver) = &self.check else {
            return false;
        };
        let result = match receiver.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => Err(SummarizeError::Other),
        };
        self.check = None;
        self.notice = Some(match result {
            Ok(()) => KeyNotice::Accepted,
            Err(SummarizeError::KeyNotAccepted) => KeyNotice::NotAccepted,
            Err(error) => {
                tracing::debug!(?error, "catch_up.check_key.no_answer");
                KeyNotice::CouldNotCheck(error)
            }
        });
        true
    }

    fn store_notice(error: SecretError) -> KeyNotice {
        match error {
            SecretError::NotAKey => KeyNotice::NotAKey,
            SecretError::Unavailable(label) => KeyNotice::StoreUnavailable(label),
        }
    }
}

impl std::fmt::Debug for KeyManagement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyManagement")
            .field("store", &self.store.kind())
            .field("hint_loaded", &self.hint_loaded)
            .field("notice", &self.notice)
            .field("checking", &self.check.is_some())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::Mutex,
        time::{Duration, Instant},
    };

    use super::*;
    use crate::catch_up::{
        http::{HttpRequest, HttpResponse, TransportError},
        key::ApiKey,
        secret_store::{MemorySecretStore, SecretStoreKind},
    };

    const FICTIONAL_KEY: &str = "sk-fictional-key-for-tests-0000-ab12";
    const SECOND_KEY: &str = "sk-fictional-second-key-0000000-cd34";

    struct CannedTransport {
        response: Mutex<Option<Result<HttpResponse, TransportError>>>,
        seen: Mutex<Vec<HttpRequest>>,
        /// When set, `send` waits for it before answering, so a test can act
        /// while a check is on its way.
        gate: Option<Arc<(Mutex<bool>, std::sync::Condvar)>>,
    }

    impl CannedTransport {
        fn new(response: Result<HttpResponse, TransportError>) -> Arc<Self> {
            Arc::new(Self {
                response: Mutex::new(Some(response)),
                seen: Mutex::new(Vec::new()),
                gate: None,
            })
        }

        fn gated(response: Result<HttpResponse, TransportError>) -> Arc<Self> {
            Arc::new(Self {
                response: Mutex::new(Some(response)),
                seen: Mutex::new(Vec::new()),
                gate: Some(Arc::new((Mutex::new(false), std::sync::Condvar::new()))),
            })
        }

        fn open_gate(&self) {
            let (open, signal) = &**self.gate.as_ref().expect("a gated transport");
            *open.lock().unwrap() = true;
            signal.notify_all();
        }
    }

    impl HttpTransport for CannedTransport {
        fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
            self.seen.lock().unwrap().push(request);
            if let Some(gate) = &self.gate {
                let (open, signal) = &**gate;
                let mut open = open.lock().unwrap();
                while !*open {
                    open = signal.wait(open).unwrap();
                }
            }
            self.response
                .lock()
                .unwrap()
                .take()
                .unwrap_or(Err(TransportError::Unreachable))
        }
    }

    /// A store whose every call fails, as a locked Keychain would.
    #[derive(Debug)]
    struct BrokenStore;

    impl SecretStore for BrokenStore {
        fn save(&self, _: &ApiKey) -> Result<(), SecretError> {
            Err(SecretError::Unavailable("the test store".into()))
        }
        fn load(&self) -> Result<Option<ApiKey>, SecretError> {
            Err(SecretError::Unavailable("the test store".into()))
        }
        fn remove(&self) -> Result<(), SecretError> {
            Err(SecretError::Unavailable("the test store".into()))
        }
        fn kind(&self) -> SecretStoreKind {
            SecretStoreKind::InMemory
        }
    }

    fn wait_for_check(keys: &mut KeyManagement) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !keys.drain() {
            assert!(Instant::now() < deadline, "the key check never finished");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn status_200() -> Result<HttpResponse, TransportError> {
        Ok(HttpResponse {
            status: 200,
            body: b"{\"input_tokens\": 3}".to_vec(),
        })
    }

    fn status(code: u16) -> Result<HttpResponse, TransportError> {
        Ok(HttpResponse {
            status: code,
            body: b"{\"type\": \"error\"}".to_vec(),
        })
    }

    #[test]
    fn no_key_saved_shows_paste_only() {
        let keys = KeyManagement::new(Box::new(MemorySecretStore::new()));
        let state = keys.row_state(&CatchUpSettings::default());
        assert_eq!(state.status, "No key saved");
        assert!(!state.has_key);
        assert!(!state.checking);
        assert_eq!(state.notice, None);
    }

    #[test]
    fn paste_saves_a_key_and_shows_only_its_last_four() {
        let mut keys = KeyManagement::new(Box::new(MemorySecretStore::new()));
        let mut settings = CatchUpSettings::default();
        let outcome = keys.paste(&mut settings, Some(format!("  {FICTIONAL_KEY}\n")));
        assert!(outcome.saved);
        assert!(settings.key_saved);
        let state = keys.row_state(&settings);
        assert_eq!(state.status, "Key saved (ends …ab12)");
        assert_eq!(state.notice, Some(KeyNotice::Saved));
        assert!(!format!("{keys:?}").contains("fictional"));
        assert!(!state.status.contains("fictional"));
    }

    #[test]
    fn paste_of_something_else_saves_nothing() {
        let mut keys = KeyManagement::new(Box::new(MemorySecretStore::new()));
        let mut settings = CatchUpSettings::default();
        for clipboard in [None, Some(String::new()), Some("hello there".into())] {
            let outcome = keys.paste(&mut settings, clipboard);
            assert!(!outcome.saved);
            assert!(!settings.key_saved);
            assert_eq!(keys.row_state(&settings).notice, Some(KeyNotice::NotAKey));
        }
    }

    #[test]
    fn remove_forgets_the_key_and_the_hint() {
        let mut keys = KeyManagement::new(Box::new(MemorySecretStore::new()));
        let mut settings = CatchUpSettings::default();
        keys.paste(&mut settings, Some(FICTIONAL_KEY.into()));
        settings.dont_ask.insert("lighthouse.general".into());
        keys.remove(&mut settings);
        assert!(!settings.key_saved);
        assert!(settings.dont_ask.is_empty());
        let state = keys.row_state(&settings);
        assert_eq!(state.status, "No key saved");
        assert_eq!(state.notice, Some(KeyNotice::Removed));
    }

    #[test]
    fn check_reports_accepted_refused_and_unreachable() {
        for (response, expected) in [
            (status_200(), KeyNotice::Accepted),
            (status(401), KeyNotice::NotAccepted),
            (status(429), KeyNotice::CouldNotCheck(SummarizeError::Busy)),
            (
                Err(TransportError::Unreachable),
                KeyNotice::CouldNotCheck(SummarizeError::Unreachable),
            ),
        ] {
            let mut keys = KeyManagement::new(Box::new(MemorySecretStore::new()));
            let mut settings = CatchUpSettings::default();
            keys.paste(&mut settings, Some(FICTIONAL_KEY.into()));
            let transport = CannedTransport::new(response);
            assert!(keys.start_check(&mut settings, transport.clone()));
            assert!(keys.row_state(&settings).checking);
            assert_eq!(keys.row_state(&settings).notice, Some(KeyNotice::Checking));
            wait_for_check(&mut keys);
            assert!(!keys.row_state(&settings).checking);
            assert_eq!(keys.row_state(&settings).notice, Some(expected));
            let seen = transport.seen.lock().unwrap();
            assert_eq!(seen.len(), 1);
            assert!(!seen[0].url.contains("ab12"));
            assert!(!format!("{:?}", seen[0]).contains(FICTIONAL_KEY));
        }
    }

    #[test]
    fn a_second_check_while_one_runs_does_nothing() {
        let mut keys = KeyManagement::new(Box::new(MemorySecretStore::new()));
        let mut settings = CatchUpSettings::default();
        keys.paste(&mut settings, Some(FICTIONAL_KEY.into()));
        let transport = CannedTransport::new(status_200());
        assert!(keys.start_check(&mut settings, transport.clone()));
        assert!(!keys.start_check(&mut settings, transport.clone()));
        wait_for_check(&mut keys);
        assert_eq!(transport.seen.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_check_of_the_old_key_is_never_shown_under_a_new_one() {
        let mut keys = KeyManagement::new(Box::new(MemorySecretStore::new()));
        let mut settings = CatchUpSettings::default();
        keys.paste(&mut settings, Some(FICTIONAL_KEY.into()));
        let transport = CannedTransport::gated(status(401));
        assert!(keys.start_check(&mut settings, transport.clone()));
        // The old key's refusal is still on its way when the new key arrives.
        assert!(keys.paste(&mut settings, Some(SECOND_KEY.into())).saved);
        assert!(!keys.row_state(&settings).checking);
        transport.open_gate();
        std::thread::sleep(Duration::from_millis(50));
        assert!(!keys.drain(), "the dropped check must not surface");
        let state = keys.row_state(&settings);
        assert_eq!(state.status, "Key saved (ends …cd34)");
        assert_eq!(state.notice, Some(KeyNotice::Saved));
        // The new key can be checked at once.
        let second = CannedTransport::new(status_200());
        assert!(keys.start_check(&mut settings, second.clone()));
        wait_for_check(&mut keys);
        assert_eq!(keys.row_state(&settings).notice, Some(KeyNotice::Accepted));
    }

    #[test]
    fn check_without_a_stored_key_makes_no_request_and_corrects_the_record() {
        let mut keys = KeyManagement::new(Box::new(MemorySecretStore::new()));
        let mut settings = CatchUpSettings {
            key_saved: true,
            ..Default::default()
        };
        let transport = CannedTransport::new(status_200());
        assert!(!keys.start_check(&mut settings, transport.clone()));
        assert!(transport.seen.lock().unwrap().is_empty());
        assert!(!settings.key_saved, "the record follows the store");
        let state = keys.row_state(&settings);
        assert_eq!(state.status, "No key saved");
        assert_eq!(state.notice, Some(KeyNotice::Missing));
        assert_ne!(
            state.notice,
            Some(KeyNotice::NotAccepted),
            "nobody was asked"
        );
    }

    #[test]
    fn a_saved_record_with_no_item_behind_it_is_corrected() {
        let mut keys = KeyManagement::new(Box::new(MemorySecretStore::new()));
        let mut settings = CatchUpSettings {
            key_saved: true,
            ..Default::default()
        };
        assert!(keys.refresh_hint(&mut settings));
        assert!(!settings.key_saved);
        assert_eq!(keys.row_state(&settings).status, "No key saved");
        // A second call does nothing more.
        assert!(!keys.refresh_hint(&mut settings));
    }

    #[test]
    fn an_item_with_no_record_is_recorded_so_it_can_be_removed() {
        let mut keys = KeyManagement::new(Box::new(MemorySecretStore::with_key(ApiKey::new(
            FICTIONAL_KEY,
        ))));
        let mut settings = CatchUpSettings::default();
        assert!(keys.refresh_hint(&mut settings));
        assert!(settings.key_saved);
        let state = keys.row_state(&settings);
        assert!(state.has_key);
        assert_eq!(state.status, "Key saved (ends …ab12)");
    }

    #[test]
    fn a_failed_store_read_is_not_repeated_until_asked() {
        let mut keys = KeyManagement::new(Box::new(BrokenStore));
        let mut settings = CatchUpSettings {
            key_saved: true,
            ..Default::default()
        };
        assert!(!keys.refresh_hint(&mut settings));
        keys.notice = None;
        assert!(!keys.refresh_hint(&mut settings));
        assert_eq!(keys.notice, None, "no second read, so no second prompt");
        keys.forget_hint();
        assert!(!keys.refresh_hint(&mut settings));
        assert_eq!(
            keys.notice,
            Some(KeyNotice::StoreUnavailable("the test store".into()))
        );
    }

    #[test]
    fn a_saved_record_with_an_item_shows_its_last_four() {
        let mut keys = KeyManagement::new(Box::new(MemorySecretStore::with_key(ApiKey::new(
            FICTIONAL_KEY,
        ))));
        let mut settings = CatchUpSettings {
            key_saved: true,
            ..Default::default()
        };
        assert!(!keys.refresh_hint(&mut settings));
        assert!(settings.key_saved);
        assert_eq!(keys.row_state(&settings).status, "Key saved (ends …ab12)");
    }

    #[test]
    fn an_unreachable_store_leaves_the_record_and_says_so() {
        let mut keys = KeyManagement::new(Box::new(BrokenStore));
        let mut settings = CatchUpSettings {
            key_saved: true,
            ..Default::default()
        };
        assert!(!keys.refresh_hint(&mut settings));
        assert!(settings.key_saved, "unknown is not absent");
        assert_eq!(
            keys.row_state(&settings).notice,
            Some(KeyNotice::StoreUnavailable("the test store".into()))
        );
        assert!(!keys.paste(&mut settings, Some(FICTIONAL_KEY.into())).saved);
        assert!(!keys.start_check(&mut settings, CannedTransport::new(status_200())));
        assert!(settings.key_saved, "an unreachable store corrects nothing");
    }

    #[test]
    fn notices_have_words_and_never_the_key() {
        for notice in [
            KeyNotice::Saved,
            KeyNotice::NotAKey,
            KeyNotice::StoreUnavailable("the Keychain".into()),
            KeyNotice::Missing,
            KeyNotice::Checking,
            KeyNotice::Accepted,
            KeyNotice::NotAccepted,
            KeyNotice::CouldNotCheck(SummarizeError::TimedOut),
            KeyNotice::Removed,
        ] {
            assert!(!notice.words().trim().is_empty());
            assert!(!notice.words().contains("sk-"));
        }
        assert_eq!(KeyNotice::Accepted.tone(), NoticeTone::Good);
        assert_eq!(KeyNotice::NotAccepted.tone(), NoticeTone::Bad);
        // The words the plan fixed.
        assert_eq!(KeyNotice::NotAccepted.words(), "Key not accepted.");
        assert_eq!(
            KeyNotice::CouldNotCheck(SummarizeError::Busy).words(),
            "Couldn't check the key right now. Try again in a minute."
        );
        assert_eq!(
            KeyNotice::StoreUnavailable("the Keychain".into()).words(),
            "Couldn't reach the Keychain. Try again."
        );
    }

    #[test]
    fn a_missing_key_found_by_a_request_is_said_in_settings_too() {
        let mut keys = KeyManagement::new(Box::new(MemorySecretStore::new()));
        let mut settings = CatchUpSettings::default();
        keys.paste(&mut settings, Some(FICTIONAL_KEY.into()));
        assert!(keys.note_missing(&mut settings));
        assert!(!settings.key_saved);
        assert_eq!(keys.row_state(&settings).status, "No key saved");
        assert!(!keys.note_missing(&mut settings));
    }

    #[test]
    fn the_no_key_scene_empties_the_store_and_settings_agree() {
        let mut keys = KeyManagement::new(Box::new(MemorySecretStore::new()));
        let mut settings = CatchUpSettings::default();
        keys.paste(&mut settings, Some(FICTIONAL_KEY.into()));
        keys.demo_empty_store(&mut settings);
        assert!(matches!(keys.load_key(), Ok(None)));
        let state = keys.row_state(&settings);
        assert_eq!(state.status, "No key saved");
        assert_eq!(state.notice, None);
        keys.forget_hint();
        assert!(!keys.refresh_hint(&mut settings));
        assert_eq!(keys.row_state(&settings).status, "No key saved");
    }
}

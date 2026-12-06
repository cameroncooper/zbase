//! The refusal tests of `refusal_tests.rs` that the first milestone (setting
//! and key) can run, copied word for word from that file so they run now. The
//! full file needs the summary pieces of the second milestone (controller,
//! summarizer, span) and is wired in, and this copy removed, when they exist.
//! Nothing here is weakened: each test body is the original's. The one
//! adaptation is noted inline.

use std::path::Path;

use crate::catch_up::{
    claude::ClaudeSummarizer,
    http::{HttpRequest, HttpResponse, HttpTransport, TransportError},
    key::ApiKey,
    secret_store::{MemorySecretStore, SecretStore, SecretStoreKind, default_secret_store},
    settings::{CatchUpSettings, key_status_label, paste_key, remove_key},
};
use crate::models::settings_model::SettingsModel;
use crate::services::settings_store::{parse_settings, serialize_settings};
use std::sync::{Arc, Mutex};

const FIXED_MESSAGES_URL: &str = "https://api.anthropic.com/v1/messages";
const FIXED_HOST: &str = "api.anthropic.com";
const KEY_HEADER: &str = "x-api-key";

/// Fictional key. Deliberately not shaped like a real Anthropic key prefix.
const FICTIONAL_KEY: &str = "sk-ant-fictional-TEST-0000-zbase-catchup-ab12";
const FICTIONAL_KEY_LAST_FOUR: &str = "ab12";
/// A distinctive middle part of the key, to catch partial leaks.
const FICTIONAL_KEY_MIDDLE: &str = "fictional-TEST-0000-zbase";

fn fictional_key() -> ApiKey {
    ApiKey::new(FICTIONAL_KEY)
}

fn enabled_settings() -> CatchUpSettings {
    CatchUpSettings {
        enabled: true,
        ..Default::default()
    }
}

#[derive(Default)]
struct RecordingTransport {
    requests: Mutex<Vec<HttpRequest>>,
    responses: Mutex<std::collections::VecDeque<Result<HttpResponse, TransportError>>>,
}

impl RecordingTransport {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn reply(&self, response: Result<HttpResponse, TransportError>) {
        self.responses.lock().unwrap().push_back(response);
    }

    fn requests(&self) -> Vec<HttpRequest> {
        self.requests.lock().unwrap().clone()
    }
}

impl HttpTransport for RecordingTransport {
    fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        self.requests.lock().unwrap().push(request);
        self.responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Err(TransportError::Unreachable))
    }
}

fn summarizer(transport: &Arc<RecordingTransport>) -> ClaudeSummarizer {
    ClaudeSummarizer::new(transport.clone())
}

/// Everything the request carries except the key header's value: method, url,
/// every other header and the body.
fn request_haystack_without_key_header(request: &HttpRequest) -> String {
    let mut haystack = format!("{} {}\n", request.method, request.url);
    for (name, value) in &request.headers {
        if name.eq_ignore_ascii_case(KEY_HEADER) {
            haystack.push_str(name);
            haystack.push('\n');
        } else {
            haystack.push_str(&format!("{name}: {value}\n"));
        }
    }
    haystack.push_str(&String::from_utf8_lossy(&request.body));
    haystack
}

fn host_of(url: &str) -> (String, String, Option<u16>, Option<String>) {
    let parsed = reqwest::Url::parse(url).expect("request url parses");
    (
        parsed.scheme().to_string(),
        parsed.host_str().unwrap_or_default().to_string(),
        parsed.port(),
        parsed.query().map(str::to_string),
    )
}

#[test]
fn f2_off_by_default() {
    let settings = SettingsModel::default();
    assert!(!settings.catch_up.enabled);
    assert!(!settings.catch_up.key_saved);
    assert!(settings.catch_up.dont_ask.is_empty());
    let parsed = parse_settings("");
    assert!(!parsed.catch_up.enabled);
}

#[test]
fn f4_paste_key_keeps_key_out_of_settings_text() {
    let store = MemorySecretStore::new();
    let mut model = SettingsModel {
        catch_up: enabled_settings(),
        ..Default::default()
    };
    paste_key(&store, &mut model.catch_up, FICTIONAL_KEY).expect("paste key");
    assert!(model.catch_up.key_saved);
    assert_eq!(
        store.load().unwrap().unwrap().expose_secret(),
        FICTIONAL_KEY
    );

    let text = serialize_settings(&model);
    assert!(!text.contains(FICTIONAL_KEY));
    assert!(!text.contains(FICTIONAL_KEY_MIDDLE));
    assert!(
        parse_settings(&text).catch_up.key_saved,
        "the settings file records only that a key is saved"
    );
    assert!(!format!("{model:?}").contains(FICTIONAL_KEY_MIDDLE));
}

#[test]
fn f4_settings_file_cannot_carry_a_key() {
    let raw = format!(
        "catch_up.enabled=true\ncatch_up.key_saved=true\ncatch_up.api_key={FICTIONAL_KEY}\nanthropic_api_key={FICTIONAL_KEY}\n"
    );
    let parsed = parse_settings(&raw);
    let text = serialize_settings(&parsed);
    assert!(
        !text.contains(FICTIONAL_KEY_MIDDLE),
        "a key line in the settings file is never kept"
    );
    assert!(!format!("{parsed:?}").contains(FICTIONAL_KEY_MIDDLE));
}

#[test]
fn f4_key_status_shows_only_last_four() {
    let label = key_status_label(&fictional_key());
    assert!(label.contains(FICTIONAL_KEY_LAST_FOUR), "{label}");
    assert!(!label.contains(FICTIONAL_KEY_MIDDLE), "{label}");
    assert!(!label.contains(FICTIONAL_KEY), "{label}");
    assert_eq!(fictional_key().last_four(), FICTIONAL_KEY_LAST_FOUR);
}

#[test]
fn f4_key_only_in_x_api_key_header_on_check_key_and_check_is_not_a_paid_call() {
    let transport = RecordingTransport::new();
    transport.reply(Ok(HttpResponse {
        status: 200,
        body: b"{\"data\": []}".to_vec(),
    }));
    summarizer(&transport)
        .check_key(&fictional_key())
        .expect("key accepted");
    let requests = transport.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    let (scheme, host, port, query) = host_of(&request.url);
    assert_eq!(
        (scheme.as_str(), host.as_str(), port),
        ("https", FIXED_HOST, None)
    );
    assert!(query.is_none_or(|query| !query.contains(FICTIONAL_KEY_MIDDLE)));
    assert!(!request_haystack_without_key_header(request).contains(FICTIONAL_KEY_MIDDLE));
    assert!(
        request
            .headers
            .iter()
            .any(|(name, value)| name.eq_ignore_ascii_case(KEY_HEADER) && value == FICTIONAL_KEY)
    );
    // E7: "Check key" tries it at no cost, so it never calls the paid messages endpoint.
    assert_ne!(request.url, FIXED_MESSAGES_URL);
}

#[test]
fn f4_key_redacted_in_debug_of_key_store() {
    // Adaptation: the original also checks the Debug of a summary request,
    // which exists from the second milestone on; that half runs with the full
    // file. The key and store halves are the original's.
    assert!(!format!("{:?}", fictional_key()).contains(FICTIONAL_KEY_MIDDLE));

    let store = MemorySecretStore::new();
    store.save(&fictional_key()).unwrap();
    assert!(!format!("{store:?}").contains(FICTIONAL_KEY_MIDDLE));
    assert!(!format!("{:?}", store.load().unwrap()).contains(FICTIONAL_KEY_MIDDLE));
}

#[test]
fn f4_tests_use_in_memory_store_not_os_keychain() {
    let store = default_secret_store();
    assert_eq!(
        store.kind(),
        SecretStoreKind::InMemory,
        "test builds must never construct the Keychain store"
    );
    assert_eq!(MemorySecretStore::new().kind(), SecretStoreKind::InMemory);
    // Gap: the screenshot/demo build (not cfg(test)) must also use the
    // in-memory store; that build is checked by review and by running it.
}

#[test]
fn f4_remove_key_deletes_it() {
    let store = MemorySecretStore::new();
    let mut settings = CatchUpSettings::default();
    paste_key(&store, &mut settings, FICTIONAL_KEY).unwrap();
    remove_key(&store, &mut settings).unwrap();
    assert!(store.load().unwrap().is_none());
    assert!(!settings.key_saved);
}

fn rust_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn f7_no_real_key_in_source() {
    // Built at run time so this file does not contain the patterns itself.
    let patterns = [
        ["sk", "ant", "api"].join("-"),
        ["sk", "ant", "admin"].join("-"),
    ];
    let mut files = Vec::new();
    rust_files(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    assert!(!files.is_empty());
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        for pattern in &patterns {
            assert!(
                !text.contains(pattern.as_str()),
                "{} contains something shaped like a real key",
                file.display()
            );
        }
    }
}

#[test]
fn f7_default_store_starts_empty() {
    assert!(
        default_secret_store().load().unwrap().is_none(),
        "no key ships inside Zbase"
    );
    assert!(MemorySecretStore::new().load().unwrap().is_none());
    // Gap: "the team's own testing never sends a real conversation" is a
    // process rule; in code, every test here uses fictional data and the
    // recording transport, which never reaches the network.
}

#[test]
fn misuse_c_settings_cannot_change_address_settings_half() {
    // Adaptation: the original's second half sends a summary and checks its
    // address, which exists from the second milestone on.
    let raw = "catch_up.enabled=true\ncatch_up.url=https://evil.example\ncatch_up.endpoint=https://evil.example/v1/messages\ncatch_up.base_url=https://evil.example\nanthropic_base_url=https://evil.example\nsummarizer_url=https://evil.example\n";
    let parsed = parse_settings(raw);
    assert!(parsed.catch_up.enabled);
    assert!(
        !serialize_settings(&parsed).contains("evil.example"),
        "an address line is never kept"
    );
}

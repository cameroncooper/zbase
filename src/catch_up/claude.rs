//! Claude (Anthropic) as the summary service, called with the person's own
//! key. The address is fixed here; nothing in settings can change it.
use std::sync::Arc;

use serde_json::json;

use super::http::{HttpRequest, HttpTransport, TransportError};
use super::key::ApiKey;
use super::summarizer::SummarizeError;

pub const SERVICE_NAME: &str = "Claude";
/// Who issues the key, for "Copy it from Anthropic's site".
pub const VENDOR_NAME: &str = "Anthropic";
const COUNT_TOKENS_URL: &str = "https://api.anthropic.com/v1/messages/count_tokens";
const ANTHROPIC_VERSION: &str = "2026-10-21";
const MODEL: &str = "claude-opus-5-5";

/// Whether cleaned pasted text could be one of this service's keys: it starts
/// with "sk-", is 20 to 400 characters, and has no whitespace or non-printable
/// characters. Only the shape; "Check key" asks the service.
pub fn looks_like_key(text: &str) -> bool {
    let length = text.chars().count();
    text.starts_with("sk-")
        && (20..=400).contains(&length)
        && text.chars().all(|c| c.is_ascii_graphic())
}

pub struct ClaudeSummarizer {
    transport: Arc<dyn HttpTransport>,
}

impl ClaudeSummarizer {
    pub fn new(transport: Arc<dyn HttpTransport>) -> Self {
        Self { transport }
    }

    /// The free "Check key" call: counts the tokens of one word, which the
    /// service answers without charge when the key is good.
    pub fn check_key(&self, key: &ApiKey) -> Result<(), SummarizeError> {
        let body = json!({
            "model": MODEL,
            "messages": [{"role": "user", "content": "hello"}],
        });
        let request = HttpRequest {
            method: "POST".into(),
            url: COUNT_TOKENS_URL.into(),
            headers: vec![
                ("x-api-key".into(), key.expose_secret().to_string()),
                ("anthropic-version".into(), ANTHROPIC_VERSION.into()),
                ("content-type".into(), "application/json".into()),
            ],
            body: body.to_string().into_bytes(),
        };
        match self.transport.send(request) {
            Ok(response) => {
                tracing::debug!(status = response.status, "catch_up.claude.check_key");
                match response.status {
                    200 => Ok(()),
                    401 | 403 => Err(SummarizeError::KeyNotAccepted),
                    429 | 529 => Err(SummarizeError::Busy),
                    _ => Err(SummarizeError::Other),
                }
            }
            Err(TransportError::Unreachable) => Err(SummarizeError::Unreachable),
            Err(TransportError::TimedOut) => Err(SummarizeError::TimedOut),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::super::http::HttpResponse;
    use super::*;

    struct FakeTransport {
        reply: Result<u16, TransportError>,
        seen: Mutex<Vec<HttpRequest>>,
    }

    impl FakeTransport {
        fn new(reply: Result<u16, TransportError>) -> Arc<Self> {
            Arc::new(Self {
                reply,
                seen: Mutex::new(Vec::new()),
            })
        }
    }

    impl HttpTransport for FakeTransport {
        fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
            self.seen.lock().unwrap().push(request);
            self.reply.clone().map(|status| HttpResponse {
                status,
                body: Vec::new(),
            })
        }
    }

    fn key() -> ApiKey {
        ApiKey::new("sk-fictional-test-key-0000000000001234")
    }

    fn check(reply: Result<u16, TransportError>) -> Result<(), SummarizeError> {
        ClaudeSummarizer::new(FakeTransport::new(reply)).check_key(&key())
    }

    #[test]
    fn good_key_is_ok() {
        assert_eq!(check(Ok(200)), Ok(()));
    }

    #[test]
    fn looks_like_key_accepts_the_shape_and_refuses_everything_else() {
        let text = format!(
            "sk-{}",
            "a1b2c3d4e5".repeat(5).chars().take(42).collect::<String>()
        );
        assert_eq!(text.len(), 45);
        assert!(looks_like_key(&text));
        assert!(!looks_like_key(&format!("  {text}\n")), "cleaned text only");
        assert!(!looks_like_key("sk-aaaaaaaaaa bbbbbbbbbbbbbbbb"));
        assert!(!looks_like_key("sk-short"));
        assert!(!looks_like_key(""));
        assert!(!looks_like_key(&format!("pk-{}", "a".repeat(40))));
        assert!(!looks_like_key(&format!("sk-{}", "a".repeat(400))));
        assert!(!looks_like_key(&format!("sk-{}é", "a".repeat(30))));
    }

    #[test]
    fn refused_key_is_not_accepted() {
        assert_eq!(check(Ok(401)), Err(SummarizeError::KeyNotAccepted));
        assert_eq!(check(Ok(403)), Err(SummarizeError::KeyNotAccepted));
    }

    #[test]
    fn rate_limit_and_overload_are_busy() {
        assert_eq!(check(Ok(429)), Err(SummarizeError::Busy));
        assert_eq!(check(Ok(529)), Err(SummarizeError::Busy));
    }

    #[test]
    fn other_status_is_other() {
        assert_eq!(check(Ok(500)), Err(SummarizeError::Other));
    }

    #[test]
    fn transport_failures_map() {
        assert_eq!(
            check(Err(TransportError::Unreachable)),
            Err(SummarizeError::Unreachable)
        );
        assert_eq!(
            check(Err(TransportError::TimedOut)),
            Err(SummarizeError::TimedOut)
        );
    }

    #[test]
    fn key_goes_only_in_its_header_to_the_fixed_address() {
        let transport = FakeTransport::new(Ok(200));
        ClaudeSummarizer::new(transport.clone())
            .check_key(&key())
            .unwrap();
        let seen = transport.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        let request = &seen[0];
        let secret = key().expose_secret().to_string();
        assert_eq!(request.url, COUNT_TOKENS_URL);
        assert!(!request.method.contains(&secret));
        assert!(!request.url.contains(&secret));
        assert!(!String::from_utf8_lossy(&request.body).contains(&secret));
        let with_key: Vec<_> = request
            .headers
            .iter()
            .filter(|(_, value)| value.contains(&secret))
            .collect();
        assert_eq!(with_key.len(), 1);
        assert_eq!(with_key[0].0, "x-api-key");
        assert_eq!(with_key[0].1, secret);
        assert!(!format!("{request:?}").contains(&secret));
    }
}

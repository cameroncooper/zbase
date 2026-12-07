//! The one place that names the AI service in use. Plugging in another service
//! changes this file and the piece it points at; the Settings words, the key
//! handling and the summary panel read everything from here.
use std::sync::Arc;
use std::time::Duration;

use super::claude::ClaudeSummarizer;
use super::http::HttpTransport;
#[cfg(not(test))]
use super::http::ReqwestTransport;
use super::key::ApiKey;
use super::summarizer::{SummarizeError, Summarizer};

pub use super::claude::{SERVICE_NAME, VENDOR_NAME, looks_like_key};

/// How long a summary may take before "Took too long" (60 s, spec).
pub const SUMMARY_TIMEOUT: Duration = Duration::from_secs(60);

/// The summarizer in use, over the given transport.
pub fn summarizer(transport: Arc<dyn HttpTransport>) -> Box<dyn Summarizer> {
    Box::new(ClaudeSummarizer::new(transport))
}

/// The free "Check key" call of the service in use.
pub fn check_key(transport: Arc<dyn HttpTransport>, key: &ApiKey) -> Result<(), SummarizeError> {
    summarizer(transport).check_key(key)
}

/// The connection Check key uses. A demo run on the fictional workspace (not
/// switched to `live`) and a test build never reach the network: the
/// fictional key is "accepted" offline.
pub fn key_check_transport() -> Arc<dyn HttpTransport> {
    #[cfg(test)]
    return Arc::new(OfflineKeyCheck);
    #[cfg(not(test))]
    {
        #[cfg(feature = "demo-fixtures")]
        if demo_backend_in_use() && !demo_live() {
            return Arc::new(OfflineKeyCheck);
        }
        Arc::new(ReqwestTransport::new(KEY_CHECK_TIMEOUT))
    }
}

#[cfg(not(test))]
const KEY_CHECK_TIMEOUT: Duration = Duration::from_secs(20);

/// Answers every request with an empty success, without any network.
#[cfg(any(test, feature = "demo-fixtures"))]
struct OfflineKeyCheck;

#[cfg(any(test, feature = "demo-fixtures"))]
impl HttpTransport for OfflineKeyCheck {
    fn send(
        &self,
        _request: super::http::HttpRequest,
    ) -> Result<super::http::HttpResponse, super::http::TransportError> {
        Ok(super::http::HttpResponse {
            status: 200,
            body: b"{}".to_vec(),
        })
    }
}

/// The summarizer this run of the app uses. Only a run against the demo
/// backend (both demo switches set, the same test the router uses) gets the
/// fixture, and only there does `ZBASE_DEMO_CATCH_UP=live` reach the real
/// service; a demo build run against real Keybase always gets the real one
///.
pub fn summarizer_for_this_run() -> Box<dyn Summarizer> {
    // A test build never reaches the real service, whatever key a test saves.
    #[cfg(test)]
    return Box::new(super::fixture::FixtureSummarizer::new(
        SERVICE_NAME,
        super::fixture::FixtureMode::Ready,
    ));
    #[cfg(not(test))]
    {
        #[cfg(all(not(test), feature = "demo-fixtures"))]
        if demo_backend_in_use() {
            if demo_live() {
                tracing::info!("catch_up.demo.live_summarizer");
            } else {
                let mode = std::env::var(DEMO_MODE_VAR).unwrap_or_default();
                return Box::new(super::fixture::FixtureSummarizer::new(
                    SERVICE_NAME,
                    super::fixture::FixtureMode::from_env_value(&mode),
                ));
            }
        }
        summarizer(Arc::new(ReqwestTransport::new(SUMMARY_TIMEOUT)))
    }
}

#[cfg(all(not(test), feature = "demo-fixtures"))]
const DEMO_MODE_VAR: &str = "ZBASE_DEMO_CATCH_UP";

/// A demo run switched to the real service (`ZBASE_DEMO_CATCH_UP=live`),
/// honored only when the demo backend is in use.
#[cfg(all(not(test), feature = "demo-fixtures"))]
pub fn demo_live() -> bool {
    demo_backend_in_use()
        && std::env::var(DEMO_MODE_VAR).is_ok_and(|mode| mode.trim().eq_ignore_ascii_case("live"))
}

/// True when this run uses the demo backend: both demo switches set.
#[cfg(all(not(test), feature = "demo-fixtures"))]
pub fn demo_backend_in_use() -> bool {
    env_flag("ZBASE_BENCH_USE_DEMO") && env_flag("ZBASE_BENCH_SKIP_BACKEND")
}

// Same parsing as `env_flag` in src/app/window.rs, kept private here.
#[cfg(all(not(test), feature = "demo-fixtures"))]
fn env_flag(name: &str) -> bool {
    std::env::var(name)
        .ok()
        .map(|raw| {
            matches!(
                raw.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

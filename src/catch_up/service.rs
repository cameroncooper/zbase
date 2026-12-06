//! The one place that names the AI service in use. Plugging in another service
//! changes this file and the piece it points at; the Settings words, the key
//! handling and (later) the summary panel read everything from here.
use std::sync::Arc;

use super::claude::ClaudeSummarizer;
use super::http::HttpTransport;
use super::key::ApiKey;
use super::summarizer::SummarizeError;

pub use super::claude::{SERVICE_NAME, VENDOR_NAME, looks_like_key};

/// The free "Check key" call of the service in use.
pub fn check_key(transport: Arc<dyn HttpTransport>, key: &ApiKey) -> Result<(), SummarizeError> {
    ClaudeSummarizer::new(transport).check_key(key)
}

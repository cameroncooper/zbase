//! A summarizer that never runs a program: it answers tests and the demo app
//! with a canned summary, or with a chosen failure, so screenshots and tests
//! never run anything or send anything anywhere. Chosen only when the demo
//! backend is in use (see `service::summarizer_for_this_run`).
use std::{sync::atomic::AtomicBool, time::Duration};

use super::summarizer::{SummarizeError, Summarizer, Summary, SummaryRequest};

/// What the demo's summarizer does, from `ZBASE_DEMO_CATCH_UP`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FixtureMode {
    /// A canned summary, a moment after the request.
    Ready,
    /// Never answers within a demo run, so the "Summarizing…" state stays.
    Loading,
    /// The service had a problem.
    Failed,
    /// Claude Code turns out to be signed out.
    NotSignedIn,
}

impl FixtureMode {
    pub fn from_env_value(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "loading" => Self::Loading,
            "failed" => Self::Failed,
            "not-signed-in" => Self::NotSignedIn,
            _ => Self::Ready,
        }
    }
}

pub struct FixtureSummarizer {
    service_name: String,
    mode: FixtureMode,
    delay: Duration,
}

impl FixtureSummarizer {
    pub fn new(service_name: &str, mode: FixtureMode) -> Self {
        Self {
            service_name: service_name.to_string(),
            mode,
            delay: Duration::from_millis(600),
        }
    }

    /// No pause before answering, for tests.
    #[cfg(test)]
    pub fn immediate(service_name: &str, mode: FixtureMode) -> Self {
        Self {
            delay: Duration::ZERO,
            ..Self::new(service_name, mode)
        }
    }
}

/// The canned answer, in the language most of the span's messages use.
const ENGLISH_SUMMARY: &str = "- Priya asked you to take today's release build; she is out from 2pm and the checklist is in #releases.\n- Devon will run the smoke test once the build is up.\n- Alice added the final icon set; dark variants use the -dark suffix.";
const SPANISH_SUMMARY: &str = "- Alicia pidió revisar los textos del nuevo onboarding antes del jueves.\n- Marco confirmó que la reunión de diseño pasa a las 4pm.\n- Queda pendiente decidir el color del botón principal.";

fn looks_spanish(request: &SummaryRequest) -> bool {
    const MARKERS: [&str; 8] = ["¿", "¡", " el ", " la ", " los ", " que ", " de ", " para "];
    let spanish = request
        .entries
        .iter()
        .filter(|entry| {
            let text = format!(" {} ", entry.text.to_lowercase());
            MARKERS
                .iter()
                .filter(|marker| text.contains(*marker))
                .count()
                >= 2
        })
        .count();
    spanish * 2 > request.entries.len()
}

impl Summarizer for FixtureSummarizer {
    fn service_name(&self) -> &str {
        &self.service_name
    }

    fn summarize(
        &self,
        request: &SummaryRequest,
        _cancel: &AtomicBool,
    ) -> Result<Summary, SummarizeError> {
        match self.mode {
            FixtureMode::Loading => {
                // Longer than any demo capture; the worker thread is dropped
                // with the app.
                std::thread::sleep(Duration::from_secs(3600));
                Err(SummarizeError::TimedOut)
            }
            FixtureMode::Failed => {
                std::thread::sleep(self.delay);
                Err(SummarizeError::ServiceError)
            }
            FixtureMode::NotSignedIn => Err(SummarizeError::NotSignedIn),
            FixtureMode::Ready => {
                std::thread::sleep(self.delay);
                let text = if looks_spanish(request) {
                    SPANISH_SUMMARY
                } else {
                    ENGLISH_SUMMARY
                };
                Ok(Summary {
                    text: text.to_string(),
                    service_name: self.service_name.clone(),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::summarizer::TranscriptEntry;
    use super::*;

    fn request(texts: &[&str]) -> SummaryRequest {
        SummaryRequest {
            viewer_username: "robin".into(),
            entries: texts
                .iter()
                .map(|text| TranscriptEntry {
                    from: "alicej".into(),
                    time: String::new(),
                    text: (*text).into(),
                    attachments: Vec::new(),
                    reply: false,
                })
                .collect(),
        }
    }

    fn never() -> AtomicBool {
        AtomicBool::new(false)
    }

    #[test]
    fn modes_read_from_the_environment_value() {
        assert_eq!(FixtureMode::from_env_value("loading"), FixtureMode::Loading);
        assert_eq!(FixtureMode::from_env_value(" Failed "), FixtureMode::Failed);
        assert_eq!(
            FixtureMode::from_env_value("not-signed-in"),
            FixtureMode::NotSignedIn
        );
        assert_eq!(FixtureMode::from_env_value(""), FixtureMode::Ready);
        assert_eq!(FixtureMode::from_env_value("live"), FixtureMode::Ready);
    }

    #[test]
    fn ready_answers_in_the_language_of_most_messages() {
        let fixture = FixtureSummarizer::immediate("Claude", FixtureMode::Ready);
        let english = fixture
            .summarize(&request(&["Ship the build today", "ok"]), &never())
            .unwrap();
        assert!(english.text.starts_with("- Priya"));
        assert_eq!(english.service_name, "Claude");
        let spanish = fixture
            .summarize(
                &request(&[
                    "¿Revisamos los textos para el jueves?",
                    "La reunión de diseño pasa a las 4pm, que no se olvide",
                ]),
                &never(),
            )
            .unwrap();
        assert!(spanish.text.starts_with("- Alicia"));
    }

    #[test]
    fn failure_modes_fail() {
        let failed = FixtureSummarizer::immediate("Claude", FixtureMode::Failed);
        assert_eq!(
            failed.summarize(&request(&["x"]), &never()),
            Err(SummarizeError::ServiceError)
        );
        let signed_out = FixtureSummarizer::immediate("Claude", FixtureMode::NotSignedIn);
        assert_eq!(
            signed_out.summarize(&request(&["x"]), &never()),
            Err(SummarizeError::NotSignedIn)
        );
    }
}

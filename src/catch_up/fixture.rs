//! A summarizer that never runs a program: it answers tests and the demo app
//! with a canned summary, or with a chosen failure, so screenshots and tests
//! never run anything or send anything anywhere. Chosen only when the demo
//! backend is in use (see `service::summarizer_for_this_run`).
use std::{sync::atomic::AtomicBool, time::Duration};

use super::question::{Answer, QuestionError, QuestionRequest, ReadingLink, SearchedFor};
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

/// The same answer with the TL;DR line the real instructions ask for first.
const ENGLISH_WITH_TLDR: &str = "TL;DR: Priya handed you today's release build, and the smoke test and the icons are on track.\n- Priya asked you to take today's release build; she is out from 2pm and the checklist is in #releases.\n- Devon will run the smoke test once the build is up.\n- Alice added the final icon set; dark variants use the -dark suffix.";
/// A deliberately long answer, for the scene that shows it shortened: a TL;DR
/// of two sentences over the limit, a bullet saying nothing was addressed to
/// the reader, and bullets of two sentences each, more than 120 words in all.
const LONG_ANSWER: &str = "TL;DR: Priya handed you today's release build and the checklist is ready in the releases channel. Devon will run the smoke test once the build is up, and Alice finished the icon set, so nothing else blocks the release today.\n- Nothing was addressed to you.\n- Priya asked you to take today's release build because she is out from 2pm on Friday. The checklist is in the releases channel and lists every step from tagging the build to telling the support team.\n- Devon will run the smoke test once the build is up and report any failure in the release thread before four. He also offered to rerun it if the build is rebuilt late in the day.\n- Alice added the final icon set and the dark variants use the dark suffix in their file names. She also removed the old gray placeholders that were left in the design folder.\n- Marco confirmed the design review moves to four in the afternoon on Thursday. He will send the new meeting link to everyone who was on the original invitation.\n- Sam asked whether the onboarding copy needs one more review pass before it ships. Nobody has answered that yet, so it stays open for the next stand-up.";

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

/// Three suggested questions, in the form the real instructions ask for.
const SUGGESTED_LINES: &str = "\nQ: What is the smoke test, and who runs it?\nQ: Which icons were added?\nQ: When is Priya out?";

impl Summarizer for FixtureSummarizer {
    fn service_name(&self) -> &str {
        &self.service_name
    }

    fn summarize_suggesting(
        &self,
        request: &SummaryRequest,
        suggest: bool,
        cancel: &AtomicBool,
    ) -> Result<Summary, SummarizeError> {
        let mut summary = self.summarize(request, cancel)?;
        if suggest {
            summary.text.push_str(SUGGESTED_LINES);
        }
        Ok(summary)
    }

    fn answer_question(
        &self,
        _request: &QuestionRequest,
        search: bool,
        _cancel: &AtomicBool,
    ) -> Result<Answer, QuestionError> {
        match self.mode {
            FixtureMode::Loading => {
                std::thread::sleep(Duration::from_secs(3600));
                Err(QuestionError::TimedOut)
            }
            FixtureMode::Failed => {
                std::thread::sleep(self.delay);
                Err(QuestionError::Other)
            }
            FixtureMode::NotSignedIn => Err(QuestionError::NotSignedIn),
            FixtureMode::Ready => {
                std::thread::sleep(self.delay);
                let (queries, reading) = if search {
                    (
                        vec![SearchedFor {
                            query: "what is a release smoke test".to_string(),
                            from_messages: false,
                        }],
                        vec![
                            ReadingLink {
                                title: "Smoke testing, explained".to_string(),
                                url: "https://docs.example.com/smoke-testing".to_string(),
                                domain: "docs.example.com".to_string(),
                            },
                            ReadingLink {
                                title: "A release checklist".to_string(),
                                url: "https://guides.example.org/release-checklist".to_string(),
                                domain: "guides.example.org".to_string(),
                            },
                        ],
                    )
                } else {
                    (Vec::new(), Vec::new())
                };
                Ok(Answer {
                    text: "Devon will run the smoke test once the build is up. It is a short check that the main paths still work before the release goes out.".to_string(),
                    queries,
                    reading,
                    search_on: search,
                    cost_usd: None,
                    service_name: self.service_name.clone(),
                })
            }
        }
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
                let scene = crate::app::demo::DemoScene::from_env();
                let text = if looks_spanish(request) {
                    SPANISH_SUMMARY
                } else if scene == crate::app::demo::DemoScene::CatchUpLongAnswer {
                    LONG_ANSWER
                } else if scene.answer_has_tldr() {
                    ENGLISH_WITH_TLDR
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
            addressed_to_you: false,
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
    fn the_demo_answers_draw_as_the_scenes_say() {
        use crate::catch_up::render::render_summary_for;
        let shaped = |text: &str| {
            render_summary_for(
                &Summary {
                    text: text.into(),
                    service_name: "Claude".into(),
                },
                false,
            )
        };
        let with = shaped(ENGLISH_WITH_TLDR);
        assert!(with.tldr.is_some());
        assert_eq!(with.rows.len(), 3);
        let long = shaped(LONG_ANSWER);
        // The long TL;DR is cut at 35 words with "…" and the bullets hold to
        // 120 words (no bullet is removed for what it says).
        let tldr = long.tldr.expect("a TL;DR");
        assert!(tldr.ends_with('…'), "{tldr}");
        assert!(tldr.split_whitespace().count() <= 35, "{tldr}");
        let bullets: Vec<String> = long
            .rows
            .iter()
            .map(|row| {
                row.iter()
                    .map(|fragment| match fragment {
                        crate::domain::message::MessageFragment::Text(text) => text.clone(),
                        _ => String::new(),
                    })
                    .collect::<String>()
            })
            .collect();
        let words: usize = bullets.iter().map(|b| b.split_whitespace().count()).sum();
        assert!(words <= 120 && !bullets.is_empty(), "{words}");
        assert!(
            LONG_ANSWER.split_whitespace().count() > 200,
            "the long answer is long"
        );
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

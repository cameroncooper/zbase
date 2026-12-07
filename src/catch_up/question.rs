//! Questions about the messages a person chose to share (M8). A question runs
//! through the same one gate as a summary, on exactly the messages that
//! summary covered; the answer comes back with the searches Claude Code made
//! (read from the run's own events, never from Claude's words) and the links
//! those searches returned. Nothing here is logged or written to disk: every
//! type that holds text prints counts only in `Debug`.
use std::{fmt, sync::atomic::AtomicBool};

use super::summarizer::{SummarizeError, SummaryRequest};

/// The most questions one open panel may carry.
pub const QUESTION_LIMIT: usize = 10;

/// An earlier question and its answer in this panel. It travels as data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EarlierExchange {
    pub question: String,
    pub answer: String,
}

/// What is sent for one question: the messages (the same object as a
/// summary's), the earlier questions and answers of this panel, and the new
/// question. `Debug` prints counts, never text.
#[derive(Clone, PartialEq)]
pub struct QuestionRequest {
    pub transcript: SummaryRequest,
    pub earlier: Vec<EarlierExchange>,
    pub question: String,
}

impl fmt::Debug for QuestionRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QuestionRequest")
            .field("entries", &self.transcript.entries.len())
            .field("earlier", &self.earlier.len())
            .field("question_len", &self.question.chars().count())
            .finish()
    }
}

/// One web search Claude Code made, read from a `tool_use` event. When
/// `from_messages` is set the query holds a participant's username or five or
/// more words in a row from the messages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchedFor {
    pub query: String,
    pub from_messages: bool,
}

/// One link from a search result's own event. `domain` is the address's real
/// host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadingLink {
    pub title: String,
    pub url: String,
    pub domain: String,
}

/// A finished answer. `Debug` prints counts, never the text, queries or links.
#[derive(Clone, PartialEq)]
pub struct Answer {
    pub text: String,
    pub queries: Vec<SearchedFor>,
    pub reading: Vec<ReadingLink>,
    /// Whether the run was allowed to search.
    pub search_on: bool,
    pub cost_usd: Option<f64>,
    pub service_name: String,
}

impl fmt::Debug for Answer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Answer")
            .field("text_len", &self.text.chars().count())
            .field("queries", &self.queries.len())
            .field("reading", &self.reading.len())
            .field("search_on", &self.search_on)
            .field("service_name", &self.service_name)
            .finish()
    }
}

/// Why a question could not be answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuestionError {
    /// An event showed a tool other than WebSearch (or any, with search off).
    ForbiddenTool,
    /// A fifth search was asked for.
    TooManySearches,
    /// A search asked for the extended mode.
    ExtendedSearch,
    /// An event could not be read.
    Garbled,
    /// A tool was denied.
    ToolDenied,
    /// The run reached its turn limit.
    TurnLimit,
    /// The run reached its spending cap.
    SpendingCap,
    TimedOut,
    UsageLimit,
    Busy,
    NotSignedIn,
    NotInstalled,
    /// Ended by Zbase (a switch went off, the panel closed).
    Cancelled,
    Other,
}

impl QuestionError {
    /// The sentence the panel shows. Time-outs, the usage limit and a busy
    /// service use a summary's words; the new failures have their own.
    pub fn words(&self, service_name: &str) -> String {
        match self {
            Self::TimedOut => SummarizeError::TimedOut.words(service_name),
            Self::UsageLimit => SummarizeError::UsageLimit.words(service_name),
            Self::Busy => SummarizeError::Busy.words(service_name),
            Self::NotSignedIn => SummarizeError::NotSignedIn.words(service_name),
            Self::NotInstalled => SummarizeError::NotInstalled.words(service_name),
            Self::Cancelled | Self::Other => SummarizeError::Other.words(service_name),
            Self::ForbiddenTool => format!(
                "Zbase couldn't answer this: {service_name} tried to use more than it is allowed to. Try again."
            ),
            Self::TooManySearches => format!(
                "Zbase couldn't answer this: {service_name} wanted to search more than Zbase allows. Try a narrower question."
            ),
            Self::ExtendedSearch => format!(
                "Zbase couldn't answer this: {service_name} asked for a deeper kind of search than Zbase allows. Try again."
            ),
            Self::Garbled => format!(
                "Zbase couldn't answer this: {service_name}'s reply could not be read. Try again."
            ),
            Self::ToolDenied => format!(
                "{service_name} was blocked from using a tool, so there is no answer. Try again."
            ),
            Self::TurnLimit => format!(
                "{service_name} ran out of steps before it could answer. Try a simpler question."
            ),
            Self::SpendingCap => {
                "This question reached the spending limit for one run, so it was stopped. Try a simpler question."
                    .to_string()
            }
        }
    }

    /// A fixed word for logs: how a run ended, never any text.
    pub fn outcome_name(&self) -> &'static str {
        match self {
            Self::ForbiddenTool => "forbidden_tool",
            Self::TooManySearches => "too_many_searches",
            Self::ExtendedSearch => "extended_search",
            Self::Garbled => "garbled",
            Self::ToolDenied => "tool_denied",
            Self::TurnLimit => "turn_limit",
            Self::SpendingCap => "spending_cap",
            Self::TimedOut => "timed_out",
            Self::UsageLimit => "usage_limit",
            Self::Busy => "busy",
            Self::NotSignedIn => "not_signed_in",
            Self::NotInstalled => "not_installed",
            Self::Cancelled => "cancelled",
            Self::Other => "other",
        }
    }
}

impl From<SummarizeError> for QuestionError {
    fn from(error: SummarizeError) -> Self {
        match error {
            SummarizeError::NotInstalled => Self::NotInstalled,
            SummarizeError::NotSignedIn => Self::NotSignedIn,
            SummarizeError::UsageLimit => Self::UsageLimit,
            SummarizeError::TimedOut => Self::TimedOut,
            SummarizeError::Busy => Self::Busy,
            _ => Self::Other,
        }
    }
}

/// Answers one question. Ends early, with a failure, when `cancel` becomes
/// set.
pub trait QuestionAsker: Send + Sync {
    fn ask(
        &self,
        request: &QuestionRequest,
        search: bool,
        cancel: &AtomicBool,
    ) -> Result<Answer, QuestionError>;
}

/// Whether a search query carries a participant's username (any case; the
/// reader counts) or five or more words in a row from the messages' text.
pub fn query_leaks(query: &str, transcript: &SummaryRequest) -> bool {
    let lower = query.to_lowercase();
    let mut names: Vec<String> = vec![transcript.viewer_username.to_lowercase()];
    names.extend(transcript.entries.iter().map(|e| e.from.to_lowercase()));
    if names
        .iter()
        .any(|name| !name.is_empty() && has_whole_word(&lower, name))
    {
        return true;
    }
    let words = |text: &str| -> Vec<String> {
        text.split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '_')
            .filter(|word| !word.is_empty())
            .map(str::to_lowercase)
            .collect()
    };
    let asked = words(query);
    const RUN: usize = 5;
    if asked.len() < RUN {
        return false;
    }
    for entry in &transcript.entries {
        let said = words(&entry.text);
        if said.len() < RUN {
            continue;
        }
        for window in asked.windows(RUN) {
            if said.windows(RUN).any(|part| part == window) {
                return true;
            }
        }
    }
    false
}

/// Whether `needle` occurs in `haystack` with no letter, digit or underscore
/// touching either end. Both are already lowercase.
fn has_whole_word(haystack: &str, needle: &str) -> bool {
    let word_char = |c: char| c.is_alphanumeric() || c == '_';
    haystack.match_indices(needle).any(|(at, found)| {
        haystack[..at]
            .chars()
            .next_back()
            .is_none_or(|c| !word_char(c))
            && haystack[at + found.len()..]
                .chars()
                .next()
                .is_none_or(|c| !word_char(c))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catch_up::summarizer::TranscriptEntry;

    fn transcript(text: &str) -> SummaryRequest {
        SummaryRequest {
            viewer_username: "robin".into(),
            entries: vec![TranscriptEntry {
                from: "alicej".into(),
                time: String::new(),
                text: text.into(),
                attachments: Vec::new(),
                reply: false,
            }],
            addressed_to_you: false,
        }
    }

    #[test]
    fn four_words_in_a_row_are_not_a_leak_and_five_are() {
        let t = transcript("the launch moves to next friday morning");
        assert!(!query_leaks("launch moves to next", &t));
        assert!(query_leaks("launch moves to next friday", &t));
        assert!(!query_leaks("moves launch to next friday", &t));
    }

    #[test]
    fn debug_prints_counts_only() {
        let answer = Answer {
            text: "private words 8801".into(),
            queries: vec![SearchedFor {
                query: "private query 8802".into(),
                from_messages: false,
            }],
            reading: vec![ReadingLink {
                title: "private title 8803".into(),
                url: "https://x.example/8804".into(),
                domain: "x.example".into(),
            }],
            search_on: true,
            cost_usd: None,
            service_name: "Claude Code".into(),
        };
        let shown = format!("{answer:?}");
        for hidden in ["8801", "8802", "8803", "8804"] {
            assert!(!shown.contains(hidden));
        }
    }
}

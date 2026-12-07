//! The one swappable piece that writes a summary: a name and `summarize`.
//! Claude Code, installed on the person's computer, is the first implementation
//! (`claude_code`); the fixture piece answers tests and demo runs without
//! running anything.
use std::{fmt, sync::atomic::AtomicBool};

use super::question::{Answer, QuestionError, QuestionRequest};

/// An assistant installed on the person's computer that writes the summary.
pub trait Summarizer: Send + Sync {
    /// The name people read ("Claude Code").
    fn service_name(&self) -> &str;
    /// Writes the summary. Ends early, with a failure, when `cancel` becomes
    /// set (the feature was turned off).
    fn summarize(
        &self,
        request: &SummaryRequest,
        cancel: &AtomicBool,
    ) -> Result<Summary, SummarizeError>;

    /// The same, asking for up to three suggested questions after the
    /// bullets when `suggest` is true (only while questions are on). The
    /// default ignores the request for suggestions.
    fn summarize_suggesting(
        &self,
        request: &SummaryRequest,
        suggest: bool,
        cancel: &AtomicBool,
    ) -> Result<Summary, SummarizeError> {
        let _ = suggest;
        self.summarize(request, cancel)
    }

    /// Answers one question about the messages of a summary (M8). The default
    /// answers nothing.
    fn answer_question(
        &self,
        request: &QuestionRequest,
        search: bool,
        cancel: &AtomicBool,
    ) -> Result<Answer, QuestionError> {
        let _ = (request, search, cancel);
        Err(QuestionError::Other)
    }
}

/// One message as it travels: who, when, the text, attachment names and
/// whether it was a reply. Nothing else.
#[derive(Clone, PartialEq, Eq)]
pub struct TranscriptEntry {
    pub from: String,
    pub time: String,
    pub text: String,
    pub attachments: Vec<String>,
    pub reply: bool,
}

/// What is sent for one summary: the span's entries and who "you" is. Built
/// only by the controller from a loaded span. `Debug` prints counts, never
/// text.
#[derive(Clone, PartialEq, Eq)]
pub struct SummaryRequest {
    pub viewer_username: String,
    pub entries: Vec<TranscriptEntry>,
    /// Whether any message in the span is addressed to the reader (an
    /// @mention, their username as a whole word, a reply to one of their
    /// messages, @here or @channel). Worked out by Zbase before sending; sent
    /// as one true-or-false field.
    pub addressed_to_you: bool,
}

impl SummaryRequest {
    /// The characters of text that will travel, for the cap.
    pub fn text_len(&self) -> usize {
        self.entries
            .iter()
            .map(|entry| entry.text.chars().count())
            .sum()
    }
}

impl fmt::Debug for SummaryRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SummaryRequest")
            .field("entries", &self.entries.len())
            .field("text_len", &self.text_len())
            .finish()
    }
}

/// A finished summary and the name of the service that wrote it. Its Debug
/// never shows the text, so no `{:?}` can put a summary in a log.
#[derive(Clone, PartialEq, Eq)]
pub struct Summary {
    pub text: String,
    pub service_name: String,
}

impl fmt::Debug for Summary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Summary")
            .field("text_len", &self.text.chars().count())
            .field("service_name", &self.service_name)
            .finish()
    }
}

/// Why a summary could not be made. The words people read are composed
/// by the panel with the service's name; `Display` gives the plain reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SummarizeError {
    /// Claude Code is not on this computer (or could not be started).
    NotInstalled,
    /// Claude Code is installed but signed out.
    NotSignedIn,
    /// The person's Claude usage limit is reached.
    UsageLimit,
    Unreachable,
    TimedOut,
    Busy,
    Declined,
    /// The reply stopped before it was finished.
    CutShort,
    /// The reply held no text.
    Empty,
    /// The service answered with something unreadable.
    Other,
    /// The service had a fault of its own (a 5xx); retried once automatically.
    ServiceError,
    /// The request was too large (413); re-cut to half and sent once more.
    TooLarge,
    /// Any other refusal, with the code people can quote (403, 404, a 400).
    CouldNotAnswer(u16),
    CouldNotLoadMessages,
    /// A time window whose messages lie further back than the read can reach.
    CouldNotReadThatFarBack,
}

/// What the panel and Settings say when Claude Code is signed in in a way
/// Zbase cannot use (a sign-in variable named in Zbase's own environment).
pub fn unsupported_sign_in_words(service_name: &str) -> String {
    format!(
        "{service_name} is signed in a way Zbase can't use yet. In Terminal, type claude and use /login with your Claude plan or API key so Zbase can use it."
    )
}

impl SummarizeError {
    /// The sentence the panel shows, with the service's name where it belongs.
    pub fn words(&self, service_name: &str) -> String {
        match self {
            Self::NotInstalled => format!("{service_name} isn't installed on this computer."),
            Self::NotSignedIn => {
                format!(
                    "{service_name} isn't signed in. Open Terminal, type claude and sign in. If you sign in with a key helper or a cloud provider, Zbase can't use that yet."
                )
            }
            Self::UsageLimit => "Your Claude usage limit is reached.".to_string(),
            Self::Unreachable => format!("Couldn't reach {service_name}. Try again."),
            Self::TimedOut => "Took too long. Try again.".to_string(),
            Self::Busy => format!("{service_name} is busy; try again in a minute."),
            Self::Declined => format!("{service_name} declined to summarize this conversation."),
            Self::CutShort | Self::Empty => {
                format!("{service_name}'s answer was incomplete. Try again.")
            }
            Self::Other | Self::ServiceError => format!("{service_name} had a problem. Try again."),
            Self::TooLarge => {
                "Too many messages to summarize at once. Try a shorter span.".to_string()
            }
            Self::CouldNotAnswer(code) => {
                format!("{service_name} could not answer (code {code}). Try again.")
            }
            Self::CouldNotLoadMessages => {
                "Couldn't load the messages to summarize. Try again.".to_string()
            }
            Self::CouldNotReadThatFarBack => {
                "Couldn't read that far back in this conversation. Choose a more recent range."
                    .to_string()
            }
        }
    }

    /// A fixed word for logs: how a run ended, never any text.
    pub fn outcome_name(&self) -> &'static str {
        match self {
            Self::NotInstalled => "not_installed",
            Self::NotSignedIn => "not_signed_in",
            Self::UsageLimit => "usage_limit",
            Self::Unreachable => "unreachable",
            Self::TimedOut => "timed_out",
            Self::Busy => "busy",
            Self::Declined => "declined",
            Self::CutShort => "cut_short",
            Self::Empty => "empty",
            Self::Other => "other",
            Self::ServiceError => "service_error",
            Self::TooLarge => "too_large",
            Self::CouldNotAnswer(_) => "could_not_answer",
            Self::CouldNotLoadMessages => "could_not_load_messages",
            Self::CouldNotReadThatFarBack => "could_not_read_that_far_back",
        }
    }
}

impl fmt::Display for SummarizeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotInstalled => "isn't installed on this computer",
            Self::NotSignedIn => "isn't signed in",
            Self::UsageLimit => "usage limit is reached",
            Self::Unreachable => "couldn't be reached",
            Self::TimedOut => "took too long to answer",
            Self::Busy => "is busy; try again in a minute",
            Self::Declined => "declined to summarize this conversation",
            Self::CutShort => "stopped before the summary was finished",
            Self::Empty => "answered with no text",
            Self::Other => "could not answer",
            Self::ServiceError => "had a problem",
            Self::TooLarge => "was sent too many messages at once",
            Self::CouldNotAnswer(_) => "refused the request",
            Self::CouldNotLoadMessages => "couldn't load the messages to summarize",
            Self::CouldNotReadThatFarBack => "couldn't read that far back in this conversation",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_error_has_words() {
        for error in [
            SummarizeError::NotInstalled,
            SummarizeError::NotSignedIn,
            SummarizeError::UsageLimit,
            SummarizeError::Unreachable,
            SummarizeError::TimedOut,
            SummarizeError::Busy,
            SummarizeError::Declined,
            SummarizeError::CutShort,
            SummarizeError::Empty,
            SummarizeError::Other,
            SummarizeError::ServiceError,
            SummarizeError::TooLarge,
            SummarizeError::CouldNotAnswer(403),
            SummarizeError::CouldNotLoadMessages,
            SummarizeError::CouldNotReadThatFarBack,
        ] {
            assert!(!error.to_string().trim().is_empty());
            let words = error.words("Claude");
            assert!(words.ends_with('.'), "{words}");
        }
        assert_eq!(
            SummarizeError::Busy.words("Claude"),
            "Claude is busy; try again in a minute."
        );
        assert_eq!(
            SummarizeError::Declined.words("Fictional AI"),
            "Fictional AI declined to summarize this conversation."
        );
    }

    #[test]
    fn the_assistant_failures_use_plain_words() {
        assert_eq!(
            SummarizeError::NotInstalled.words("Claude Code"),
            "Claude Code isn't installed on this computer."
        );
        assert_eq!(
            SummarizeError::NotSignedIn.words("Claude Code"),
            "Claude Code isn't signed in. Open Terminal, type claude and sign in. If you sign in with a key helper or a cloud provider, Zbase can't use that yet."
        );
        assert_eq!(
            SummarizeError::UsageLimit.words("Claude Code"),
            "Your Claude usage limit is reached."
        );
    }

    #[test]
    fn request_debug_prints_counts_not_text() {
        let request = SummaryRequest {
            viewer_username: "robin".into(),
            entries: vec![TranscriptEntry {
                from: "alice".into(),
                time: "Dec 5, 4:10 PM".into(),
                text: "a private sentence 7781".into(),
                attachments: vec!["plan.pdf".into()],
                reply: false,
            }],
            addressed_to_you: false,
        };
        let shown = format!("{request:?}");
        assert!(!shown.contains("private sentence"));
        assert!(!shown.contains("alice"));
        assert!(shown.contains("entries: 1"));
        assert_eq!(request.text_len(), 23);
    }
}

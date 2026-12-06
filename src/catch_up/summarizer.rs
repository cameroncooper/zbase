//! The one swappable piece that writes a summary (E8): a name, `summarize` and
//! `check_key`. Claude is the first implementation (`claude`); the fixture
//! piece answers tests and demo runs without the network.
use std::fmt;

use super::key::ApiKey;

/// An AI service that writes the summary, called with the person's own key.
pub trait Summarizer: Send + Sync {
    /// The name people read ("Claude").
    fn service_name(&self) -> &str;
    fn summarize(&self, request: &SummaryRequest, key: &ApiKey) -> Result<Summary, SummarizeError>;
    /// Tries the key at no cost.
    fn check_key(&self, key: &ApiKey) -> Result<(), SummarizeError>;
}

/// One message as it travels (F3): who, when, the text, attachment names and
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
/// text (F5).
#[derive(Clone, PartialEq, Eq)]
pub struct SummaryRequest {
    pub viewer_username: String,
    pub entries: Vec<TranscriptEntry>,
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
/// never shows the text, so no `{:?}` can put a summary in a log (F5).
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

/// Why a summary could not be made (E5). The words people read are composed
/// by the panel with the service's name; `Display` gives the plain reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SummarizeError {
    NoKey,
    KeyNotAccepted,
    OutOfCredit,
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
    /// The key store (the Keychain, Credential Manager) could not be read
    /// just now; the key may well be there (S20e). Holds the store's label.
    KeyStoreUnavailable(String),
}

impl SummarizeError {
    /// The sentence the panel shows, with the service's name where it belongs.
    pub fn words(&self, service_name: &str) -> String {
        match self {
            Self::NoKey => format!("No key saved. Add your {service_name} key in Preferences."),
            Self::KeyNotAccepted => format!("{service_name} did not accept your key."),
            Self::OutOfCredit => "Your account is out of credit.".to_string(),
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
            Self::KeyStoreUnavailable(label) => format!("Couldn't reach {label}. Try again."),
        }
    }
}

impl fmt::Display for SummarizeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoKey => "no key saved",
            Self::KeyNotAccepted => "did not accept your key",
            Self::OutOfCredit => "your account is out of credit",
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
            Self::KeyStoreUnavailable(_) => "couldn't read the saved key",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_error_has_words() {
        for error in [
            SummarizeError::NoKey,
            SummarizeError::KeyNotAccepted,
            SummarizeError::OutOfCredit,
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
        };
        let shown = format!("{request:?}");
        assert!(!shown.contains("private sentence"));
        assert!(!shown.contains("alice"));
        assert!(shown.contains("entries: 1"));
        assert_eq!(request.text_len(), 23);
    }
}

//! What can go wrong when an AI service is asked for something. The screen
//! prefixes the service name, for example "Claude did not accept your key".
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SummarizeError {
    KeyNotAccepted,
    Unreachable,
    TimedOut,
    Busy,
    Other,
}

impl fmt::Display for SummarizeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::KeyNotAccepted => "did not accept your key",
            Self::Unreachable => "couldn't be reached",
            Self::TimedOut => "took too long to answer",
            Self::Busy => "is busy; try again in a minute",
            Self::Other => "could not answer",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_read_in_plain_words() {
        assert_eq!(
            SummarizeError::KeyNotAccepted.to_string(),
            "did not accept your key"
        );
        assert_eq!(
            SummarizeError::Unreachable.to_string(),
            "couldn't be reached"
        );
        assert_eq!(
            SummarizeError::TimedOut.to_string(),
            "took too long to answer"
        );
        assert_eq!(
            SummarizeError::Busy.to_string(),
            "is busy; try again in a minute"
        );
        assert_eq!(SummarizeError::Other.to_string(), "could not answer");
    }
}

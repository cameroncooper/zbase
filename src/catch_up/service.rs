//! The one place that names the assistant in use. Plugging in another
//! assistant changes this file and the piece it points at; the Settings
//! words, the detection and the summary panel read everything from here.
use super::summarizer::Summarizer;

pub use super::claude_code::{ASSISTANT_NAME, AssistantStatus, SERVICE_NAME};
pub use super::summarizer::unsupported_sign_in_words;

/// What the sign-in check after the last failed run found, taken once. None in
/// a test build.
pub fn take_sign_in_finding() -> Option<AssistantStatus> {
    #[cfg(test)]
    return None;
    #[cfg(not(test))]
    real::take_finding()
}

/// Where to get the assistant, for Settings when it is not installed.
pub const INSTALL_URL: &str = "https://code.claude.com/docs/en/setup";

/// The parts that run the real assistant. Not built in tests, which never run
/// a real program.
#[cfg(not(test))]
mod real {
    use std::{
        path::PathBuf,
        sync::{Arc, Mutex, atomic::AtomicBool},
    };

    use super::super::claude_code::{
        AssistantStatus, ClaudeCodeSummarizer, RealFiles, SERVICE_NAME, Surroundings,
        check_status_with, find_program, process_run_lock,
    };
    use super::super::question::{Answer, QuestionError, QuestionRequest};
    use super::super::runner::{ProcessRunner, SystemRunner};
    use super::super::summarizer::{SummarizeError, Summarizer, Summary, SummaryRequest};

    /// The program that passed the last check. A summary runs exactly this
    /// path, never a fresh lookup, so what was checked is what runs.
    static CHECKED_PROGRAM: Mutex<Option<PathBuf>> = Mutex::new(None);

    static LAST_FINDING: Mutex<Option<AssistantStatus>> = Mutex::new(None);

    pub fn take_finding() -> Option<AssistantStatus> {
        LAST_FINDING
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }

    fn set_checked_program(program: Option<PathBuf>) {
        *CHECKED_PROGRAM
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = program;
    }

    fn checked_program() -> Option<PathBuf> {
        CHECKED_PROGRAM
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn detect(cancel: &AtomicBool) -> AssistantStatus {
        let surroundings = Surroundings::current();
        let Some(program) = find_program(&RealFiles, &surroundings) else {
            set_checked_program(None);
            return AssistantStatus::NotInstalled;
        };
        let status = check_status_with(
            &program,
            &SystemRunner,
            &surroundings,
            &process_run_lock(),
            cancel,
        );
        // A check that was cancelled says nothing about the program.
        if !cancel.load(std::sync::atomic::Ordering::SeqCst) {
            set_checked_program((status == AssistantStatus::Ready).then_some(program));
        }
        status
    }

    /// Runs the assistant that passed the last check.
    pub struct InstalledAssistant {
        pub runner: Arc<dyn ProcessRunner>,
    }

    impl InstalledAssistant {
        /// A runner for the program that passed the last check.
        fn checked_summarizer(&self) -> Option<ClaudeCodeSummarizer> {
            let program = checked_program()?;
            Some(ClaudeCodeSummarizer::with_lock(
                program,
                Arc::clone(&self.runner),
                Surroundings::current(),
                process_run_lock(),
            ))
        }

        fn note_finding(summarizer: &ClaudeCodeSummarizer) {
            if let Some(finding) = summarizer.last_sign_in_finding() {
                *LAST_FINDING
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(finding);
            }
        }
    }

    impl Summarizer for InstalledAssistant {
        fn service_name(&self) -> &str {
            SERVICE_NAME
        }

        fn summarize(
            &self,
            request: &SummaryRequest,
            cancel: &AtomicBool,
        ) -> Result<Summary, SummarizeError> {
            self.summarize_suggesting(request, false, cancel)
        }

        fn summarize_suggesting(
            &self,
            request: &SummaryRequest,
            suggest: bool,
            cancel: &AtomicBool,
        ) -> Result<Summary, SummarizeError> {
            let Some(summarizer) = self.checked_summarizer() else {
                return Err(SummarizeError::NotInstalled);
            };
            let result = summarizer.summarize_suggesting(request, suggest, cancel);
            Self::note_finding(&summarizer);
            result
        }

        fn answer_question(
            &self,
            request: &QuestionRequest,
            search: bool,
            cancel: &AtomicBool,
        ) -> Result<Answer, QuestionError> {
            let Some(summarizer) = self.checked_summarizer() else {
                return Err(QuestionError::NotInstalled);
            };
            let result = summarizer.answer_question(request, search, cancel);
            Self::note_finding(&summarizer);
            result
        }
    }

    pub fn summarizer() -> Box<dyn Summarizer> {
        Box::new(InstalledAssistant {
            runner: Arc::new(SystemRunner),
        })
    }
}

/// Finds the assistant on this computer and asks whether it is signed in.
/// Runs programs, so it is called only off the window's thread. A demo run on
/// the fictional workspace (not switched to `live`) and a test build run
/// nothing: they get a canned answer.
pub fn detect_assistant(cancel: &std::sync::atomic::AtomicBool) -> AssistantStatus {
    #[cfg(test)]
    {
        let _ = cancel;
        AssistantStatus::NotInstalled
    }
    #[cfg(not(test))]
    {
        #[cfg(feature = "demo-fixtures")]
        if demo_backend_in_use() && !demo_live() {
            return AssistantStatus::Ready;
        }
        real::detect(cancel)
    }
}

/// The summarizer this run of the app uses. Only a run against the demo
/// backend (both demo switches set, the same test the router uses) gets the
/// fixture, and only there does `ZBASE_DEMO_CATCH_UP=live` reach the real
/// assistant; a demo build run against real Keybase always gets the real one.
pub fn summarizer_for_this_run() -> Box<dyn Summarizer> {
    // A test build never runs the real assistant.
    #[cfg(test)]
    return Box::new(super::fixture::FixtureSummarizer::new(
        SERVICE_NAME,
        super::fixture::FixtureMode::Ready,
    ));
    #[cfg(not(test))]
    {
        #[cfg(feature = "demo-fixtures")]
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
        real::summarizer()
    }
}

/// Whether the demo scenes look for and run the real assistant. Never in a
/// test build.
#[cfg(any(test, feature = "demo-fixtures"))]
pub fn demo_uses_real_assistant() -> bool {
    #[cfg(test)]
    return false;
    #[cfg(not(test))]
    demo_live()
}

#[cfg(all(not(test), feature = "demo-fixtures"))]
const DEMO_MODE_VAR: &str = "ZBASE_DEMO_CATCH_UP";

/// A demo run switched to the real assistant (`ZBASE_DEMO_CATCH_UP=live`),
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

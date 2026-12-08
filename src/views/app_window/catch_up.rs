//! The Catch me up panel and its flow in the window: the control, keystroke
//! and palette entry start it; the span is read from the backend; the confirm
//! step asks before anything leaves; the summary is written on a background
//! thread and drawn as plain text rows. The state machine itself is
//! `catch_up::controller`; this file only feeds it and draws what it says.
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, Sender},
};

use super::*;
use crate::catch_up::controller::{
    CatchUpController, LoadedSpan, MESSAGE_CAP, Panel, SpanChoice, SpanError, SpanFacts, SpanPage,
    Step, SummaryDetails,
};
use crate::catch_up::render::render_summary;
use crate::catch_up::service::{AssistantStatus, detect_assistant};
use crate::catch_up::settings::catch_up_commands_available;
use crate::catch_up::summarizer::{SummarizeError, Summarizer, Summary, SummaryRequest};
use crate::domain::message::MessageFragment;
use crate::state::effect::Effect;
use crate::views::{danger, primary_button, secondary_button, typography};
use gpui_kit::{SharedString, prelude::FluentBuilder};

/// The pause before an automatic resend (spec: "after 2 s").
const RESEND_DELAY: Duration = Duration::from_secs(2);
/// How often a request waiting on an earlier one checks again.
const IN_FLIGHT_WAIT: Duration = Duration::from_secs(1);
/// The window coming forward looks for Claude Code again at most this often.
const DETECT_ON_ACTIVATION_EVERY: Duration = Duration::from_secs(30);

type Finished = (ConversationId, u64, Result<Summary, SummarizeError>);

pub(super) struct CatchUpUi {
    controller: CatchUpController,
    summarizer: Arc<dyn Summarizer>,
    finished_tx: Sender<Finished>,
    finished_rx: Receiver<Finished>,
    /// Automatic resends waiting out their pause.
    resends: Vec<Resend>,
    /// Whether the point an attempt reads from was approximate.
    approximate: HashMap<u64, bool>,
    /// The confirm step's "Don't ask again for this conversation" check.
    dont_ask_again: bool,
    /// The conversation open at the last tick, to notice leaving it.
    open_conversation: Option<ConversationId>,
    /// Conversations with a request still on its thread. A new request for the
    /// same conversation waits until the old answer is in.
    in_flight: HashSet<ConversationId>,
    /// Set when the feature is turned off, so a run in progress is ended.
    /// Replaced by a fresh flag then, so later runs are not born cancelled.
    cancel: Arc<AtomicBool>,
    /// What the latest look for Claude Code found; `None` before the first.
    pub(super) assistant: Option<AssistantStatus>,
    /// A look for Claude Code is running (off the window's thread).
    detecting: bool,
    /// Look again was asked for while a look was running.
    detect_again: bool,
    last_detect: Option<Instant>,
    /// A look's answer, or `None` when it was cancelled before it finished.
    detect_tx: Sender<Option<AssistantStatus>>,
    detect_rx: Receiver<Option<AssistantStatus>>,
    /// Demo scenes fix the assistant's state, so no look overrides it.
    #[cfg(any(test, feature = "demo-fixtures"))]
    demo_pinned: bool,
    /// Demo scenes that show "Summarizing…" or a failure hold every send, so
    /// the state stays on screen and nothing is asked of any summarizer.
    #[cfg(any(test, feature = "demo-fixtures"))]
    demo_hold_sends: bool,
}

struct Resend {
    due: Instant,
    conversation: ConversationId,
    attempt: u64,
    request: SummaryRequest,
}

impl CatchUpUi {
    pub(super) fn new() -> Self {
        let summarizer: Arc<dyn Summarizer> =
            Arc::from(crate::catch_up::service::summarizer_for_this_run());
        let (finished_tx, finished_rx) = mpsc::channel();
        let (detect_tx, detect_rx) = mpsc::channel();
        Self {
            controller: CatchUpController::new(summarizer.service_name()),
            summarizer,
            finished_tx,
            finished_rx,
            resends: Vec::new(),
            approximate: HashMap::new(),
            dont_ask_again: false,
            open_conversation: None,
            in_flight: HashSet::new(),
            cancel: Arc::new(AtomicBool::new(false)),
            assistant: None,
            detecting: false,
            detect_again: false,
            last_detect: None,
            detect_tx,
            detect_rx,
            #[cfg(any(test, feature = "demo-fixtures"))]
            demo_pinned: false,
            #[cfg(any(test, feature = "demo-fixtures"))]
            demo_hold_sends: false,
        }
    }
}

/// Local midnight `days_back` days ago, in milliseconds.
fn local_midnight_ms(days_back: i64) -> i64 {
    use chrono::{Local, TimeZone};
    let date = Local::now().date_naive() - chrono::Duration::days(days_back);
    // Where the clocks skip midnight, the day starts at the first hour that
    // exists. Never "the beginning of time": that would read all history.
    (0..=3)
        .find_map(|hour| {
            Local
                .from_local_datetime(&date.and_hms_opt(hour, 0, 0)?)
                .earliest()
        })
        .map(|time| time.timestamp_millis())
        .unwrap_or_else(|| Local::now().timestamp_millis())
}

/// "1,230".
fn thousands(value: usize) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!(
        "{} {}",
        thousands(count),
        if count == 1 { one } else { many }
    )
}

/// The pane header's second line: "42 messages since Dec 5, 4:10 PM".
pub(crate) fn catch_up_subtitle(details: &SummaryDetails) -> String {
    let about = if details.approximate { "about " } else { "" };
    let since = details
        .since
        .as_ref()
        .map(|since| format!(" since {since}"))
        .unwrap_or_default();
    format!(
        "{about}{}{since}",
        plural(details.covered, "message", "messages")
    )
}

/// "Send 42 messages from 5 people (since Dec 5, 4:10 PM) to Claude, through
/// Claude Code on this computer, under your own Claude account, its terms and
/// its privacy settings? Only you see the summary."
pub(crate) fn confirm_words(details: &SummaryDetails, service_name: &str) -> String {
    let about = if details.approximate { "about " } else { "" };
    let since = details
        .since
        .as_ref()
        .map(|since| format!(" (since {since})"))
        .unwrap_or_default();
    format!(
        "Send {about}{} from {}{since} to {}, through {service_name} on this computer, under your own {} account, its terms and its privacy settings? Only you see the summary.",
        plural(details.covered, "message", "messages"),
        plural(details.people, "person", "people"),
        crate::catch_up::service::ASSISTANT_NAME,
        crate::catch_up::service::ASSISTANT_NAME,
    )
}

/// "Covers the latest 400 of about 1,230 messages", only when cut.
pub(crate) fn cap_words(details: &SummaryDetails) -> Option<String> {
    (details.total_about > details.covered).then(|| {
        format!(
            "Covers the latest {} of about {} messages.",
            thousands(details.covered),
            thousands(details.total_about)
        )
    })
}

/// The failure sentence.
pub(crate) fn failure_words(error: &SummarizeError, service_name: &str) -> String {
    error.words(service_name)
}

/// Failures that Preferences fixes (where Look again is), not trying again.
fn failure_needs_preferences(error: &SummarizeError) -> bool {
    matches!(
        error,
        SummarizeError::NotInstalled | SummarizeError::NotSignedIn
    )
}

fn caption(text: impl Into<SharedString>) -> AnyElement {
    div()
        .text_size(typography::caption())
        .text_color(rgb(text_secondary()))
        .child(text.into())
        .into_any_element()
}

fn body_text(text: impl Into<SharedString>) -> AnyElement {
    div()
        .text_size(typography::label())
        .text_color(rgb(text_primary()))
        .child(text.into())
        .into_any_element()
}

impl AppWindow {
    fn catch_up_viewer(&self) -> String {
        self.models
            .app
            .current_user_id
            .as_ref()
            .map(|user| user.0.clone())
            .unwrap_or_default()
    }

    /// The control, ⇧⌘U and the palette entry. Does nothing while the
    /// feature is off (the keystroke is installed at launch either way).
    /// With the panel open and nothing in progress, closes it, as the other
    /// header buttons do.
    pub(crate) fn catch_me_up(&mut self, cx: &mut Context<Self>) {
        if !catch_up_commands_available(&self.models.settings.catch_up) {
            return;
        }
        let conversation = self.models.conversation.summary.id.clone();
        // Only with a conversation on screen: on Activity, Search or a home
        // page the last conversation is not what the person is looking at.
        if conversation.0.is_empty() || self.models.navigation.current.conversation_key().is_none()
        {
            return;
        }
        if self.models.navigation.right_pane == RightPaneMode::CatchUp
            && !self.catch_up.controller.in_progress(&conversation)
        {
            self.catch_up.controller.cancel(&conversation);
            self.close_right_pane_state(cx);
            self.refresh(cx);
            return;
        }
        if !self.models.settings.show_right_pane {
            self.models.push_toast(
                "The side panel is turned off in Settings",
                Some(ToastAction::OpenPreferences),
            );
            self.refresh(cx);
            return;
        }
        self.models.set_right_pane(RightPaneMode::CatchUp);
        self.catch_up_start(cx);
    }

    /// Starts (or shows) the summary for the open conversation.
    fn catch_up_start(&mut self, cx: &mut Context<Self>) {
        let conversation = self.models.conversation.summary.id.clone();
        self.catch_up.dont_ask_again = false;
        let step = self
            .catch_up
            .controller
            .click(&self.models.settings.catch_up, &conversation);
        self.run_catch_up_step(conversation, step, false);
        self.refresh(cx);
    }

    fn run_catch_up_step(&mut self, conversation: ConversationId, step: Step, resend: bool) {
        match step {
            Step::Nothing => {}
            Step::LoadSpan { attempt } => self.load_catch_up_span(conversation, attempt),
            Step::Dispatch { attempt, request } if resend => self.catch_up.resends.push(Resend {
                due: Instant::now() + RESEND_DELAY,
                conversation,
                attempt,
                request,
            }),
            Step::Dispatch { attempt, request } => {
                self.send_catch_up(conversation, attempt, request)
            }
        }
    }

    fn load_catch_up_span(&mut self, conversation: ConversationId, attempt: u64) {
        let Some(choice) = self.catch_up.controller.span_choice(&conversation, attempt) else {
            return;
        };
        let point = self
            .app_store
            .snapshot()
            .backend
            .catch_up_points
            .get(&conversation)
            .cloned();
        let (after, since_ms, limit) = match choice {
            SpanChoice::SinceLastRead => match &point {
                Some(point) => (Some(point.message_id.clone()), None, MESSAGE_CAP),
                // No point: nothing missed, so the spans are offered.
                None => {
                    self.catch_up_span_arrived(
                        conversation,
                        attempt,
                        Ok(SpanPage {
                            complete: true,
                            ..SpanPage::default()
                        }),
                    );
                    return;
                }
            },
            SpanChoice::Today => (None, Some(local_midnight_ms(0)), MESSAGE_CAP),
            SpanChoice::YesterdayAndToday => (None, Some(local_midnight_ms(1)), MESSAGE_CAP),
            SpanChoice::Last50 => (None, None, 50),
        };
        let approximate =
            choice == SpanChoice::SinceLastRead && point.is_some_and(|point| point.approximate);
        self.catch_up.approximate.insert(attempt, approximate);
        let events = self.backend_router.apply_effects(&[Effect::Backend(
            BackendCommand::LoadCatchUpSpan {
                conversation_id: conversation,
                request: attempt,
                after,
                since_ms,
                limit,
            },
        )]);
        let rest = self.take_catch_up_events(events);
        self.pending_backend_events.extend(rest);
    }

    /// Takes the span answers out of a batch of backend events, before the
    /// store sees them, and returns the rest.
    pub(super) fn take_catch_up_events(&mut self, events: Vec<BackendEvent>) -> Vec<BackendEvent> {
        let mut rest = Vec::with_capacity(events.len());
        for event in events {
            match event {
                BackendEvent::CatchUpSpan {
                    conversation_id,
                    request,
                    result,
                } => self.catch_up_span_arrived(conversation_id, request, result),
                BackendEvent::CommandFailed { command, error } => match *command {
                    BackendCommand::LoadCatchUpSpan {
                        conversation_id,
                        request,
                        ..
                    } => self.catch_up_span_arrived(conversation_id, request, Err(error)),
                    command => rest.push(BackendEvent::CommandFailed {
                        command: Box::new(command),
                        error,
                    }),
                },
                other => rest.push(other),
            }
        }
        rest
    }

    fn catch_up_span_arrived(
        &mut self,
        conversation: ConversationId,
        attempt: u64,
        result: Result<SpanPage, String>,
    ) {
        let approximate = self.catch_up.approximate.remove(&attempt).unwrap_or(false);
        let span = match result {
            Ok(page) => {
                self.catch_up.controller.note_span_facts(
                    &conversation,
                    attempt,
                    SpanFacts {
                        approximate,
                        total_about: page.total_about,
                        newest_message: page.newest_message,
                    },
                );
                Ok(LoadedSpan {
                    viewer_username: self.catch_up_viewer(),
                    entries: page.entries,
                    complete: page.complete,
                })
            }
            Err(error) => {
                tracing::debug!(%error, "catch_up.span.failed");
                Err(SpanError)
            }
        };
        let step = self.catch_up.controller.span_loaded(
            &self.models.settings.catch_up,
            &conversation,
            attempt,
            span,
        );
        self.run_catch_up_step(conversation, step, false);
    }

    /// The only place a summary request leaves: on its own thread, handed to
    /// the assistant on this computer.
    fn send_catch_up(
        &mut self,
        conversation: ConversationId,
        attempt: u64,
        request: SummaryRequest,
    ) {
        let settings = &self.models.settings.catch_up;
        if !settings.enabled || !self.catch_up.controller.is_loading(&conversation, attempt) {
            return;
        }
        // Claude Code was found signed out while this waited (by another
        // request or a look): nothing is run.
        if !settings.assistant_ready {
            let step = self.catch_up.controller.finished(
                settings,
                &conversation,
                attempt,
                Err(SummarizeError::NotSignedIn),
            );
            self.run_catch_up_step(conversation, step, false);
            return;
        }
        #[cfg(any(test, feature = "demo-fixtures"))]
        if self.catch_up.demo_hold_sends {
            return;
        }
        if self.catch_up.in_flight.contains(&conversation) {
            self.catch_up.resends.push(Resend {
                due: Instant::now() + IN_FLIGHT_WAIT,
                conversation,
                attempt,
                request,
            });
            return;
        }
        let summarizer = Arc::clone(&self.catch_up.summarizer);
        let sender = self.catch_up.finished_tx.clone();
        let cancel = Arc::clone(&self.catch_up.cancel);
        let thread_conversation = conversation.clone();
        let spawned = std::thread::Builder::new()
            .name("catch-up-summary".into())
            .spawn(move || {
                // A panic still answers, so the panel never stays on
                // "Summarizing…" with every later click refused.
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    summarizer.summarize(&request, &cancel)
                }))
                .unwrap_or(Err(SummarizeError::Other));
                let _ = sender.send((thread_conversation, attempt, result));
            });
        if spawned.is_ok() {
            self.catch_up.in_flight.insert(conversation);
        } else {
            let step = self.catch_up.controller.finished(
                &self.models.settings.catch_up,
                &conversation,
                attempt,
                Err(SummarizeError::Other),
            );
            self.run_catch_up_step(conversation, step, true);
        }
    }

    /// Looks for Claude Code on this computer and asks whether it is signed
    /// in, on a thread of its own. One look at a time: asked again while one
    /// runs, it looks once more when that one ends.
    pub(crate) fn catch_up_detect(&mut self) {
        if !self.models.settings.catch_up.enabled {
            return;
        }
        #[cfg(any(test, feature = "demo-fixtures"))]
        if self.catch_up.demo_pinned {
            return;
        }
        if self.catch_up.detecting {
            self.catch_up.detect_again = true;
            return;
        }
        self.catch_up.detecting = true;
        self.catch_up.detect_again = false;
        self.catch_up.last_detect = Some(Instant::now());
        let sender = self.catch_up.detect_tx.clone();
        // The same flag a summary run uses: turning the feature off or
        // quitting ends a look in progress too.
        let cancel = Arc::clone(&self.catch_up.cancel);
        let spawned = std::thread::Builder::new()
            .name("catch-up-detect".into())
            .spawn(move || {
                let status = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    detect_assistant(&cancel)
                }))
                .unwrap_or(AssistantStatus::CouldNotCheck);
                let answer = (!cancel.load(Ordering::SeqCst)).then_some(status);
                let _ = sender.send(answer);
            });
        if spawned.is_err() {
            self.catch_up.detecting = false;
            self.catch_up.assistant = Some(AssistantStatus::CouldNotCheck);
        }
    }

    /// The window came forward: look again if Claude Code was not found ready
    /// last time (the person may have just signed in), at most every 30 s.
    pub(crate) fn catch_up_detect_on_activation(&mut self) {
        let ui = &self.catch_up;
        if !self.models.settings.catch_up.enabled
            || ui.detecting
            || ui.assistant == Some(AssistantStatus::Ready)
            || ui
                .last_detect
                .is_some_and(|at| at.elapsed() < DETECT_ON_ACTIVATION_EVERY)
        {
            return;
        }
        self.catch_up_detect();
    }

    /// Takes in what a look found. Returns whether anything changed.
    pub(super) fn drain_catch_up_detection(&mut self, cx: &mut Context<Self>) -> bool {
        let mut changed = false;
        while let Ok(answer) = self.catch_up.detect_rx.try_recv() {
            self.catch_up.detecting = false;
            changed = true;
            let Some(status) = answer else {
                // Cancelled: says nothing about Claude Code. Look again if
                // the feature is on again by now.
                if self.models.settings.catch_up.enabled && self.catch_up.assistant.is_none() {
                    self.catch_up_detect();
                }
                continue;
            };
            #[cfg(any(test, feature = "demo-fixtures"))]
            if self.catch_up.demo_pinned {
                continue;
            }
            if !self.models.settings.catch_up.enabled {
                continue;
            }
            self.catch_up.assistant = Some(status);
            let was_ready = self.models.settings.catch_up.assistant_ready;
            let ready = status == AssistantStatus::Ready;
            self.models.settings.catch_up.set_assistant_ready(ready);
            if was_ready && !ready {
                self.catch_up_settings_changed(cx);
            }
            if self.catch_up.detect_again {
                self.catch_up_detect();
            }
        }
        changed
    }

    /// Everything running or queued for Claude Code stops: runs and checks are
    /// ended through the register, waiting summaries give up, queued sends are
    /// dropped. Later work gets a fresh flag.
    fn catch_up_stop_work(&mut self) {
        self.catch_up.cancel.store(true, Ordering::SeqCst);
        self.catch_up.cancel = Arc::new(AtomicBool::new(false));
        self.catch_up.resends.clear();
        crate::catch_up::runner::end_all_runs();
    }

    /// The panel's words for a failure. A sign-in Zbase can't use is never
    /// described as "not signed in".
    fn catch_up_failure_words(&self, error: &SummarizeError, service: &str) -> String {
        if matches!(error, SummarizeError::NotSignedIn)
            && self.catch_up.assistant == Some(AssistantStatus::UnsupportedSignIn)
        {
            return crate::catch_up::service::unsupported_sign_in_words(service);
        }
        failure_words(error, service)
    }

    /// The app is closing: a Claude Code run or look in progress is ended.
    pub(crate) fn catch_up_stop_for_quit(&self) {
        self.catch_up.cancel.store(true, Ordering::SeqCst);
        // Ended here and now, before the app goes: the process group is its
        // own and would otherwise outlive Zbase.
        crate::catch_up::runner::end_all_runs_for_quit();
    }

    /// Settings › Look again.
    pub(crate) fn catch_up_look_again(&mut self, cx: &mut Context<Self>) {
        self.catch_up_detect();
        self.refresh(cx);
    }

    /// Whether a look for Claude Code is running, for Settings.
    pub(crate) fn catch_up_detecting(&self) -> bool {
        self.catch_up.detecting || self.catch_up.assistant.is_none()
    }

    /// Every tick: finished summaries, resends whose pause is over, and
    /// leaving a conversation. Returns whether anything changed.
    pub(super) fn drain_catch_up(&mut self) -> bool {
        let mut changed = false;
        let open = self.models.conversation.summary.id.clone();
        if self.catch_up.open_conversation.as_ref() != Some(&open)
            && let Some(previous) = self.catch_up.open_conversation.replace(open)
        {
            self.catch_up.controller.left(&previous);
            changed = true;
        }
        while let Ok((conversation, attempt, result)) = self.catch_up.finished_rx.try_recv() {
            self.catch_up.in_flight.remove(&conversation);
            let signed_out = matches!(result, Err(SummarizeError::NotSignedIn));
            let step = self.catch_up.controller.finished(
                &self.models.settings.catch_up,
                &conversation,
                attempt,
                result,
            );
            if signed_out {
                // Signed out since the last look: the failure is on the panel
                // now, and the record follows, so the control is gone once
                // the person leaves it.
                self.models.settings.catch_up.set_assistant_ready(false);
                self.catch_up.assistant = None;
                self.catch_up_stop_work();
                // The check after the failed run said which it is: not
                // signed in, or signed in a way Zbase can't use. Without that,
                // a fresh look says.
                match crate::catch_up::service::take_sign_in_finding() {
                    Some(status @ AssistantStatus::UnsupportedSignIn) => {
                        self.catch_up.assistant = Some(status);
                    }
                    _ => self.catch_up_detect(),
                }
            }
            self.run_catch_up_step(conversation, step, true);
            changed = true;
        }
        #[cfg(feature = "demo-fixtures")]
        if changed {
            let open = self.models.conversation.summary.id.clone();
            tracing::warn!(
                "demo.catch_up.panel={}",
                panel_kind(&self.catch_up.controller.panel(&open))
            );
        }
        if !self.catch_up.resends.is_empty() {
            let now = Instant::now();
            let (due, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut self.catch_up.resends)
                .into_iter()
                .partition(|resend| resend.due <= now);
            self.catch_up.resends = waiting;
            for resend in due {
                self.send_catch_up(resend.conversation, resend.attempt, resend.request);
                changed = true;
            }
        }
        changed
    }

    /// The feature turned off, or Claude Code no longer usable (signed out, or
    /// signed in a way Zbase can't use): every Claude Code run in progress is
    /// ended at once, pending resends are dropped, late results are discarded
    /// by the controller, and the panel closes.
    pub(super) fn catch_up_settings_changed(&mut self, cx: &mut Context<Self>) {
        let settings = &self.models.settings.catch_up;
        let CatchUpUi {
            controller,
            resends,
            approximate,
            cancel,
            assistant,
            ..
        } = &mut self.catch_up;
        controller.settings_changed(settings);
        resends.retain(|resend| controller.is_loading(&resend.conversation, resend.attempt));
        if !settings.enabled {
            approximate.clear();
            *assistant = None;
        }
        if !settings.enabled || !settings.assistant_ready {
            // Every run and check in progress is ended through the register
            // and every summary still waiting is told to give up; summaries
            // queued for a later send are dropped. Later work gets a fresh
            // flag.
            cancel.store(true, Ordering::SeqCst);
            *cancel = Arc::new(AtomicBool::new(false));
            resends.clear();
            crate::catch_up::runner::end_all_runs();
        }
        // Off or not signed in: the panel is gone. A kept summary stays
        // in memory and shows again if the person opens the panel.
        if (!settings.enabled || !settings.assistant_ready)
            && self.models.navigation.right_pane == RightPaneMode::CatchUp
        {
            self.close_right_pane_state(cx);
        }
    }

    fn catch_up_send(&mut self, cx: &mut Context<Self>) {
        let conversation = self.models.conversation.summary.id.clone();
        let before = self.models.settings.catch_up.dont_ask.len();
        let step = self.catch_up.controller.send(
            &mut self.models.settings.catch_up,
            &conversation,
            self.catch_up.dont_ask_again,
        );
        if self.models.settings.catch_up.dont_ask.len() != before {
            self.persist_settings();
        }
        self.run_catch_up_step(conversation, step, false);
        self.refresh(cx);
    }

    /// Cancel on the confirm step or while gathering: nothing is sent and the
    /// panel goes quiet.
    fn catch_up_cancel(&mut self, cx: &mut Context<Self>) {
        let conversation = self.models.conversation.summary.id.clone();
        self.catch_up.controller.cancel(&conversation);
        self.close_right_pane_state(cx);
        self.refresh(cx);
    }

    fn catch_up_try_again(&mut self, cx: &mut Context<Self>) {
        let conversation = self.models.conversation.summary.id.clone();
        self.catch_up.dont_ask_again = false;
        let step = self
            .catch_up
            .controller
            .try_again(&self.models.settings.catch_up, &conversation);
        self.run_catch_up_step(conversation, step, false);
        self.refresh(cx);
    }

    fn catch_up_again(&mut self, cx: &mut Context<Self>) {
        let conversation = self.models.conversation.summary.id.clone();
        self.catch_up.dont_ask_again = false;
        let step = self
            .catch_up
            .controller
            .summarize_again(&self.models.settings.catch_up, &conversation);
        self.run_catch_up_step(conversation, step, false);
        self.refresh(cx);
    }

    fn catch_up_choose(&mut self, choice: SpanChoice, cx: &mut Context<Self>) {
        let conversation = self.models.conversation.summary.id.clone();
        self.catch_up.dont_ask_again = false;
        let step = self.catch_up.controller.choose_span(
            &self.models.settings.catch_up,
            &conversation,
            choice,
        );
        self.run_catch_up_step(conversation, step, false);
        self.refresh(cx);
    }

    /// Messages newer than the ones a kept summary covers.
    fn catch_up_new_since(&self, conversation: &ConversationId, details: &SummaryDetails) -> usize {
        let Some(newest) = details.newest_message else {
            return 0;
        };
        let snapshot = self.app_store.snapshot();
        if snapshot.timeline.conversation_id.as_ref() != Some(conversation) {
            return 0;
        }
        snapshot
            .timeline
            .messages
            .iter()
            .filter(|message| message.event.is_none())
            .filter_map(|message| message.id.0.parse::<u64>().ok())
            .filter(|id| *id > newest)
            .count()
    }

    pub(in crate::views::app_window) fn render_catch_up_panel(
        &mut self,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let conversation = self.models.conversation.summary.id.clone();
        let service = self.catch_up.controller.service_name().to_string();
        let details = self.catch_up.controller.details(&conversation).cloned();
        let panel = self.catch_up.controller.panel(&conversation);
        let subtitle = match (&panel, &details) {
            (Panel::Confirm(_) | Panel::Ready(_) | Panel::Working, Some(details)) => {
                Some(catch_up_subtitle(details))
            }
            _ => None,
        };
        let mut body = div().flex().flex_col().gap_3().px_4().pt_3().pb_4();
        body = match panel {
            Panel::Hidden => body
                .child(body_text(
                    "Summarize the messages you missed in this conversation.",
                ))
                .child(
                    div().flex().child(
                        primary_button("catch-up-start", "Catch me up")
                            .on_click(cx.listener(|this, _, _, cx| this.catch_up_start(cx))),
                    ),
                ),
            Panel::Working if self.catch_up.controller.is_gathering(&conversation) => {
                body.child(body_text("Gathering messages…")).child(
                    div().flex().child(
                        secondary_button("catch-up-cancel", "Cancel")
                            .on_click(cx.listener(|this, _, _, cx| this.catch_up_cancel(cx))),
                    ),
                )
            }
            Panel::Working => body.child(body_text(format!("Summarizing with {service}…"))),
            Panel::Confirm(_) => {
                let details = details.clone().unwrap_or(SummaryDetails {
                    count: 0,
                    people: 0,
                    since: None,
                    covered: 0,
                    total_about: 0,
                    approximate: false,
                    newest_message: None,
                    choice: SpanChoice::SinceLastRead,
                });
                let checked = self.catch_up.dont_ask_again;
                body.child(body_text(confirm_words(&details, &service)))
                    .when_some(cap_words(&details), |body, words| {
                        body.child(caption(words))
                    })
                    .child(
                        div()
                            .id("catch-up-dont-ask")
                            .flex()
                            .items_center()
                            .gap_2()
                            .cursor(CursorStyle::PointingHand)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.catch_up.dont_ask_again = !this.catch_up.dont_ask_again;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .size(px(16.))
                                    .flex_shrink_0()
                                    .rounded(px(4.))
                                    .border_1()
                                    .border_color(rgb(crate::views::field_border()))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(checked, |box_| {
                                        box_.bg(rgb(crate::views::accent_strong())).child(
                                            crate::views::icon_asset(
                                                "assets/icons/check.svg",
                                                12.,
                                                0xffffff,
                                            ),
                                        )
                                    }),
                            )
                            .child(body_text("Don't ask again for this conversation")),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                primary_button("catch-up-send", "Send")
                                    .on_click(cx.listener(|this, _, _, cx| this.catch_up_send(cx))),
                            )
                            .child(
                                secondary_button("catch-up-confirm-cancel", "Cancel").on_click(
                                    cx.listener(|this, _, _, cx| this.catch_up_cancel(cx)),
                                ),
                            ),
                    )
            }
            Panel::Ready(summary) => {
                let view = render_summary(&summary);
                let mut rows = div().flex().flex_col().gap_2();
                for row in view.rows {
                    let text: String = row
                        .into_iter()
                        .map(|fragment| match fragment {
                            MessageFragment::Text(text) => text,
                            _ => String::new(),
                        })
                        .collect();
                    rows = rows.child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(typography::label())
                                    .text_color(rgb(text_secondary()))
                                    .child("•"),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .text_size(typography::label())
                                    .text_color(rgb(text_primary()))
                                    .whitespace_normal()
                                    .child(text),
                            ),
                    );
                }
                let new_since = details
                    .as_ref()
                    .map(|details| self.catch_up_new_since(&conversation, details))
                    .unwrap_or(0);
                body.when_some(details.as_ref().and_then(cap_words), |body, words| {
                    body.child(caption(words))
                })
                .child(rows)
                .child(caption(view.label))
                .when(new_since > 0, |body| {
                    body.child(body_text(format!(
                        "{} since this summary",
                        plural(new_since, "new message", "new messages")
                    )))
                })
                .child(
                    div().flex().child(
                        secondary_button("catch-up-again", "Summarize again")
                            .on_click(cx.listener(|this, _, _, cx| this.catch_up_again(cx))),
                    ),
                )
            }
            Panel::Failed(error) => {
                let preferences = failure_needs_preferences(&error);
                body.child(
                    div()
                        .text_size(typography::label())
                        .text_color(rgb(danger()))
                        .child(self.catch_up_failure_words(&error, &service)),
                )
                .child(div().flex().child(if preferences {
                    secondary_button("catch-up-preferences", "Open Preferences").on_click(
                        cx.listener(|this, _, window, cx| {
                            this.open_settings_window_at(
                                Some(crate::views::preferences::SettingsSection::CatchUp),
                                window,
                                cx,
                            )
                        }),
                    )
                } else {
                    secondary_button("catch-up-retry", "Try again")
                        .on_click(cx.listener(|this, _, _, cx| this.catch_up_try_again(cx)))
                }))
            }
            Panel::OfferSpans => {
                let words = if self
                    .catch_up
                    .controller
                    .chosen_span_was_empty(&conversation)
                {
                    "No messages to summarize in that span. Summarize:"
                } else {
                    "Nothing new since you last read. Summarize:"
                };
                body.child(body_text(words)).child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            secondary_button("catch-up-today", "Today").on_click(cx.listener(
                                |this, _, _, cx| this.catch_up_choose(SpanChoice::Today, cx),
                            )),
                        )
                        .child(
                            secondary_button("catch-up-yesterday", "Yesterday and today").on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.catch_up_choose(SpanChoice::YesterdayAndToday, cx)
                                }),
                            ),
                        )
                        .child(
                            secondary_button("catch-up-last-50", "Last 50 messages").on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.catch_up_choose(SpanChoice::Last50, cx)
                                }),
                            ),
                        ),
                )
            }
        };
        crate::views::right_pane::pane_with_header(
            crate::views::right_pane::pane_header(
                "Catch me up",
                subtitle,
                "catch-up-pane-close",
                cx,
            ),
            div()
                .id("catch-up-pane-scroll")
                .flex_1()
                .min_h(px(0.))
                .overflow_y_scroll()
                .scrollbar_width(px(8.))
                .child(body)
                .into_any_element(),
        )
    }
}

/// The panel state's name for the demo log: never its text.
#[cfg(any(test, feature = "demo-fixtures"))]
fn panel_kind(panel: &Panel) -> &'static str {
    match panel {
        Panel::Hidden => "hidden",
        Panel::Working => "working",
        Panel::Confirm(_) => "confirm",
        Panel::Ready(_) => "ready",
        Panel::Failed(_) => "failed",
        Panel::OfferSpans => "offer-spans",
    }
}

#[cfg(any(test, feature = "demo-fixtures"))]
impl AppWindow {
    /// The demo runs without the backend tick, so this picks up finished
    /// summaries, due resends and key checks on the same 200 ms beat.
    #[cfg(feature = "demo-fixtures")]
    pub(super) fn start_demo_catch_up_loop(&mut self, cx: &mut Context<Self>) {
        cx.spawn(|this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let background = cx.background_executor().clone();
            let mut async_app = cx.clone();
            async move {
                loop {
                    background.timer(Duration::from_millis(200)).await;
                    let alive = this.update(&mut async_app, |this, cx| {
                        let mut changed = this.drain_catch_up();
                        changed |= this.drain_catch_up_detection(cx);
                        if changed {
                            this.refresh(cx);
                        }
                    });
                    if alive.is_err() {
                        break;
                    }
                }
            }
        })
        .detach();
    }

    /// Fixes what the demo shows of Claude Code, so no look overrides it.
    pub(super) fn pin_demo_assistant(&mut self, status: AssistantStatus) {
        self.catch_up.demo_pinned = true;
        self.catch_up.assistant = Some(status);
        self.models
            .settings
            .catch_up
            .set_assistant_ready(status == AssistantStatus::Ready);
    }

    /// Puts a Catch me up scene on screen. The demo's events never arrive in
    /// Keybase's order, so the point is seeded directly (`DemoSeedCatchUp`);
    /// from there the scene runs the real flow (span from the fixtures,
    /// confirm, the fixture summarizer), stopping where the scene is about.
    pub(super) fn show_demo_catch_up(
        &mut self,
        scene: crate::app::demo::DemoScene,
        cx: &mut Context<Self>,
    ) {
        use crate::app::demo::DemoScene;
        use crate::state::state::CatchUpPoint;
        let conversation = self.models.conversation.summary.id.clone();
        // Claude Code is shown ready, with nothing run. With
        // `ZBASE_DEMO_CATCH_UP=live` the real look runs instead and Settings
        // says what it found.
        let live = crate::catch_up::service::demo_uses_real_assistant();
        let point = match scene {
            DemoScene::CatchUpCaughtUp => None,
            DemoScene::CatchUpSpanish => Some(CatchUpPoint {
                message_id: MessageId::new(crate::models::demo::DEMO_SPANISH_POINT),
                approximate: false,
            }),
            _ => Some(CatchUpPoint {
                message_id: MessageId::new("1014"),
                approximate: false,
            }),
        };
        self.dispatch_ui_action(UiAction::DemoSeedCatchUp {
            conversation_id: conversation.clone(),
            point,
        });
        if scene == DemoScene::CatchUpCaughtUp {
            // Caught up means read to the end: no "New messages" line either,
            // as in a live run, where the point follows that line.
            use crate::models::timeline_model::TimelineRow;
            let timeline = &mut self.models.timeline;
            timeline
                .rows
                .retain(|row| !matches!(row, TimelineRow::UnreadDivider(_)));
            timeline.unread_marker = None;
            let rows = timeline.rows.len();
            self.timeline_row_render_cache.invalidate();
            self.sync_timeline_list_state_len(rows);
        }
        self.models.settings.catch_up.set_enabled(true);
        if live {
            self.catch_up_detect();
        } else {
            self.pin_demo_assistant(AssistantStatus::Ready);
        }
        let settings = &mut self.models.settings.catch_up;
        // Skipping the confirm step stands for a choice the person made, so
        // the scene makes it only with Claude Code shown ready: never in a
        // live run, where the first send must ask.
        if settings.assistant_ready
            && matches!(
                scene,
                DemoScene::CatchUp
                    | DemoScene::CatchUpSpanish
                    | DemoScene::CatchUpLoading
                    | DemoScene::CatchUpFailed
                    | DemoScene::CatchUpNotSignedIn
            )
        {
            settings.dont_ask.insert(conversation.0.clone());
        }
        self.catch_up.demo_hold_sends = matches!(
            scene,
            DemoScene::CatchUpLoading | DemoScene::CatchUpFailed | DemoScene::CatchUpNotSignedIn
        );
        self.models.set_right_pane(RightPaneMode::CatchUp);
        let settings = self.models.settings.catch_up.clone();
        let step = self.catch_up.controller.click(&settings, &conversation);
        match (scene, step) {
            // The span is never read, so "Gathering messages…" stays.
            (DemoScene::CatchUpGathering, _) => {}
            (DemoScene::CatchUpFailed, Step::LoadSpan { attempt }) => {
                self.load_catch_up_span(conversation.clone(), attempt);
                // The first failure is resent automatically; the second shows.
                for _ in 0..2 {
                    let step = self.catch_up.controller.finished(
                        &settings,
                        &conversation,
                        attempt,
                        Err(SummarizeError::Unreachable),
                    );
                    self.run_catch_up_step(conversation.clone(), step, true);
                }
            }
            (DemoScene::CatchUpNotSignedIn, Step::LoadSpan { attempt }) => {
                self.load_catch_up_span(conversation.clone(), attempt);
                // Claude Code turns out to be signed out when the run starts.
                let step = self.catch_up.controller.finished(
                    &settings,
                    &conversation,
                    attempt,
                    Err(SummarizeError::NotSignedIn),
                );
                self.run_catch_up_step(conversation.clone(), step, false);
                self.pin_demo_assistant(AssistantStatus::NotSignedIn);
            }
            (_, step) => self.run_catch_up_step(conversation.clone(), step, false),
        }
        tracing::warn!(
            "demo.catch_up.scene_panel={}",
            panel_kind(&self.catch_up.controller.panel(&conversation))
        );
        self.refresh(cx);
    }
}

/// The label the panel draws under a summary, from the service in use.
#[cfg(test)]
pub(crate) fn ready_label(service_name: &str) -> String {
    crate::catch_up::render::summary_label(service_name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn details(covered: usize, total: usize, people: usize, approximate: bool) -> SummaryDetails {
        SummaryDetails {
            count: total.min(covered),
            people,
            since: Some("Dec 5, 4:10 PM".into()),
            covered,
            total_about: total,
            approximate,
            newest_message: Some(1017),
            choice: SpanChoice::SinceLastRead,
        }
    }

    /// The confirm step says how many, from how many, since when, to
    /// which service and through what.
    #[test]
    fn confirm_words_say_what_leaves() {
        assert_eq!(
            confirm_words(&details(42, 42, 5, false), "Claude Code"),
            "Send 42 messages from 5 people (since Dec 5, 4:10 PM) to Claude, through Claude Code on this computer, under your own Claude account, its terms and its privacy settings? Only you see the summary."
        );
        assert_eq!(
            confirm_words(&details(1, 1, 1, true), "Claude Code"),
            "Send about 1 message from 1 person (since Dec 5, 4:10 PM) to Claude, through Claude Code on this computer, under your own Claude account, its terms and its privacy settings? Only you see the summary."
        );
    }

    /// The cap line, only when the span was cut.
    #[test]
    fn cap_words_only_when_cut() {
        assert_eq!(cap_words(&details(42, 42, 5, false)), None);
        assert_eq!(
            cap_words(&details(400, 1230, 9, false)).as_deref(),
            Some("Covers the latest 400 of about 1,230 messages.")
        );
    }

    #[test]
    fn header_subtitle_counts_and_since() {
        assert_eq!(
            catch_up_subtitle(&details(42, 42, 5, false)),
            "42 messages since Dec 5, 4:10 PM"
        );
        assert_eq!(
            catch_up_subtitle(&details(3, 3, 2, true)),
            "about 3 messages since Dec 5, 4:10 PM"
        );
    }

    /// Every failure has words; the install and sign-in failures lead to
    /// Settings, where Look again is.
    #[test]
    fn failures_have_words_and_the_right_way_out() {
        assert_eq!(
            failure_words(&SummarizeError::NotSignedIn, "Claude Code"),
            "Claude Code isn't signed in. Open Terminal, type claude and sign in. If you sign in with a key helper or a cloud provider, Zbase can't use that yet."
        );
        assert_eq!(
            failure_words(&SummarizeError::CouldNotAnswer(404), "Claude Code"),
            "Claude Code could not answer (code 404). Try again."
        );
        assert!(failure_needs_preferences(&SummarizeError::NotInstalled));
        assert!(failure_needs_preferences(&SummarizeError::NotSignedIn));
        assert!(!failure_needs_preferences(&SummarizeError::UsageLimit));
        assert!(!failure_needs_preferences(&SummarizeError::Unreachable));
        assert_eq!(
            ready_label("Claude Code"),
            "Summary by Claude Code. It may be wrong."
        );
    }

    #[test]
    fn thousands_are_grouped() {
        assert_eq!(thousands(7), "7");
        assert_eq!(thousands(1230), "1,230");
        assert_eq!(thousands(1_234_567), "1,234,567");
    }
}

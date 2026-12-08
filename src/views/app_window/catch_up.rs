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
    CatchUpController, LoadedSpan, MESSAGE_CAP, Panel, QaOutcome, SpanError, SpanFacts, SpanPage,
    Step, SummaryDetails,
};
use crate::catch_up::copy::{
    COPIED_SHOWN_FOR, ClipboardSink, CopyButtons, CopyTarget, is_copy_activation_key,
    is_link_activation_key,
};
use crate::catch_up::picker::{self, RangeFields};
use crate::catch_up::question::{Answer, QuestionError, QuestionRequest};
use crate::catch_up::render::{
    LinkOpener, open_further_reading, render_answer, render_summary_with, summary_shows_questions,
};
use crate::catch_up::service::{AssistantStatus, detect_assistant};
use crate::catch_up::settings::catch_up_commands_available;
use crate::catch_up::summarizer::{SummarizeError, Summarizer, Summary, SummaryRequest};
use crate::catch_up::window::{SystemZone, Window as CatchUpWindow};
use crate::catch_up::words::{
    NO_MESSAGES_IN_WINDOW, NOTHING_NEW, cap_words, confirm_words, covered_times_words, current_ms,
    plural, subtitle_words,
};
use crate::domain::message::MessageFragment;
use crate::state::effect::Effect;
use crate::views::input::TextField;
use crate::views::select::{SelectChanged, StyledSelect};
use crate::views::{danger, primary_button, secondary_button, typography};
use gpui_kit::{Entity, SharedString, Subscription, prelude::FluentBuilder};

/// The pause before an automatic resend (spec: "after 2 s").
const RESEND_DELAY: Duration = Duration::from_secs(2);
/// How often a request waiting on an earlier one checks again.
const IN_FLIGHT_WAIT: Duration = Duration::from_secs(1);
/// The window coming forward looks for Claude Code again at most this often.
const DETECT_ON_ACTIVATION_EVERY: Duration = Duration::from_secs(30);

type Finished = (ConversationId, u64, Result<Summary, SummarizeError>);
type Answered = (ConversationId, u64, Result<Answer, QuestionError>);

pub(super) struct CatchUpUi {
    controller: CatchUpController,
    summarizer: Arc<dyn Summarizer>,
    finished_tx: Sender<Finished>,
    finished_rx: Receiver<Finished>,
    /// Answers to questions, from the threads that asked.
    answered_tx: Sender<Answered>,
    answered_rx: Receiver<Answered>,
    /// The question running for each conversation: its attempt and the flag
    /// that ends its run.
    asks: HashMap<ConversationId, (u64, Arc<AtomicBool>)>,
    /// The conversation whose panel was showing at the last tick: a panel
    /// that stops showing forgets its questions and answers.
    panel_showing: Option<ConversationId>,
    /// The question box, made the first time it is drawn.
    question_field: Option<Entity<TextField>>,
    /// Which answer's Copy was pressed last (its position), and when.
    answer_copied: Option<(ConversationId, usize, Instant)>,
    /// Automatic resends waiting out their pause.
    resends: Vec<Resend>,
    /// Whether the point an attempt reads from was approximate.
    approximate: HashMap<u64, bool>,
    /// The confirm step's "Don't ask again for this conversation" check.
    dont_ask_again: bool,
    /// The window menu, made the first time the panel is drawn.
    menu: Option<Entity<StyledSelect>>,
    /// The custom range's date and time fields, made the first time they are
    /// needed, and what listens to them.
    picker: Option<RangePicker>,
    /// The custom range's fields are showing.
    picker_open: bool,
    /// When each Copy button was last pressed, for the brief "Copied".
    copy: CopyButtons,
    /// The conversation whose Copy button was pressed: "Copied" shows only
    /// there, and leaving the conversation clears it.
    copy_conversation: Option<ConversationId>,
    /// The two Copy buttons' focus handles (the summary's, then the TL;DR's),
    /// made the first time the panel is drawn.
    copy_focus: Option<[FocusHandle; 2]>,
    /// The "Further reading" links' focus handles, by answer and link, so each
    /// link is a tab stop and opens with Enter.
    link_focus: std::collections::HashMap<(usize, usize), FocusHandle>,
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
    /// Demo scenes about answers ask this many questions by themselves once
    /// the summary is ready.
    #[cfg(any(test, feature = "demo-fixtures"))]
    demo_questions_left: usize,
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
        let (answered_tx, answered_rx) = mpsc::channel();
        Self {
            controller: CatchUpController::new(summarizer.service_name()),
            summarizer,
            finished_tx,
            finished_rx,
            answered_tx,
            answered_rx,
            asks: HashMap::new(),
            panel_showing: None,
            question_field: None,
            answer_copied: None,
            resends: Vec::new(),
            approximate: HashMap::new(),
            dont_ask_again: false,
            menu: None,
            picker: None,
            picker_open: false,
            copy: CopyButtons::new(),
            copy_conversation: None,
            copy_focus: None,
            link_focus: std::collections::HashMap::new(),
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
            #[cfg(any(test, feature = "demo-fixtures"))]
            demo_questions_left: 0,
        }
    }
}

/// The custom range's four fields: start date, start time, end date and end
/// time.
struct RangePicker {
    fields: [Entity<TextField>; 4],
    _subscriptions: Vec<Subscription>,
}

/// What each of the custom range's four fields holds, in tab order.
const FIELD_ORDER: [picker::Field; 4] = [
    picker::Field::StartDate,
    picker::Field::StartTime,
    picker::Field::EndDate,
    picker::Field::EndTime,
];

/// The window menu's fixed choices, in order; "Custom range…" follows them.
/// "Whole conversation" is offered only while "Ask questions about messages"
/// is on. If it is the window being shown when questions go off, the box
/// falls back to the default window's label (`menu_index` finds no match).
fn menu_choices(questions_on: bool, _shown: CatchUpWindow) -> Vec<CatchUpWindow> {
    CatchUpWindow::menu_windows(questions_on)
}

fn menu_labels(choices: &[CatchUpWindow]) -> Vec<SharedString> {
    let mut labels: Vec<SharedString> =
        choices.iter().map(|window| window.label().into()).collect();
    labels.push(
        CatchUpWindow::Custom {
            start_ms: 0,
            end_ms: 0,
        }
        .label()
        .into(),
    );
    labels
}

fn menu_index(choices: &[CatchUpWindow], window: CatchUpWindow) -> usize {
    match window {
        CatchUpWindow::Custom { .. } => choices.len(),
        fixed => choices
            .iter()
            .position(|choice| *choice == fixed)
            .unwrap_or(0),
    }
}

/// The window's clipboard, for the Copy buttons.
struct WindowClipboard<'a>(&'a mut gpui_kit::App);

impl ClipboardSink for WindowClipboard<'_> {
    fn write_text(&mut self, text: String) {
        self.0.write_to_clipboard(ClipboardItem::new_string(text));
    }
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
    /// Tells the controller, at the moment of a decision, which conversation
    /// is open and whether the Catch me up panel is showing: the gate refuses
    /// to start a run unless both hold.
    fn catch_up_note_presence(&mut self) {
        let open = (self.models.navigation.current.conversation_key().is_some())
            .then(|| self.models.conversation.summary.id.clone());
        let showing = self.models.navigation.right_pane == RightPaneMode::CatchUp;
        self.catch_up.controller.note_presence(open, showing);
        // Whatever the controller just forgot (another conversation's
        // questions) must not keep running.
        self.catch_up_end_stale_questions();
        // A panel that stopped showing (closed, or replaced by another side
        // panel) forgets its questions and answers and ends a question on its
        // way.
        if !showing && let Some(closed) = self.catch_up.panel_showing.take() {
            self.catch_up.controller.panel_closed(&closed);
            self.catch_up_end_stale_questions();
        }
        if showing && self.catch_up.panel_showing.is_none() {
            let here = self.models.conversation.summary.id.clone();
            self.catch_up.panel_showing = Some(here);
        }
    }

    /// Ends every question run the controller no longer wants (the panel
    /// closed, a switch went off, the person left). The run's own flag ends
    /// its process, so its answer never arrives.
    fn catch_up_end_stale_questions(&mut self) {
        let controller = &self.catch_up.controller;
        self.catch_up.asks.retain(|conversation, (attempt, flag)| {
            let wanted = controller.is_asking(conversation, *attempt);
            if !wanted {
                flag.store(true, Ordering::SeqCst);
            }
            wanted
        });
    }

    /// Ends every question run at once.
    fn catch_up_end_all_questions(&mut self) {
        for (_, (_, flag)) in self.catch_up.asks.drain() {
            flag.store(true, Ordering::SeqCst);
        }
    }

    /// The person asks a question: the box's text goes through the gate.
    fn catch_up_ask(&mut self, cx: &mut Context<Self>) {
        self.catch_up_note_presence();
        let Some(field) = self.catch_up.question_field.clone() else {
            return;
        };
        let text = field.read(cx).text();
        let conversation = self.models.conversation.summary.id.clone();
        let step = self.catch_up.controller.ask_question(
            &self.models.settings.catch_up,
            &conversation,
            &text,
        );
        // The text leaves the box once it is on its way, or waiting for the
        // consent that a question after a closed panel needs.
        if matches!(step, Step::Ask { .. })
            || self.catch_up.controller.waiting_question(&conversation)
            || self.catch_up.controller.take_typed_clear()
        {
            field.update(cx, |field, cx| field.set_text(String::new(), cx));
        }
        self.run_catch_up_step(conversation, step, false);
        self.refresh(cx);
    }

    /// A tapped suggested question fills the box; it is never sent by the tap.
    fn catch_up_tap_suggestion(&mut self, index: usize, cx: &mut Context<Self>) {
        let conversation = self.models.conversation.summary.id.clone();
        self.catch_up
            .controller
            .tap_suggestion(&conversation, index);
        self.refresh(cx);
    }

    /// Where a question leaves: on its own thread, handed to the assistant on
    /// this computer, only for the step the gate returned.
    fn send_catch_up_question(
        &mut self,
        conversation: ConversationId,
        attempt: u64,
        request: QuestionRequest,
        search: bool,
    ) {
        let settings = &self.models.settings.catch_up;
        if !settings.assistant_ready || !self.catch_up.controller.is_asking(&conversation, attempt)
        {
            return;
        }
        #[cfg(any(test, feature = "demo-fixtures"))]
        if self.catch_up.demo_hold_sends {
            return;
        }
        let summarizer = Arc::clone(&self.catch_up.summarizer);
        let sender = self.catch_up.answered_tx.clone();
        let flag = Arc::new(AtomicBool::new(false));
        let thread_flag = Arc::clone(&flag);
        let thread_conversation = conversation.clone();
        let spawned = std::thread::Builder::new()
            .name("catch-up-question".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    summarizer.answer_question(&request, search, &thread_flag)
                }))
                .unwrap_or(Err(QuestionError::Other));
                let _ = sender.send((thread_conversation, attempt, result));
            });
        if spawned.is_ok() {
            self.catch_up.asks.insert(conversation, (attempt, flag));
        } else {
            let step = self.catch_up.controller.question_answered(
                &self.models.settings.catch_up,
                &conversation,
                attempt,
                Err(QuestionError::Other),
            );
            self.run_catch_up_step(conversation, step, false);
        }
    }

    /// An answer's Copy button.
    fn catch_up_copy_answer(&mut self, index: usize, cx: &mut Context<Self>) {
        let conversation = self.models.conversation.summary.id.clone();
        let questions = self
            .catch_up
            .controller
            .questions(&self.models.settings.catch_up, &conversation);
        let Some(QaOutcome::Answered(answer)) = questions
            .entries
            .get(index)
            .map(|entry| entry.outcome.clone())
        else {
            return;
        };
        let text = crate::catch_up::copy::answer_copy_text(&render_answer(&answer));
        let mut sink = WindowClipboard(&mut *cx);
        sink.write_text(text);
        self.catch_up.answer_copied = Some((conversation, index, Instant::now()));
        cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let background = cx.background_executor().clone();
            let mut async_app = cx.clone();
            async move {
                background
                    .timer(COPIED_SHOWN_FOR + Duration::from_millis(50))
                    .await;
                let _ = this.update(&mut async_app, |_, cx| cx.notify());
            }
        })
        .detach();
        cx.notify();
    }

    /// A click on a "Further reading" link: the only way an address from an
    /// answer is opened.
    fn catch_up_open_link(&mut self, entry: usize, index: usize, cx: &mut Context<Self>) {
        let conversation = self.models.conversation.summary.id.clone();
        let questions = self
            .catch_up
            .controller
            .questions(&self.models.settings.catch_up, &conversation);
        let Some(QaOutcome::Answered(answer)) = questions
            .entries
            .get(entry)
            .map(|entry| entry.outcome.clone())
        else {
            return;
        };
        struct Opener<'a>(&'a mut gpui_kit::App);
        impl LinkOpener for Opener<'_> {
            fn open(&mut self, url: &str) {
                self.0.open_url(url);
            }
        }
        open_further_reading(&render_answer(&answer), index, &mut Opener(&mut *cx));
    }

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
        self.catch_up_note_presence();
        let conversation = self.models.conversation.summary.id.clone();
        self.catch_up.dont_ask_again = false;
        // Opening the panel afresh: an earlier "nothing found" is forgotten.
        self.catch_up.controller.forget_empty(&conversation);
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
            Step::Ask {
                attempt,
                request,
                search,
            } => self.send_catch_up_question(conversation, attempt, request, search),
        }
    }

    fn load_catch_up_span(&mut self, conversation: ConversationId, attempt: u64) {
        let Some((window, bounds)) = self.catch_up.controller.span_window(&conversation, attempt)
        else {
            return;
        };
        let point = self
            .app_store
            .snapshot()
            .backend
            .catch_up_points
            .get(&conversation)
            .cloned();
        // A re-read of an open question covers exactly the range the question
        // counted: its own read point (not the current one, which may have
        // moved since) up to the newest message it counted.
        let range = self.catch_up.controller.span_range(&conversation, attempt);
        let used_point = range
            .point
            .clone()
            .or_else(|| point.as_ref().map(|point| point.message_id.clone()));
        let (after, at_or_before, since_ms, until_ms) = match window {
            CatchUpWindow::SinceLastRead => match used_point {
                Some(used) => {
                    self.catch_up
                        .controller
                        .note_point(&conversation, attempt, Some(used.clone()));
                    (Some(used), range.at_or_before, None, None)
                }
                // No point: nothing missed, so nothing is read.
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
            _ => (None, None, bounds.since_ms, bounds.until_ms),
        };
        // On a re-read, whether the question's own count was approximate (its
        // stored read point), not the current point's.
        let approximate = range.approximate.unwrap_or(
            window == CatchUpWindow::SinceLastRead && point.is_some_and(|point| point.approximate),
        );
        self.catch_up.approximate.insert(attempt, approximate);
        let events = self.backend_router.apply_effects(&[Effect::Backend(
            BackendCommand::LoadCatchUpSpan {
                conversation_id: conversation,
                request: attempt,
                after,
                at_or_before,
                since_ms,
                until_ms,
                limit: MESSAGE_CAP,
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
                    } => {
                        tracing::debug!(%error, "catch_up.span.command_failed");
                        self.catch_up_span_arrived(
                            conversation_id,
                            request,
                            Err(SpanError::CouldNotLoad),
                        )
                    }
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
        result: Result<SpanPage, SpanError>,
    ) {
        self.catch_up_note_presence();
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
                        older_left_out: page.older_left_out,
                    },
                );
                Ok(LoadedSpan {
                    viewer_username: self.catch_up_viewer(),
                    entries: page.entries,
                    complete: page.complete,
                })
            }
            Err(error) => {
                tracing::debug!(?error, "catch_up.span.failed");
                Err(error)
            }
        };
        let step = self.catch_up.controller.span_loaded(
            &self.models.settings.catch_up,
            &conversation,
            attempt,
            span,
        );
        // A "Don't ask again" tick made on a Send that waited for its re-read
        // is saved now that the run it was for has been dispatched.
        if self
            .catch_up
            .controller
            .take_dont_ask_to_save(&conversation)
        {
            self.models
                .settings
                .catch_up
                .dont_ask
                .insert(conversation.0.clone());
            self.persist_settings();
        }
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
        // With questions on, the summary also asks for suggested questions.
        let suggest = self
            .catch_up
            .controller
            .wants_suggestions(&conversation, attempt);
        let spawned = std::thread::Builder::new()
            .name("catch-up-summary".into())
            .spawn(move || {
                // A panic still answers, so the panel never stays on
                // "Summarizing…" with every later click refused.
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    summarizer.summarize_suggesting(&request, suggest, &cancel)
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
        self.catch_up_end_all_questions();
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
    pub(super) fn drain_catch_up(&mut self, cx: &mut Context<Self>) -> bool {
        self.catch_up_note_presence();
        let mut changed = false;
        // The typed question text goes at once when the panel closes or the
        // conversation changes, not when the panel is next drawn.
        if self.catch_up.controller.take_typed_clear() {
            if let Some(field) = self.catch_up.question_field.clone() {
                field.update(cx, |field, cx| field.set_text(String::new(), cx));
            }
            self.catch_up.link_focus.clear();
            changed = true;
        }
        let open = self.models.conversation.summary.id.clone();
        if self.catch_up.open_conversation.as_ref() != Some(&open)
            && let Some(previous) = self.catch_up.open_conversation.replace(open)
        {
            self.catch_up.controller.left(&previous);
            // "Copied" belongs to the conversation it was pressed in.
            self.catch_up.copy = CopyButtons::new();
            self.catch_up.copy_conversation = None;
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
        while let Ok((conversation, attempt, result)) = self.catch_up.answered_rx.try_recv() {
            if self
                .catch_up
                .asks
                .get(&conversation)
                .is_some_and(|(running, _)| *running == attempt)
            {
                self.catch_up.asks.remove(&conversation);
            }
            let signed_out = matches!(result, Err(QuestionError::NotSignedIn));
            let step = self.catch_up.controller.question_answered(
                &self.models.settings.catch_up,
                &conversation,
                attempt,
                result,
            );
            if signed_out {
                self.models.settings.catch_up.set_assistant_ready(false);
                self.catch_up.assistant = None;
                self.catch_up_stop_work();
                self.catch_up_detect();
            }
            self.run_catch_up_step(conversation, step, false);
            changed = true;
        }
        let asking = self.catch_up.asks.len();
        self.catch_up_end_stale_questions();
        changed |= self.catch_up.asks.len() != asking;
        // Demo scenes about answers ask by themselves once the summary shows.
        #[cfg(any(test, feature = "demo-fixtures"))]
        if self.catch_up.demo_questions_left > 0 {
            const DEMO_QUESTIONS: [&str; 3] = [
                "What is the smoke test and who runs it?",
                "Which icons were added?",
                "When is Priya out?",
            ];
            let conversation = self.models.conversation.summary.id.clone();
            let settings = self.models.settings.catch_up.clone();
            let ready = matches!(
                self.catch_up.controller.panel(&conversation),
                Panel::Ready(_)
            );
            let view = self.catch_up.controller.questions(&settings, &conversation);
            if ready && view.box_enabled {
                self.catch_up.demo_questions_left -= 1;
                let text = DEMO_QUESTIONS[view.asked % DEMO_QUESTIONS.len()];
                let step = self
                    .catch_up
                    .controller
                    .ask_question(&settings, &conversation, text);
                self.run_catch_up_step(conversation, step, false);
                changed = true;
            }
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
        // A question whose switch went off stops now; its answer is dropped.
        self.catch_up_end_stale_questions();
        let settings = &self.models.settings.catch_up;
        // Off or not signed in: the panel is gone. A kept summary stays
        // in memory and shows again if the person opens the panel.
        if (!settings.enabled || !settings.assistant_ready)
            && self.models.navigation.right_pane == RightPaneMode::CatchUp
        {
            self.close_right_pane_state(cx);
        }
    }

    fn catch_up_send(&mut self, cx: &mut Context<Self>) {
        self.catch_up_note_presence();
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
        self.catch_up_note_presence();
        let conversation = self.models.conversation.summary.id.clone();
        self.catch_up.dont_ask_again = false;
        let step = self
            .catch_up
            .controller
            .try_again(&self.models.settings.catch_up, &conversation);
        self.run_catch_up_step(conversation, step, false);
        self.refresh(cx);
    }

    /// A click or a key press on a Copy button: the plain text shown, put on
    /// the clipboard, and a brief "Copied" beside the button. Nothing is
    /// copied any other way, and nothing is written to disk or logged.
    fn catch_up_copy(&mut self, target: CopyTarget, cx: &mut Context<Self>) {
        let conversation = self.models.conversation.summary.id.clone();
        let Panel::Ready(summary) = self.catch_up.controller.panel(&conversation) else {
            return;
        };
        let requested = self
            .catch_up
            .controller
            .suggestions_requested(&conversation);
        let view = render_summary_with(&summary, requested);
        if self.catch_up.copy_conversation.as_ref() != Some(&conversation) {
            self.catch_up.copy = CopyButtons::new();
        }
        let mut sink = WindowClipboard(&mut *cx);
        if !self
            .catch_up
            .copy
            .press(target, &view, &mut sink, Instant::now())
        {
            return;
        }
        self.catch_up.copy_conversation = Some(conversation);
        // Draw again when "Copied" is due to go.
        cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let background = cx.background_executor().clone();
            let mut async_app = cx.clone();
            async move {
                background
                    .timer(COPIED_SHOWN_FOR + Duration::from_millis(50))
                    .await;
                let _ = this.update(&mut async_app, |_, cx| cx.notify());
            }
        })
        .detach();
        cx.notify();
    }

    /// A Copy button with a brief "Copied" beside it. Focusable (a click
    /// focuses it) and pressed by Enter or Space as well as by a click.
    fn catch_up_copy_button(
        &self,
        target: CopyTarget,
        focus: &FocusHandle,
        copied: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = match target {
            CopyTarget::Summary => "catch-up-copy-summary",
            CopyTarget::Tldr => "catch-up-copy-tldr",
        };
        let focused = focus.is_focused(window);
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                secondary_button(id, "Copy")
                    .track_focus(focus)
                    .when(focused, |button| {
                        button.shadow(vec![crate::views::focus_ring()])
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.catch_up_copy(target, cx)))
                    .on_key_down(cx.listener(
                        move |this, event: &gpui_kit::KeyDownEvent, _, cx| {
                            if is_copy_activation_key(event.keystroke.key.as_str()) {
                                this.catch_up_copy(target, cx);
                                cx.stop_propagation();
                            }
                        },
                    )),
            )
            .when(copied, |row| row.child(caption("Copied")))
            .into_any_element()
    }

    fn catch_up_again(&mut self, cx: &mut Context<Self>) {
        self.catch_up_note_presence();
        let conversation = self.models.conversation.summary.id.clone();
        self.catch_up.dont_ask_again = false;
        let step = self.catch_up.controller.summarize_again(
            &self.models.settings.catch_up,
            &conversation,
            current_ms(),
        );
        self.run_catch_up_step(conversation, step, false);
        self.refresh(cx);
    }

    /// A window chosen from the menu, worked out now.
    fn catch_up_choose_window(&mut self, window: CatchUpWindow, cx: &mut Context<Self>) {
        self.catch_up_note_presence();
        let conversation = self.models.conversation.summary.id.clone();
        self.catch_up.dont_ask_again = false;
        self.catch_up.picker_open = false;
        let step = self.catch_up.controller.choose_window(
            &self.models.settings.catch_up,
            &conversation,
            window,
            current_ms(),
        );
        self.run_catch_up_step(conversation, step, false);
        self.refresh(cx);
    }

    /// The window menu was used: a fixed window starts at once, "Custom
    /// range…" opens the start and end fields.
    fn catch_up_menu_chosen(&mut self, event: &SelectChanged, cx: &mut Context<Self>) {
        let conversation = self.models.conversation.summary.id.clone();
        if event.scope != conversation.0 || self.catch_up.controller.busy(&conversation) {
            return;
        }
        let shown = self
            .catch_up
            .controller
            .last_window(&conversation)
            .unwrap_or(CatchUpWindow::SinceLastRead);
        let choices = menu_choices(self.models.settings.catch_up.questions, shown);
        match choices.get(event.index) {
            Some(window) => self.catch_up_choose_window(*window, cx),
            None => self.catch_up_open_picker(cx),
        }
    }

    /// Makes the menu and the custom range's fields the first time they are
    /// drawn.
    fn ensure_catch_up_controls(&mut self, cx: &mut Context<Self>) {
        if self.catch_up.menu.is_none() {
            let labels = menu_labels(&menu_choices(true, CatchUpWindow::SinceLastRead));
            let menu = cx.new(|cx| StyledSelect::new("Time window", labels, cx));
            let subscription = cx.subscribe(&menu, |this, _, event: &SelectChanged, cx| {
                this.catch_up_menu_chosen(event, cx);
            });
            self.subscriptions.push(subscription);
            self.catch_up.menu = Some(menu);
        }
        if self.catch_up.picker.is_none() {
            let labels = [
                "Start date, like 12/6/2026",
                "Start time, like 3:30 PM",
                "End date, like 12/6/2026",
                "End time, like 3:30 PM",
            ];
            let fields = labels
                .map(|label| cx.new(|cx| TextField::new(cx.focus_handle(), label, String::new())));
            // Typing is checked as it happens, so the refusal shows at once.
            let subscriptions = fields
                .iter()
                .map(|field| cx.observe(field, |_, _, cx| cx.notify()))
                .collect();
            self.catch_up.picker = Some(RangePicker {
                fields,
                _subscriptions: subscriptions,
            });
        }
    }

    /// The custom range this conversation's panel last used (a summary, a
    /// failure or an empty answer for it), as a start and an end.
    fn catch_up_custom_in_use(&self, conversation: &ConversationId) -> Option<(i64, i64)> {
        let controller = &self.catch_up.controller;
        match controller
            .empty_window(conversation)
            .or_else(|| controller.last_window(conversation))
        {
            Some(CatchUpWindow::Custom { start_ms, end_ms }) => Some((start_ms, end_ms)),
            _ => None,
        }
    }

    /// Opens the custom range on the range last used in this conversation, or
    /// on the last 24 hours when there is none.
    fn catch_up_open_picker(&mut self, cx: &mut Context<Self>) {
        self.ensure_catch_up_controls(cx);
        let conversation = self.models.conversation.summary.id.clone();
        let defaults = match self.catch_up_custom_in_use(&conversation) {
            Some((start_ms, end_ms)) => picker::fields_for(start_ms, end_ms),
            None => picker::default_fields(current_ms()),
        };
        if let Some(range) = &self.catch_up.picker {
            let texts = [
                defaults.start_date,
                defaults.start_time,
                defaults.end_date,
                defaults.end_time,
            ];
            for (field, text) in range.fields.iter().zip(texts) {
                field.update(cx, |field, cx| field.set_text(text, cx));
            }
        }
        self.catch_up.picker_open = true;
        self.refresh(cx);
    }

    fn catch_up_close_picker(&mut self, cx: &mut Context<Self>) {
        self.catch_up.picker_open = false;
        self.refresh(cx);
    }

    /// What the custom range's four fields say right now.
    fn catch_up_range_fields(&self, cx: &App) -> Option<RangeFields> {
        let range = self.catch_up.picker.as_ref()?;
        let [start_date, start_time, end_date, end_time] =
            range.fields.each_ref().map(|field| field.read(cx).text());
        Some(RangeFields {
            start_date,
            start_time,
            end_date,
            end_time,
        })
    }

    /// Summarize on the custom range: the window is worked out from what is
    /// typed, at this moment. A range that cannot be used is never started.
    fn catch_up_apply_custom(&mut self, cx: &mut Context<Self>) {
        let Some(fields) = self.catch_up_range_fields(cx) else {
            return;
        };
        match picker::apply_range(&fields, current_ms(), &SystemZone) {
            // A start that has not happened yet also starts: nothing is read,
            // and the panel says there are no messages in the window.
            Ok(window) => self.catch_up_choose_window(window, cx),
            // Refused at this moment: the picker is drawn again so the
            // refusal shows under the fields, never nothing.
            Err(_) => self.refresh(cx),
        }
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

    /// The window menu: the choices in a list, or, while a summary is being
    /// gathered, asked about or made, the same box that cannot be used.
    fn render_catch_up_menu(
        &mut self,
        conversation: &ConversationId,
        shown: CatchUpWindow,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.ensure_catch_up_controls(cx);
        let choices = menu_choices(self.models.settings.catch_up.questions, shown);
        let labels = menu_labels(&choices);
        let index = menu_index(&choices, shown);
        if self.catch_up.controller.busy(conversation) {
            return div()
                .id("catch-up-window-menu-disabled")
                .w_full()
                .min_h(typography::font_px(34.))
                .px_3()
                .py_1()
                .flex()
                .items_center()
                .gap_2()
                .rounded_md()
                .border_1()
                .border_color(rgb(crate::views::field_border()))
                .bg(rgb(crate::views::field_bg()))
                .opacity(0.55)
                .text_size(typography::body())
                .text_color(rgb(text_secondary()))
                .child(div().flex_1().min_w(px(0.)).child(labels[index].clone()))
                .child(crate::views::icon_asset(
                    "assets/icons/chevron-down.svg",
                    14.,
                    text_secondary(),
                ))
                .into_any_element();
        }
        let Some(menu) = self.catch_up.menu.clone() else {
            return div().into_any_element();
        };
        menu.update(cx, |menu, cx| {
            menu.set_options(labels);
            menu.set_value(&conversation.0, index, crate::views::current_theme(), cx)
        });
        menu.into_any_element()
    }

    /// The custom range: a start and an end, each a date and a time, checked
    /// as they are typed. The refusal always shows under the fields while the
    /// range is refused. Summarize is off while the range cannot be used (an
    /// unreadable text, an end not after the start); a start that has not
    /// happened yet is refused in words but Summarize stays on. A click that
    /// finds the range refused at that moment (the clock moved since the last
    /// draw) draws the picker again so the refusal shows, never nothing.
    fn render_catch_up_picker(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let fields = self.catch_up_range_fields(cx)?;
        let range = self.catch_up.picker.as_ref()?;
        let [start_date, start_time, end_date, end_time] = range.fields.clone();
        let keyed = range.fields.clone();
        let refusal = picker::parse_range(&fields, current_ms(), &SystemZone).err();
        let blocked = refusal.is_some_and(|error| error.blocks_summarize());
        let active = window.is_window_active();
        let shell = |id: &'static str, field: Entity<TextField>| {
            let focused = active && field.focus_handle(cx).is_focused(window);
            let target = field.clone();
            div()
                .id(id)
                .flex_1()
                .min_w(px(0.))
                .min_h(typography::font_px(32.))
                .px(px(10.))
                .flex()
                .items_center()
                .rounded(px(8.))
                .border_1()
                .border_color(rgb(if focused {
                    crate::views::accent()
                } else {
                    crate::views::field_border()
                }))
                .when(focused, |field| {
                    field.shadow(vec![crate::views::focus_ring()])
                })
                .bg(rgb(crate::views::field_bg()))
                .cursor(CursorStyle::IBeam)
                .text_size(typography::label())
                .text_color(rgb(text_primary()))
                .on_click(move |_, window, cx| {
                    window.focus(&Focusable::focus_handle(&target, cx), cx)
                })
                .child(field)
        };
        let pair = |first: gpui_kit::Stateful<gpui_kit::Div>,
                    second: gpui_kit::Stateful<gpui_kit::Div>| {
            div().flex().gap_2().child(first).child(second)
        };
        let summarize = if blocked {
            div()
                .id("catch-up-custom-summarize-off")
                .min_h(typography::font_px(28.))
                .px(px(12.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .bg(rgb(crate::views::accent_strong()))
                .opacity(0.4)
                .text_size(typography::label())
                .text_color(rgb(0xffffff))
                .child("Summarize")
                .into_any_element()
        } else {
            primary_button("catch-up-custom-summarize", "Summarize")
                .on_click(cx.listener(|this, _, _, cx| this.catch_up_apply_custom(cx)))
                .into_any_element()
        };
        Some(
            div()
                .id("catch-up-custom-range")
                .flex()
                .flex_col()
                .gap_2()
                .on_key_down(cx.listener(
                    move |this, event: &gpui_kit::KeyDownEvent, window, cx| {
                        let focused = keyed
                            .iter()
                            .position(|field| field.focus_handle(cx).is_focused(window));
                        match event.keystroke.key.as_str() {
                            "enter" => this.catch_up_apply_custom(cx),
                            "escape" => this.catch_up_close_picker(cx),
                            // Up and Down step the focused field: a day for
                            // a date, a minute for a time.
                            key @ ("up" | "down") => {
                                if let Some(index) = focused {
                                    let [start_date, start_time, end_date, end_time] =
                                        keyed.each_ref().map(|field| field.read(cx).text());
                                    let typed = RangeFields {
                                        start_date,
                                        start_time,
                                        end_date,
                                        end_time,
                                    };
                                    // A time stepped across midnight moves
                                    // its date too.
                                    let stepped =
                                        picker::step_range(&typed, FIELD_ORDER[index], key == "up");
                                    let texts = [
                                        stepped.start_date,
                                        stepped.start_time,
                                        stepped.end_date,
                                        stepped.end_time,
                                    ];
                                    for (field, text) in keyed.iter().zip(texts) {
                                        field.update(cx, |field, cx| {
                                            if field.text() != text {
                                                field.set_text(text, cx);
                                            }
                                        });
                                    }
                                    cx.stop_propagation();
                                    cx.notify();
                                }
                            }
                            // Tab goes through the four fields in order, and
                            // out of them from the last (Shift+Tab, the first).
                            "tab" => {
                                let next = focused.and_then(|index| {
                                    if event.keystroke.modifiers.shift {
                                        index.checked_sub(1)
                                    } else {
                                        (index + 1 < keyed.len()).then_some(index + 1)
                                    }
                                });
                                if let Some(next) = next {
                                    window.focus(&keyed[next].focus_handle(cx), cx);
                                    cx.stop_propagation();
                                }
                            }
                            _ => {}
                        }
                    },
                ))
                .child(caption("Start"))
                .child(pair(
                    shell("catch-up-start-date", start_date),
                    shell("catch-up-start-time", start_time),
                ))
                .child(caption("End"))
                .child(pair(
                    shell("catch-up-end-date", end_date),
                    shell("catch-up-end-time", end_time),
                ))
                .when_some(refusal, |picker, error| {
                    picker.child(
                        div()
                            .id("catch-up-custom-refusal")
                            .text_size(typography::label())
                            .text_color(rgb(danger()))
                            .child(error.words()),
                    )
                })
                .child(
                    div().flex().gap_2().child(summarize).child(
                        secondary_button("catch-up-custom-cancel", "Cancel")
                            .on_click(cx.listener(|this, _, _, cx| this.catch_up_close_picker(cx))),
                    ),
                )
                .into_any_element(),
        )
    }

    /// Makes the question box the first time it is drawn.
    fn ensure_question_field(&mut self, cx: &mut Context<Self>) -> Entity<TextField> {
        if let Some(field) = &self.catch_up.question_field {
            return field.clone();
        }
        let field = cx
            .new(|cx| TextField::new(cx.focus_handle(), "Ask about these messages", String::new()));
        let subscription = cx.observe(&field, |_, _, cx| cx.notify());
        self.subscriptions.push(subscription);
        self.catch_up.question_field = Some(field.clone());
        field
    }

    /// Suggested questions while none is asked, each question with its answer,
    /// the box at the foot with its count, and the line about closing.
    fn render_catch_up_questions(
        &mut self,
        conversation: &ConversationId,
        service: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let view = self
            .catch_up
            .controller
            .questions(&self.models.settings.catch_up, conversation);
        if !view.box_shown {
            return view.settings_hint.map(|hint| {
                div()
                    .id("catch-up-questions-hint")
                    .child(caption(hint))
                    .into_any_element()
            });
        }
        let field = self.ensure_question_field(cx);
        if self.catch_up.controller.take_typed_clear() {
            field.update(cx, |field, cx| field.set_text(String::new(), cx));
        }
        if let Some(draft) = self.catch_up.controller.take_draft(conversation) {
            field.update(cx, |field, cx| field.set_text(draft, cx));
        }
        let now = Instant::now();
        let mut column = div()
            .id("catch-up-questions")
            .flex()
            .flex_col()
            .gap_3()
            .pt_2()
            .border_t_1()
            .border_color(crate::views::shell_border());
        if !view.suggestions.is_empty() {
            let mut chips = div().flex().flex_col().gap_1();
            for (index, suggestion) in view.suggestions.iter().enumerate() {
                chips = chips.child(
                    secondary_button(
                        SharedString::from(format!("catch-up-suggestion-{index}")),
                        suggestion.clone(),
                    )
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.catch_up_tap_suggestion(index, cx)),
                    ),
                );
            }
            column = column
                .child(caption("Questions you could ask"))
                .child(chips);
        }
        for (index, entry) in view.entries.iter().enumerate() {
            let mut block = div()
                .id(SharedString::from(format!("catch-up-qa-{index}")))
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_size(typography::label())
                        .text_color(rgb(text_primary()))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .whitespace_normal()
                        .child(entry.question.clone()),
                )
                .child(caption(entry.about.clone()));
            block = match &entry.outcome {
                QaOutcome::Waiting => block.child(body_text(format!("Asking {service}…"))),
                QaOutcome::Failed(error) => block.child(
                    div()
                        .text_size(typography::label())
                        .text_color(rgb(danger()))
                        .child(error.words(service)),
                ),
                QaOutcome::Answered(answer) => {
                    let answer_view = render_answer(answer);
                    let mut rows = div().flex().flex_col().gap_1();
                    for row in &answer_view.rows {
                        let text: String = row
                            .iter()
                            .map(|fragment| match fragment {
                                MessageFragment::Text(text) => text.as_str(),
                                _ => "",
                            })
                            .collect();
                        rows = rows.child(
                            div()
                                .text_size(typography::label())
                                .text_color(rgb(text_primary()))
                                .whitespace_normal()
                                .child(text),
                        );
                    }
                    let mut block = block.child(rows);
                    if !answer_view.further_reading.is_empty() {
                        let mut links = div().flex().flex_col().gap_1();
                        for (link_index, link) in answer_view.further_reading.iter().enumerate() {
                            let link_focus = self
                                .catch_up
                                .link_focus
                                .entry((index, link_index))
                                .or_insert_with(|| cx.focus_handle().tab_stop(true))
                                .clone();
                            let link_focused = link_focus.is_focused(window);
                            links = links.child(
                                div()
                                    .id(SharedString::from(format!(
                                        "catch-up-link-{index}-{link_index}"
                                    )))
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .cursor(CursorStyle::PointingHand)
                                    .track_focus(&link_focus)
                                    .when(link_focused, |row| {
                                        row.shadow(vec![crate::views::focus_ring()])
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.catch_up_open_link(index, link_index, cx)
                                    }))
                                    .on_key_down(cx.listener(
                                        move |this, event: &gpui_kit::KeyDownEvent, _, cx| {
                                            if is_link_activation_key(event.keystroke.key.as_str())
                                            {
                                                this.catch_up_open_link(index, link_index, cx);
                                                cx.stop_propagation();
                                            }
                                        },
                                    ))
                                    .child(
                                        div()
                                            .text_size(typography::label())
                                            .text_color(rgb(crate::views::accent()))
                                            .child(link.title.clone()),
                                    )
                                    .child(caption(link.domain.clone())),
                            );
                        }
                        block = block.child(caption("Further reading")).child(links);
                    }
                    if !answer_view.searched_for.is_empty() {
                        let mut strip = div()
                            .id(SharedString::from(format!("catch-up-searched-{index}")))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .p_2()
                            .rounded_md()
                            .bg(rgb(crate::views::warning_banner_bg()))
                            .child(
                                div()
                                    .text_size(typography::caption())
                                    .text_color(rgb(crate::views::warning_banner_fg()))
                                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                                    .child("Searched for"),
                            );
                        for line in &answer_view.searched_for {
                            strip = strip.child(
                                div()
                                    .text_size(typography::label())
                                    .text_color(rgb(crate::views::warning_banner_fg()))
                                    .whitespace_normal()
                                    .child(match &line.note {
                                        Some(note) => format!("{} ({note})", line.query),
                                        None => line.query.clone(),
                                    }),
                            );
                        }
                        block = block.child(strip);
                    } else if let Some(words) = &answer_view.no_search_words {
                        block = block.child(caption(words.clone()));
                    }
                    let copied = self.catch_up.answer_copied.as_ref().is_some_and(
                        |(conversation_copied, copied_index, at)| {
                            conversation_copied == conversation
                                && *copied_index == index
                                && now
                                    .checked_duration_since(*at)
                                    .is_some_and(|since| since < COPIED_SHOWN_FOR)
                        },
                    );
                    block.child(caption(answer_view.label.clone())).child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                secondary_button(
                                    SharedString::from(format!("catch-up-copy-answer-{index}")),
                                    "Copy",
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| this.catch_up_copy_answer(index, cx),
                                )),
                            )
                            .when(copied, |row| row.child(caption("Copied"))),
                    )
                }
            };
            column = column.child(block);
        }
        let active = window.is_window_active();
        let focused = active && field.focus_handle(cx).is_focused(window);
        let target = field.clone();
        let enabled = view.box_enabled;
        let input = div()
            .id("catch-up-question-box")
            .flex_1()
            .min_w(px(0.))
            .min_h(typography::font_px(32.))
            .px(px(10.))
            .flex()
            .items_center()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(if focused {
                crate::views::accent()
            } else {
                crate::views::field_border()
            }))
            .when(focused, |input| {
                input.shadow(vec![crate::views::focus_ring()])
            })
            .bg(rgb(crate::views::field_bg()))
            .cursor(CursorStyle::IBeam)
            .text_size(typography::label())
            .text_color(rgb(text_primary()))
            .when(!enabled, |input| input.opacity(0.55))
            .on_click(move |_, window, cx| window.focus(&Focusable::focus_handle(&target, cx), cx))
            .child(field);
        let ask = if enabled {
            primary_button("catch-up-ask", "Ask")
                .on_click(cx.listener(|this, _, _, cx| this.catch_up_ask(cx)))
                .into_any_element()
        } else {
            div()
                .id("catch-up-ask-off")
                .min_h(typography::font_px(28.))
                .px(px(12.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .bg(rgb(crate::views::accent_strong()))
                .opacity(0.4)
                .text_size(typography::label())
                .text_color(rgb(0xffffff))
                .child("Ask")
                .into_any_element()
        };
        column = match view.limit_words {
            Some(words) => column
                .child(body_text(words))
                .child(caption(view.count_words.clone())),
            None => column.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .on_key_down(cx.listener(|this, event: &gpui_kit::KeyDownEvent, _, cx| {
                        if event.keystroke.key.as_str() == "enter" {
                            this.catch_up_ask(cx);
                            cx.stop_propagation();
                        }
                    }))
                    .child(div().flex().items_center().gap_2().child(input).child(ask))
                    .child(caption(view.count_words.clone())),
            ),
        };
        Some(
            column
                .child(caption(view.footnote.clone()))
                .into_any_element(),
        )
    }

    pub(in crate::views::app_window) fn render_catch_up_panel(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let conversation = self.models.conversation.summary.id.clone();
        let service = self.catch_up.controller.service_name().to_string();
        let details = self.catch_up.controller.details(&conversation).cloned();
        let panel = self.catch_up.controller.panel(&conversation);
        let subtitle = match (&panel, &details) {
            (Panel::Confirm(_) | Panel::Ready(_) | Panel::Working, Some(details)) => {
                Some(subtitle_words(details))
            }
            _ => None,
        };
        // The window the menu shows: the one the panel is about, else the
        // one last chosen, else the read point.
        let shown = match &panel {
            Panel::Hidden => CatchUpWindow::SinceLastRead,
            _ => details
                .as_ref()
                .map(|details| details.window)
                .or_else(|| self.catch_up.controller.empty_window(&conversation))
                .or_else(|| self.catch_up.controller.last_window(&conversation))
                .unwrap_or(CatchUpWindow::SinceLastRead),
        };
        let menu = self.render_catch_up_menu(&conversation, shown, cx);
        let picker = if self.catch_up.picker_open && !self.catch_up.controller.busy(&conversation) {
            self.render_catch_up_picker(window, cx)
        } else {
            None
        };
        let mut body = div()
            .flex()
            .flex_col()
            .gap_3()
            .px_4()
            .pt_3()
            .pb_4()
            .child(menu)
            .when_some(picker, |body, picker| body.child(picker));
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
                let Some(details) = details.clone() else {
                    return div().into_any_element();
                };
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
                let requested = self
                    .catch_up
                    .controller
                    .suggestions_requested(&conversation);
                let view = render_summary_with(&summary, requested);
                let copied_here = self.catch_up.copy_conversation.as_ref() == Some(&conversation);
                let copy_focus = self
                    .catch_up
                    .copy_focus
                    .get_or_insert_with(|| {
                        [
                            cx.focus_handle().tab_stop(true),
                            cx.focus_handle().tab_stop(true),
                        ]
                    })
                    .clone();
                let now = Instant::now();
                let summary_copy = self.catch_up_copy_button(
                    CopyTarget::Summary,
                    &copy_focus[0],
                    copied_here && self.catch_up.copy.shows_copied(CopyTarget::Summary, now),
                    window,
                    cx,
                );
                // The TL;DR sits in a tinted box above the bullets: a small
                // muted label on its own line, the sentence below, and a Copy
                // button under the box.
                let tldr_box = view.tldr.clone().map(|tldr| {
                    let copy = self.catch_up_copy_button(
                        CopyTarget::Tldr,
                        &copy_focus[1],
                        copied_here && self.catch_up.copy.shows_copied(CopyTarget::Tldr, now),
                        window,
                        cx,
                    );
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .id("catch-up-tldr")
                                .flex()
                                .flex_col()
                                .gap_1()
                                .p_3()
                                .rounded_md()
                                .bg(crate::views::subtle_surface())
                                .child(
                                    div()
                                        .text_size(typography::caption())
                                        .text_color(rgb(text_secondary()))
                                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                                        .child("TL;DR"),
                                )
                                .child(
                                    div()
                                        .text_size(typography::label())
                                        .text_color(rgb(text_primary()))
                                        .whitespace_normal()
                                        .child(tldr),
                                ),
                        )
                        .child(copy)
                });
                let shows_questions = summary_shows_questions(&view);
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
                let questions = if shows_questions {
                    self.render_catch_up_questions(&conversation, &service, window, cx)
                } else {
                    None
                };
                body.when_some(
                    details.as_ref().and_then(covered_times_words),
                    |body, words| body.child(caption(words)),
                )
                .when_some(details.as_ref().and_then(cap_words), |body, words| {
                    body.child(caption(words))
                })
                .when_some(tldr_box, |body, tldr_box| body.child(tldr_box))
                .when_some(view.empty_state.clone(), |body, words| {
                    body.child(body_text(words))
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
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        // Nothing of Claude's is shown in the empty state, so
                        // there is nothing to copy.
                        .when(view.empty_state.is_none(), |row| row.child(summary_copy))
                        .child(
                            secondary_button("catch-up-again", "Summarize again")
                                .on_click(cx.listener(|this, _, _, cx| this.catch_up_again(cx))),
                        )
                        .when(matches!(shown, CatchUpWindow::Custom { .. }), |row| {
                            row.child(
                                secondary_button("catch-up-change-range", "Change range").on_click(
                                    cx.listener(|this, _, _, cx| this.catch_up_open_picker(cx)),
                                ),
                            )
                        }),
                )
                .when_some(questions, |body, questions| body.child(questions))
            }
            Panel::Failed(error) => {
                let preferences = failure_needs_preferences(&error);
                let too_far_back = matches!(error, SummarizeError::CouldNotReadThatFarBack);
                let custom_shown = matches!(shown, CatchUpWindow::Custom { .. });
                body.child(
                    div()
                        .text_size(typography::label())
                        .text_color(rgb(danger()))
                        .child(self.catch_up_failure_words(&error, &service)),
                )
                .child(
                    div()
                        .flex()
                        .when(preferences, |row| {
                            row.child(
                                secondary_button("catch-up-preferences", "Open Preferences")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_settings_window_at(
                                            Some(
                                                crate::views::preferences::SettingsSection::CatchUp,
                                            ),
                                            window,
                                            cx,
                                        )
                                    })),
                            )
                        })
                        // A range too far back is not fixed by trying again:
                        // a custom range is changed, and any other window is
                        // changed from the menu.
                        .when(!preferences && !too_far_back, |row| {
                            row.child(secondary_button("catch-up-retry", "Try again").on_click(
                                cx.listener(|this, _, _, cx| this.catch_up_try_again(cx)),
                            ))
                        })
                        .when(too_far_back && custom_shown, |row| {
                            row.child(
                                secondary_button("catch-up-change-range", "Change range…")
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.catch_up_open_picker(cx)),
                                    ),
                            )
                        }),
                )
            }
            Panel::Empty => {
                let empty_window = self.catch_up.controller.empty_window(&conversation);
                let words = match empty_window {
                    Some(CatchUpWindow::SinceLastRead) | None => NOTHING_NEW,
                    Some(_) => NO_MESSAGES_IN_WINDOW,
                };
                // The menu does not act when the choice already showing is
                // chosen again, so Summarize looks again at that window (a
                // custom range is worked out afresh from what was typed).
                let again = empty_window.unwrap_or(CatchUpWindow::SinceLastRead);
                let custom = matches!(again, CatchUpWindow::Custom { .. });
                body.child(body_text(words)).child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            primary_button("catch-up-empty-summarize", "Summarize").on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.catch_up_choose_window(again, cx)
                                }),
                            ),
                        )
                        .when(custom, |row| {
                            row.child(
                                secondary_button("catch-up-change-range", "Change range…")
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.catch_up_open_picker(cx)),
                                    ),
                            )
                        }),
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
        Panel::Empty => "empty",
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
                        let mut changed = this.drain_catch_up(cx);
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

    /// The window menu, for the scene that shows it open.
    pub(super) fn catch_up_demo_menu(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<Entity<StyledSelect>> {
        self.ensure_catch_up_controls(cx);
        let menu = self.catch_up.menu.clone()?;
        let conversation = self.models.conversation.summary.id.clone();
        menu.update(cx, |menu, cx| {
            menu.set_value(&conversation.0, 0, crate::views::current_theme(), cx)
        });
        Some(menu)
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
        let (questions, search) = scene.question_switches();
        self.models.settings.catch_up.set_questions(questions);
        self.models.settings.catch_up.set_web_search(search);
        self.catch_up.demo_questions_left = scene.questions_to_ask();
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
                    | DemoScene::CatchUpWindowHour
                    | DemoScene::CatchUpWindowNight
                    | DemoScene::CatchUpWindowDay
                    | DemoScene::CatchUpWindowCustom
                    | DemoScene::CatchUpOverCap
                    | DemoScene::CatchUpTldr
                    | DemoScene::CatchUpLongAnswer
                    | DemoScene::CatchUpPaneWide
                    | DemoScene::CatchUpPaneNarrow
                    | DemoScene::CatchUpEdgeFocused
                    | DemoScene::CatchUpSuggestions
                    | DemoScene::CatchUpAnswerSearch
                    | DemoScene::CatchUpAnswerNoSearch
                    | DemoScene::CatchUpQuestionLimit
                    | DemoScene::CatchUpQuestionsOff
            )
        {
            settings.dont_ask.insert(conversation.0.clone());
        }
        self.catch_up.demo_hold_sends = matches!(
            scene,
            DemoScene::CatchUpLoading | DemoScene::CatchUpFailed | DemoScene::CatchUpNotSignedIn
        );
        self.models.set_right_pane(RightPaneMode::CatchUp);
        // As a person's own click does: the window reports the panel showing
        // this conversation before anything is decided. Without it the gate
        // fails closed and every scene stops at the confirm step.
        self.catch_up_note_presence();
        let settings = self.models.settings.catch_up.clone();
        let now = current_ms();
        let hour = 60 * 60 * 1000;
        // The window a scene is about: chosen the way the menu chooses it.
        let window = match scene {
            DemoScene::CatchUpWindowHour => Some(CatchUpWindow::LastHour),
            DemoScene::CatchUpWindowNight => Some(CatchUpWindow::SinceLastNight),
            DemoScene::CatchUpWindowDay | DemoScene::CatchUpOverCap => {
                Some(CatchUpWindow::Last24Hours)
            }
            DemoScene::CatchUpWindowCustom => Some(CatchUpWindow::Custom {
                start_ms: now - 6 * hour,
                end_ms: now - hour,
            }),
            _ => None,
        };
        let step = match window {
            Some(window) => {
                self.catch_up
                    .controller
                    .choose_window(&settings, &conversation, window, now)
            }
            None if matches!(
                scene,
                DemoScene::CatchUpMenu | DemoScene::CatchUpPicker | DemoScene::CatchUpPickerRefused
            ) =>
            {
                Step::Nothing
            }
            None => self.catch_up.controller.click(&settings, &conversation),
        };
        if matches!(
            scene,
            DemoScene::CatchUpMenu | DemoScene::CatchUpPicker | DemoScene::CatchUpPickerRefused
        ) {
            self.ensure_catch_up_controls(cx);
        }
        if matches!(
            scene,
            DemoScene::CatchUpPicker | DemoScene::CatchUpPickerRefused
        ) {
            self.catch_up_open_picker(cx);
        }
        if scene == DemoScene::CatchUpPickerRefused
            && let Some(range) = &self.catch_up.picker
        {
            // The end typed on the start's own date, before the start.
            let start_date = range.fields[0].read(cx).text();
            range.fields[2].update(cx, |field, cx| field.set_text(start_date, cx));
            range.fields[1].update(cx, |field, cx| field.set_text("3:00 PM", cx));
            range.fields[3].update(cx, |field, cx| field.set_text("9:00 AM", cx));
        }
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
        assert_eq!(
            failure_words(&SummarizeError::CouldNotReadThatFarBack, "Claude Code"),
            "Couldn't read that far back in this conversation. Choose a more recent range."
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

    /// The menu lists the four windows and then the custom range, and
    /// every window finds its own place in it.
    #[test]
    fn the_menu_lists_every_window_in_order() {
        let choices = menu_choices(true, CatchUpWindow::SinceLastRead);
        let labels: Vec<String> = menu_labels(&choices)
            .iter()
            .map(|label| label.to_string())
            .collect();
        assert_eq!(
            labels,
            [
                "Since your last read",
                "Last hour",
                "Since last night",
                "Last 24 hours",
                "Whole conversation",
                "Custom range…"
            ]
        );
        for (index, window) in choices.iter().enumerate() {
            assert_eq!(menu_index(&choices, *window), index);
        }
        assert_eq!(
            menu_index(
                &choices,
                CatchUpWindow::Custom {
                    start_ms: 1,
                    end_ms: 2
                }
            ),
            choices.len()
        );
        // With questions off the whole conversation is not offered.
        let without = menu_choices(false, CatchUpWindow::SinceLastRead);
        assert!(!without.contains(&CatchUpWindow::WholeConversation));
    }

    #[test]
    fn fix2b_8_the_menu_falls_back_to_the_default_window_when_questions_go_off() {
        // Whole conversation is the shown window, then questions are turned
        // off: the list no longer holds it, and the box names the default
        // window instead of a choice that is not in its list.
        let choices = menu_choices(false, CatchUpWindow::WholeConversation);
        assert!(!choices.contains(&CatchUpWindow::WholeConversation));
        let labels = menu_labels(&choices);
        let index = menu_index(&choices, CatchUpWindow::WholeConversation);
        assert_eq!(index, 0);
        assert_eq!(labels[index], CatchUpWindow::SinceLastRead.label());
        assert!(!labels.iter().any(|label| label == "Whole conversation"));
    }
}

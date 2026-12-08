//! The state of Catch me up for each conversation, as a plain state machine
//! with no I/O: the window feeds it clicks, loaded spans and finished
//! summaries, and it answers with the one next step the window may take.
//! `Step::Dispatch` is the only step after which anything may be handed to the
//! assistant (and so leave the computer); every other guard (feature off,
//! Claude Code not signed in, a second click, a stale result) ends in
//! `Step::Nothing`.
use std::collections::{HashMap, HashSet};

use chrono::{Local, TimeZone};

use crate::domain::ids::{ConversationId, MessageId};
use crate::domain::message::{MessageRecord, MessageSendState};
use crate::domain::message_preview::message_text;

use super::question::{Answer, EarlierExchange, QUESTION_LIMIT, QuestionError, QuestionRequest};
use super::render::suggested_questions;
use super::settings::{CatchUpSettings, questions_allowed, search_allowed};
use super::summarizer::{SummarizeError, Summary, SummaryRequest, TranscriptEntry};
use super::window::{Bounds, SystemZone, Window, WindowError, resolve};

/// The line under the question box.
pub const QUESTIONS_FOOTNOTE: &str = "Questions and answers disappear when you close the panel.";
/// The box's words when the limit is reached.
pub const QUESTION_LIMIT_WORDS: &str = "10 questions reached. Close the panel to start over.";
/// Shown in place of the box while questions are off.
pub const QUESTIONS_SETTINGS_HINT: &str =
    "Turn on \"Ask questions about messages\" in Settings to ask about these messages.";

/// The newest messages one summary carries.
pub const MESSAGE_CAP: usize = 1_000;
/// About this many characters of text, whichever cap comes first.
pub const CHARACTER_CAP: usize = 250_000;

/// The messages read from Keybase for one summary, oldest first. `Debug`
/// prints counts only.
#[derive(Clone)]
pub struct LoadedSpan {
    pub viewer_username: String,
    pub entries: Vec<SpanEntry>,
    /// False when any page could not be read; such a span is never sent.
    pub complete: bool,
}

impl std::fmt::Debug for LoadedSpan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoadedSpan")
            .field("entries", &self.entries.len())
            .field("complete", &self.complete)
            .finish()
    }
}

/// `Debug` prints the message number only, never its text.
#[derive(Clone)]
pub struct SpanEntry {
    pub record: MessageRecord,
    pub author_username: String,
    /// Keybase's `isEphemeral`: left out of every summary.
    pub exploding: bool,
}

impl std::fmt::Debug for SpanEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpanEntry")
            .field("id", &self.record.id.0)
            .finish_non_exhaustive()
    }
}

/// What a backend read for one span, newest first as read; the window turns it
/// into a `LoadedSpan`. `Debug` prints counts only.
#[derive(Clone, Default)]
pub struct SpanPage {
    pub entries: Vec<SpanEntry>,
    /// False when any call failed; such a span is never sent.
    pub complete: bool,
    /// The gap's size in message numbers when the cap stopped a read from the
    /// read point.
    pub total_about: Option<usize>,
    /// The newest message number read.
    pub newest_message: Option<u64>,
    /// A time window the read stopped short of its start (the cap, or the
    /// page limit): older messages in it were not read.
    pub older_left_out: bool,
}

impl std::fmt::Debug for SpanPage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpanPage")
            .field("entries", &self.entries.len())
            .field("complete", &self.complete)
            .field("total_about", &self.total_about)
            .field("older_left_out", &self.older_left_out)
            .finish()
    }
}

/// Why the span could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpanError {
    /// A page failed or the read ran out of time.
    CouldNotLoad,
    /// A time window whose read ran out of pages before reaching any of its
    /// messages.
    TooFarBack,
}

/// What the window knows about a span when it arrives: whether the point was
/// approximate, how many messages the gap holds when the load stopped at the
/// cap, the newest message number covered (for "N new since"), and whether
/// older messages of a time window were left unread.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpanFacts {
    pub approximate: bool,
    pub total_about: Option<usize>,
    pub newest_message: Option<u64>,
    pub older_left_out: bool,
}

#[derive(Debug)]
pub enum Step {
    Nothing,
    /// Read the span for this attempt from Keybase.
    LoadSpan {
        attempt: u64,
    },
    /// Send this request to the summarizer. The only step that sends.
    Dispatch {
        attempt: u64,
        request: SummaryRequest,
    },
    /// Send this question to the asker. Built only by the gate, and only for
    /// the frozen set of messages a summary already covered.
    Ask {
        attempt: u64,
        request: QuestionRequest,
        search: bool,
    },
}

/// The messages a panel's last completed summary actually covered (after any
/// too-large cut), frozen when that summary finished: the only set a question
/// may send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SentSet {
    pub attempt: u64,
    pub window: Window,
    pub ids: Vec<String>,
}

/// A question waiting to go through the gate, with the earlier answers of
/// this panel (as data) and whether the run may search.
#[derive(Clone)]
pub struct PendingQuestion {
    pub text: String,
    pub earlier: Vec<EarlierExchange>,
    pub search: bool,
}

impl std::fmt::Debug for PendingQuestion {
    /// Lengths only, never the question.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingQuestion")
            .field("text_len", &self.text.chars().count())
            .field("earlier", &self.earlier.len())
            .field("search", &self.search)
            .finish()
    }
}

/// What became of one question in this panel.
#[derive(Clone, Debug)]
pub enum QaOutcome {
    Waiting,
    Answered(Answer),
    Failed(QuestionError),
}

/// One question in this panel and its outcome.
#[derive(Clone)]
pub struct QaEntry {
    pub question: String,
    pub outcome: QaOutcome,
    /// The window the question was about.
    pub window: Window,
    /// Words naming that window, shown with the question.
    pub about: String,
}

impl std::fmt::Debug for QaEntry {
    /// Lengths and the outcome's kind, never the question or the answer.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QaEntry")
            .field("question_len", &self.question.chars().count())
            .field("outcome", &self.outcome)
            .field("window", &self.window)
            .finish()
    }
}

/// What the panel draws for questions.
#[derive(Clone)]
pub struct QuestionsView {
    /// The box (with its count and line) is drawn.
    pub box_shown: bool,
    /// The box takes a question now.
    pub box_enabled: bool,
    /// "n/10".
    pub count_words: String,
    pub footnote: String,
    /// The box's words at the limit.
    pub limit_words: Option<String>,
    /// Shown instead of the box while questions are off.
    pub settings_hint: Option<String>,
    pub suggestions: Vec<String>,
    /// A tapped suggestion waiting in the box.
    pub draft: String,
    pub asked: usize,
    pub entries: Vec<QaEntry>,
}

impl std::fmt::Debug for QuestionsView {
    /// Counts only, never a suggestion, a draft, a question or an answer.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QuestionsView")
            .field("box_shown", &self.box_shown)
            .field("box_enabled", &self.box_enabled)
            .field("suggestions", &self.suggestions.len())
            .field("draft_len", &self.draft.chars().count())
            .field("asked", &self.asked)
            .field("entries", &self.entries.len())
            .finish()
    }
}

/// The questions of one open panel. Forgotten when the panel closes.
#[derive(Clone, Default)]
struct QaState {
    entries: Vec<QaEntry>,
    draft: String,
    /// The attempt of the question being answered, and whether its run may
    /// search.
    running: Option<(u64, bool)>,
}

impl QaState {
    /// Ends the question on its way: it stays in the list (and the count) as
    /// a cancelled one, and its answer, if it still comes, is dropped.
    fn cancel_running(&mut self) {
        self.running = None;
        for entry in &mut self.entries {
            if matches!(entry.outcome, QaOutcome::Waiting) {
                entry.outcome = QaOutcome::Failed(QuestionError::Cancelled);
            }
        }
    }
}

/// What a completed summary froze: the set and what a question needs to send
/// it again (never read again from Keybase).
#[derive(Clone, Debug)]
struct SentRecord {
    set: SentSet,
    request: SummaryRequest,
    times: Vec<Option<i64>>,
    details: SummaryDetails,
    point: Option<MessageId>,
}

/// What a kept summary remembers after its panel closed and the sent set (the
/// consent, and the messages' words) is gone: only where its messages were
/// read from, so a question asked later reads the same range and asks again,
/// and which summary (and so which suggestions) is showing. No message text.
#[derive(Clone, Debug)]
struct Reopen {
    attempt: u64,
    point: Option<MessageId>,
    /// The newest message number the summary counted (from the read point and
    /// for the whole conversation).
    newest: Option<u64>,
    approximate: bool,
}

/// What the confirm step says before anything is sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Disclosure {
    pub count: usize,
    pub people: usize,
    pub approximate: bool,
}

/// What the panel shows for a conversation.
#[derive(Clone, Debug)]
pub enum Panel {
    Hidden,
    Working,
    Confirm(Disclosure),
    Ready(Summary),
    Failed(SummarizeError),
    /// The window held nothing to summarize.
    Empty,
}

/// The facts the panel draws beside a summary or a confirm step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SummaryDetails {
    pub count: usize,
    pub people: usize,
    /// How many of the window's messages travel (the caps).
    pub covered: usize,
    pub total_about: usize,
    pub approximate: bool,
    pub newest_message: Option<u64>,
    /// The window chosen, and the start and end worked out when it was
    /// chosen.
    pub window: Window,
    pub bounds: Bounds,
    /// A time window whose older messages were not read.
    pub older_left_out: bool,
    /// The times of the oldest and newest message that travel.
    pub first_ms: Option<i64>,
    pub last_ms: Option<i64>,
    /// The dispatched request's fact: whether any message that was sent
    /// addresses the reader (kept with the summary).
    pub addressed_to_you: bool,
}

/// What a re-read of an open question must cover and be compared with.
#[derive(Clone, Debug)]
struct Reread {
    /// The newest message number the question counted (since last read).
    newest: Option<u64>,
    /// What the question was about to send, and the exact messages it counted.
    request: SummaryRequest,
    counted: Counted,
    /// Whether the question's count was approximate (from its read point).
    approximate: bool,
    /// The re-read follows the person's own Send (an unchanged result then
    /// goes without asking again). A retry after a failure is a new click, not
    /// a Send, so it asks.
    from_send: bool,
    /// The read follows a question asked after the panel was reopened: it
    /// holds no messages to compare with, and asks the person (or, under a
    /// saved "Don't ask again", goes on their Ask click, with the count shown).
    for_question: bool,
}

/// The range a re-read must cover: the read point the question counted from
/// and the newest message it counted. Both are `None` on a first read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpanRange {
    pub point: Option<MessageId>,
    pub at_or_before: Option<MessageId>,
    /// On a re-read, whether the question's own count was approximate.
    pub approximate: Option<bool>,
}

/// The exact messages (by message id, never by text) counted for a person's
/// confirmed window: the count they saw on the question they answered with
/// Send, or, under "Don't ask again", the count recorded when the run starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Counted {
    /// The attempt the count belongs to.
    pub attempt: u64,
    /// The id of each message of the request, in the same order.
    pub ids: Vec<String>,
    /// "N messages" as shown.
    pub count: usize,
    /// "from M people" as shown.
    pub people: usize,
}

/// A gathered set that may become a run, only through `dispatch_counted`.
pub(crate) struct Gathered {
    pub attempt: u64,
    pub request: SummaryRequest,
    pub times: Vec<Option<i64>>,
    pub ids: Vec<String>,
    pub details: SummaryDetails,
    pub point: Option<MessageId>,
    /// Whether the person began this gather with their own click while the
    /// panel showed this conversation (a saved "Don't ask again" run may start
    /// only from such a gather).
    pub begun_in_view: bool,
}

/// What the window says about the person at the moment of a decision: which
/// conversation is open and whether the Catch me up panel is showing it. Given
/// fresh by the window each time, never remembered from earlier events.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Presence {
    pub open: Option<ConversationId>,
    pub panel_showing: bool,
}

/// What entitles a gathered set to be dispatched.
pub(crate) enum Basis {
    /// The question the person answered with Send, in this same attempt: the
    /// set must be exactly what was counted.
    Question(Counted),
    /// The same, for a Send answered after a re-read of the question: the
    /// question belongs to an earlier attempt and the set must still be
    /// exactly what it counted.
    Reread(Counted),
    /// A resend of a run already dispatched, shrunk to its newest messages
    /// (the assistant said it was too large): a suffix of what was counted.
    Recut(Counted),
    /// "Don't ask again": the count is recorded now, when the run starts, and
    /// is the one the panel then shows.
    Recorded,
    /// A question on the sent set: the frozen ids of this panel's last
    /// completed summary for the current window, and the question.
    SentSet {
        frozen: SentSet,
        question: PendingQuestion,
    },
}

/// How long gathered messages stay fresh enough to send from the confirm step.
const CONFIRM_FRESH_FOR: std::time::Duration = std::time::Duration::from_secs(120);

/// How long a question must have been on screen before a Send on it counts
/// (a click that lands sooner is ignored, never queued).
pub const SEND_AFTER_ON_SCREEN: std::time::Duration = std::time::Duration::from_millis(500);

/// The wait a new controller starts with: the full half second in every real
/// build; test builds start at none (older unit tests click at once) and opt
/// in with `set_send_after`.
fn initial_send_after(testing: bool) -> std::time::Duration {
    if testing {
        std::time::Duration::ZERO
    } else {
        SEND_AFTER_ON_SCREEN
    }
}

#[derive(Clone, Debug)]
enum State {
    Idle,
    Gathering {
        attempt: u64,
        window: Window,
        bounds: Bounds,
        facts: SpanFacts,
        /// The read point this attempt reads from (since last read): the
        /// current one on a first read, the one stored with the question on a
        /// re-read.
        point: Option<MessageId>,
        /// Set when an open question is read again: exactly the range it
        /// counted, and what it counted.
        reread: Option<Reread>,
        /// The person's own click began this gather with the panel showing
        /// this conversation.
        begun_in_view: bool,
    },
    Confirming {
        attempt: u64,
        request: SummaryRequest,
        /// The time of each message of the request, in the same order.
        times: Vec<Option<i64>>,
        details: SummaryDetails,
        /// The read point the question counted from (since last read).
        point: Option<MessageId>,
        /// The exact messages the question counted.
        counted: Counted,
        /// When the messages were gathered; a Send long after reads them again.
        gathered: std::time::Instant,
    },
    Loading {
        attempt: u64,
        request: SummaryRequest,
        times: Vec<Option<i64>>,
        details: SummaryDetails,
        point: Option<MessageId>,
        /// What was counted for this run (the ids sent).
        counted: Counted,
        retried: bool,
        /// The opening of the panel this summary started in.
        opening: u64,
    },
    Ready {
        summary: Summary,
        details: SummaryDetails,
    },
    Failed(SummarizeError),
    /// The window held nothing to summarize.
    Empty {
        window: Window,
    },
}

pub struct CatchUpController {
    service_name: String,
    states: HashMap<ConversationId, State>,
    next_attempt: u64,
    /// The window each conversation last asked for, with the start and end
    /// worked out when it was chosen, so "Try again" and a re-read after a
    /// long wait cover exactly the same messages.
    last_window: HashMap<ConversationId, (Window, Bounds)>,
    /// "Don't ask again" ticked on a Send that is waiting for its re-read: it
    /// is saved only if what the question counted is then dispatched.
    pending_tick: HashSet<ConversationId>,
    /// A tick whose run was dispatched, for the window to save.
    tick_to_save: HashSet<ConversationId>,
    /// The read point and range of a re-read, kept if it fails, so Try again
    /// re-reads the same range and compares with the same question.
    retry: HashMap<ConversationId, (Option<MessageId>, Reread)>,
    /// How each message of the set last built for a conversation addresses the
    /// reader, so the fact can be worked out again over a smaller set (the
    /// recut after "too large") from exactly what is sent.
    addressing: HashMap<ConversationId, Vec<EntryAddressing>>,
    /// What the window last said about the person. Never noted means nobody
    /// has said the person is there: the gate refuses (fail closed), except in
    /// test builds, where the older unit tests drive the controller alone.
    presence: Option<Presence>,
    /// Whether a never-noted presence counts as given (test builds only).
    unnoted_is_present: bool,
    /// How long a question must be on screen before Send counts.
    send_after: std::time::Duration,
    /// Added to the clock, so tests can move time without waiting.
    skew: std::time::Duration,
    /// What each conversation's last completed summary froze.
    sent: HashMap<ConversationId, SentRecord>,
    /// The questions of each open panel.
    qa: HashMap<ConversationId, QaState>,
    /// Where each kept summary's messages were read from (never any text).
    reopen: HashMap<ConversationId, Reopen>,
    /// A question asked after the panel was reopened: it waits for the
    /// person's consent (the confirm step, with its count) and the summary,
    /// then goes through the gate.
    awaiting: HashMap<ConversationId, String>,
    /// The conversation whose panel was showing at the last word from the
    /// window.
    shown: Option<ConversationId>,
    /// The number of the panel's current opening. It moves on whenever a
    /// panel ends or starts showing a conversation.
    opening: u64,
    /// Set when the typed question text must be emptied (once).
    typed_clear: bool,
    /// Whether the summary of an attempt was made with questions on (so it
    /// asked for suggested questions).
    suggested: HashMap<ConversationId, (u64, bool)>,
    /// The two switches as last seen (read at every gate).
    questions_on: bool,
    search_on: bool,
}

/// A window from the read point has no time bounds.
const NO_BOUNDS: Bounds = Bounds {
    since_ms: None,
    until_ms: None,
};

impl CatchUpController {
    pub fn new(service_name: &str) -> Self {
        Self {
            service_name: service_name.to_string(),
            states: HashMap::new(),
            last_window: HashMap::new(),
            pending_tick: HashSet::new(),
            tick_to_save: HashSet::new(),
            retry: HashMap::new(),
            addressing: HashMap::new(),
            presence: None,
            unnoted_is_present: cfg!(test),
            send_after: initial_send_after(cfg!(test)),
            skew: std::time::Duration::ZERO,
            next_attempt: 1,
            sent: HashMap::new(),
            qa: HashMap::new(),
            reopen: HashMap::new(),
            awaiting: HashMap::new(),
            shown: None,
            opening: 0,
            typed_clear: false,
            suggested: HashMap::new(),
            questions_on: false,
            search_on: false,
        }
    }

    /// Reads the two switches (at every gate, and again when an answer
    /// arrives).
    fn note_switches(&mut self, settings: &CatchUpSettings) {
        self.questions_on = questions_allowed(settings);
        self.search_on = search_allowed(settings);
    }

    /// Tests that drive the controller alone opt down to no wait, or back up.
    #[cfg(test)]
    pub fn set_send_after(&mut self, after: std::time::Duration) {
        self.send_after = after;
    }

    /// Makes a test controller behave as a real build does: presence that was
    /// never noted is refused.
    #[cfg(test)]
    pub fn fail_closed_for_test(&mut self) {
        self.unnoted_is_present = false;
    }

    /// The window tells the controller, before each decision, which
    /// conversation is open and whether the Catch me up panel is showing it.
    ///
    /// A panel that stops showing (closed, replaced by another side panel) or
    /// stops being about the conversation open (the person changed
    /// conversation) ends here, at once: its questions and answers, the sent
    /// set questions could reuse and the typed text are forgotten, and a
    /// question on its way is cancelled. Nothing waits for a later tick.
    pub fn note_presence(&mut self, open: Option<ConversationId>, panel_showing: bool) {
        let showing_now = if panel_showing { open.clone() } else { None };
        let ended: Vec<ConversationId> = self
            .qa
            .keys()
            .chain(self.sent.keys())
            .chain(self.awaiting.keys())
            .chain(self.shown.iter())
            .filter(|conversation| showing_now.as_ref() != Some(*conversation))
            .cloned()
            .collect();
        for conversation in ended {
            self.forget_panel(&conversation);
        }
        if self.shown != showing_now {
            self.opening += 1;
        }
        self.shown = showing_now;
        self.presence = Some(Presence {
            open,
            panel_showing,
        });
    }

    /// A panel's ending: every question and answer, the sent set, a question
    /// waiting for consent and the typed text are forgotten. The kept summary
    /// stays; a question about it later asks again.
    fn forget_panel(&mut self, conversation: &ConversationId) {
        self.qa.remove(conversation);
        self.sent.remove(conversation);
        self.awaiting.remove(conversation);
        self.typed_clear = true;
        // The opening that ended is over: a summary still being written moves
        // to no later opening's consent.
        self.opening += 1;
    }

    /// True once after the typed question text must be emptied (the panel
    /// closed, or the conversation changed).
    pub fn take_typed_clear(&mut self) -> bool {
        std::mem::take(&mut self.typed_clear)
    }

    /// Whether the person is looking at this conversation's panel right now.
    fn present(&self, conversation: &ConversationId) -> bool {
        match &self.presence {
            Some(presence) => {
                presence.panel_showing && presence.open.as_ref() == Some(conversation)
            }
            None => self.unnoted_is_present,
        }
    }

    /// The clock, which a test can move forward.
    fn now(&self) -> std::time::Instant {
        std::time::Instant::now() + self.skew
    }

    /// Moves the controller's clock forward, for tests.
    #[cfg(test)]
    pub fn advance_clock_for_test(&mut self, by: std::time::Duration) {
        self.skew += by;
    }

    pub fn service_name(&self) -> &str {
        &self.service_name
    }

    fn state(&self, conversation: &ConversationId) -> &State {
        self.states.get(conversation).unwrap_or(&State::Idle)
    }

    fn set(&mut self, conversation: &ConversationId, state: State) {
        // A question waiting for consent never outlives the summary it waits
        // for: a failure, nothing found, or going quiet drops it.
        if matches!(state, State::Failed(_) | State::Empty { .. } | State::Idle) {
            self.awaiting.remove(conversation);
        }
        self.states.insert(conversation.clone(), state);
    }

    fn take_attempt(&mut self) -> u64 {
        let attempt = self.next_attempt;
        self.next_attempt += 1;
        attempt
    }

    /// The summary is being written: nothing can replace it.
    fn is_making(&self, conversation: &ConversationId) -> bool {
        matches!(self.state(conversation), State::Loading { .. })
    }

    fn is_busy(&self, conversation: &ConversationId) -> bool {
        matches!(
            self.state(conversation),
            State::Gathering { .. } | State::Loading { .. } | State::Confirming { .. }
        )
    }

    /// Feature off: nothing is kept, nothing shows. Claude Code not found
    /// signed in: nothing starts (the control is hidden then, so this is only
    /// a click that was already on its way). Returns true when the caller may
    /// go on.
    fn gate(&mut self, settings: &CatchUpSettings, conversation: &ConversationId) -> bool {
        self.note_switches(settings);
        if !settings.enabled {
            self.set(conversation, State::Idle);
            return false;
        }
        if !settings.assistant_ready {
            self.set(conversation, State::Idle);
            return false;
        }
        true
    }

    /// Starts reading the messages of a window whose start and end are
    /// already fixed.
    fn start(
        &mut self,
        conversation: &ConversationId,
        window: Window,
        bounds: Bounds,
        point: Option<MessageId>,
        reread: Option<Reread>,
    ) -> Step {
        let attempt = self.take_attempt();
        self.last_window
            .insert(conversation.clone(), (window, bounds));
        // Any tick waiting on an earlier re-read is dropped; a re-read that
        // fails is kept, so the same range is read again.
        self.pending_tick.remove(conversation);
        match &reread {
            Some(reread) => {
                self.retry
                    .insert(conversation.clone(), (point.clone(), reread.clone()));
            }
            None => {
                self.retry.remove(conversation);
            }
        }
        self.set(
            conversation,
            State::Gathering {
                attempt,
                window,
                bounds,
                facts: SpanFacts::default(),
                point,
                reread,
                begun_in_view: self.present(conversation),
            },
        );
        Step::LoadSpan { attempt }
    }

    /// Works a window out at `now_ms` and starts it. A custom end at or
    /// before its start changes nothing (the picker says why); a start that
    /// has not happened yet has no messages, so the panel says so and nothing
    /// is read.
    fn begin(&mut self, conversation: &ConversationId, window: Window, now_ms: i64) -> Step {
        // A window chosen by the person replaces any question waiting.
        self.awaiting.remove(conversation);
        match resolve(window, now_ms, &SystemZone) {
            Ok(bounds) => self.start(conversation, window, bounds, None, None),
            Err(WindowError::StartInFuture) => {
                self.set(conversation, State::Empty { window });
                Step::Nothing
            }
            Err(WindowError::EndNotAfterStart) => Step::Nothing,
        }
    }

    /// The Catch me up control, keystroke or palette entry: the messages since
    /// the person last read.
    pub fn click(&mut self, settings: &CatchUpSettings, conversation: &ConversationId) -> Step {
        if !self.gate(settings, conversation) {
            return Step::Nothing;
        }
        match self.state(conversation) {
            // Something is on its way, a question is open, or a summary is
            // kept: the panel shows it; nothing new starts.
            State::Gathering { .. }
            | State::Loading { .. }
            | State::Confirming { .. }
            | State::Ready { .. }
            | State::Empty { .. } => Step::Nothing,
            // A failed re-read of a question: the same range again.
            State::Failed(_) if self.retry.contains_key(conversation) => {
                self.restart_failed(conversation)
            }
            State::Idle | State::Failed(_) => {
                self.start(conversation, Window::SinceLastRead, NO_BOUNDS, None, None)
            }
        }
    }

    /// Reads the failed attempt again: the same window with the same start
    /// and end and, after a failed re-read, the same read point and the same
    /// question to compare with.
    fn restart_failed(&mut self, conversation: &ConversationId) -> Step {
        let (window, bounds) = self
            .last_window
            .get(conversation)
            .copied()
            .unwrap_or((Window::SinceLastRead, NO_BOUNDS));
        let (point, reread) = match self.retry.get(conversation).cloned() {
            Some((point, reread)) => (
                point,
                Some(Reread {
                    from_send: false,
                    ..reread
                }),
            ),
            None => (None, None),
        };
        self.start(conversation, window, bounds, point, reread)
    }

    /// Opening the panel afresh: a "nothing found" answer from an earlier
    /// opening is forgotten, so the next click looks again.
    pub fn forget_empty(&mut self, conversation: &ConversationId) {
        if matches!(self.state(conversation), State::Empty { .. }) {
            self.set(conversation, State::Idle);
        }
    }

    /// "Try again" after a failure: the same window, with the same start and
    /// end, the failed attempt read.
    pub fn try_again(&mut self, settings: &CatchUpSettings, conversation: &ConversationId) -> Step {
        if !self.gate(settings, conversation) {
            return Step::Nothing;
        }
        match self.state(conversation) {
            State::Failed(_) => self.restart_failed(conversation),
            _ => self.click(settings, conversation),
        }
    }

    /// The window a conversation's panel last found empty, so the panel can
    /// say why.
    pub fn empty_window(&self, conversation: &ConversationId) -> Option<Window> {
        match self.state(conversation) {
            State::Empty { window } => Some(*window),
            _ => None,
        }
    }

    /// The window last chosen for a conversation, if any.
    pub fn last_window(&self, conversation: &ConversationId) -> Option<Window> {
        self.last_window
            .get(conversation)
            .map(|(window, _)| *window)
    }

    /// "Summarize again" on a kept summary: the same window, worked out afresh
    /// at `now_ms`.
    pub fn summarize_again(
        &mut self,
        settings: &CatchUpSettings,
        conversation: &ConversationId,
        now_ms: i64,
    ) -> Step {
        if !self.gate(settings, conversation) {
            return Step::Nothing;
        }
        if self.is_busy(conversation) {
            return Step::Nothing;
        }
        let window = self
            .last_window
            .get(conversation)
            .map(|(window, _)| *window)
            .unwrap_or(Window::SinceLastRead);
        self.begin(conversation, window, now_ms)
    }

    /// A window chosen from the menu, worked out now. Nothing happens while a
    /// summary is being made. While the messages are being gathered, or the
    /// Send question is open, the choice drops that attempt (nothing from it
    /// is ever sent, and a late span or answer for it is discarded) and
    /// starts the chosen window.
    pub fn choose_window(
        &mut self,
        settings: &CatchUpSettings,
        conversation: &ConversationId,
        window: Window,
        now_ms: i64,
    ) -> Step {
        if !self.gate(settings, conversation) {
            return Step::Nothing;
        }
        // Whole conversation is for questions: refused while they are off,
        // whatever the menu shows.
        if window.is_whole_conversation() && !self.questions_on {
            return Step::Nothing;
        }
        if self.is_making(conversation) {
            return Step::Nothing;
        }
        self.begin(conversation, window, now_ms)
    }

    /// Which window, and which start and end, the attempt being gathered
    /// covers, so the window can form the load command.
    pub fn span_window(
        &self,
        conversation: &ConversationId,
        attempt: u64,
    ) -> Option<(Window, Bounds)> {
        match self.state(conversation) {
            State::Gathering {
                attempt: current,
                window,
                bounds,
                ..
            } if *current == attempt => Some((*window, *bounds)),
            _ => None,
        }
    }

    /// The range the attempt being gathered must cover. A first read has no
    /// stored range (the window uses the current read point); a re-read of an
    /// open question has the read point the question counted from and the
    /// newest message it counted, and nothing outside them is read.
    pub fn span_range(&self, conversation: &ConversationId, attempt: u64) -> SpanRange {
        match self.state(conversation) {
            State::Gathering {
                attempt: current,
                point,
                reread,
                ..
            } if *current == attempt => SpanRange {
                point: point.clone(),
                at_or_before: reread
                    .as_ref()
                    .and_then(|reread| reread.newest)
                    .map(|newest| MessageId::new(newest.to_string())),
                approximate: reread.as_ref().map(|reread| reread.approximate),
            },
            _ => SpanRange::default(),
        }
    }

    /// The read point the attempt reads from, kept with the question so a
    /// later re-read uses it and not whatever the point has become.
    pub fn note_point(
        &mut self,
        conversation: &ConversationId,
        attempt: u64,
        read_point: Option<MessageId>,
    ) {
        if let Some(State::Gathering {
            attempt: current,
            point,
            ..
        }) = self.states.get_mut(conversation)
            && *current == attempt
        {
            *point = read_point;
        }
    }

    /// What the window learned about the span, given before `span_loaded`.
    pub fn note_span_facts(
        &mut self,
        conversation: &ConversationId,
        attempt: u64,
        facts: SpanFacts,
    ) {
        if let Some(State::Gathering {
            attempt: current,
            facts: slot,
            ..
        }) = self.states.get_mut(conversation)
            && *current == attempt
        {
            *slot = facts;
        }
    }

    /// The span arrived (or failed). With "Don't ask again" set for this
    /// conversation the request goes out now; otherwise the question is shown.
    pub fn span_loaded(
        &mut self,
        settings: &CatchUpSettings,
        conversation: &ConversationId,
        attempt: u64,
        span: Result<LoadedSpan, SpanError>,
    ) -> Step {
        if !self.gate(settings, conversation) {
            return Step::Nothing;
        }
        let (window, bounds, facts, point, reread, begun_in_view) = match self.state(conversation) {
            State::Gathering {
                attempt: current,
                window,
                bounds,
                facts,
                point,
                reread,
                begun_in_view,
            } if *current == attempt => (
                *window,
                *bounds,
                *facts,
                point.clone(),
                reread.clone(),
                *begun_in_view,
            ),
            _ => return Step::Nothing,
        };
        let fence = reread.as_ref().and_then(|reread| reread.newest);
        // A tick waiting on this re-read is used or dropped here, whatever
        // the outcome: it is saved only if a run is dispatched.
        let tick = self.pending_tick.remove(conversation);
        // The person is away (another conversation is open, or the panel is
        // not showing this one): the set becomes nothing. No run, no question
        // asked while away; the panel offers it afresh when they return.
        if !self.present(conversation) {
            self.retry.remove(conversation);
            self.set(conversation, State::Idle);
            return Step::Nothing;
        }
        let span = match span {
            Ok(span) if span.complete => span,
            Err(SpanError::TooFarBack) => {
                self.set(
                    conversation,
                    State::Failed(SummarizeError::CouldNotReadThatFarBack),
                );
                return Step::Nothing;
            }
            _ => {
                self.set(
                    conversation,
                    State::Failed(SummarizeError::CouldNotLoadMessages),
                );
                return Step::Nothing;
            }
        };
        // The read worked: nothing is left to retry from.
        self.retry.remove(conversation);
        let built = build_request(conversation, &span, &window, &bounds, fence);
        self.addressing
            .insert(conversation.clone(), built.addressing.clone());
        if built.request.entries.is_empty() {
            self.set(conversation, State::Empty { window });
            return Step::Nothing;
        }
        let details = SummaryDetails {
            count: built.count,
            people: built.people,
            covered: built.request.entries.len(),
            total_about: facts.total_about.unwrap_or(built.count).max(built.count),
            approximate: facts.approximate,
            // From the read point, the newest message read; in a time window,
            // the newest message inside it (a later one is not covered).
            // After a re-read, the newest message actually sent: the loader's
            // newest could be one the cap or the range left out.
            newest_message: if window.is_time_window() || reread.is_some() {
                built.newest_id
            } else {
                facts.newest_message.or(built.newest_id)
            },
            window,
            bounds,
            older_left_out: facts.older_left_out,
            first_ms: built.times.iter().flatten().copied().min(),
            last_ms: built.times.iter().flatten().copied().max(),
            addressed_to_you: built.request.addressed_to_you,
        };
        // A re-read that finds something other than what the question counted
        // (a message edited, deleted or cut since) is asked about again, even
        // with "Don't ask again": only what was counted leaves unasked.
        let changed = reread.as_ref().is_some_and(|reread| {
            reread.request != built.request || reread.counted.ids != built.ids
        });
        // The whole conversation always asks, with its count, whatever a saved
        // "Don't ask again" says.
        let dont_ask =
            settings.dont_ask.contains(&conversation.0) && !window.is_whole_conversation();
        let set = Gathered {
            attempt,
            request: built.request,
            times: built.times,
            ids: built.ids,
            details,
            point,
            begun_in_view,
        };
        // Every path to a run goes through `dispatch_counted`. Here: with
        // "Don't ask again" saved, the count is recorded now (from a gather
        // the person began); after the person's own Send, an unchanged
        // re-read goes without asking again, exactly what the question
        // counted when the Send carried the tick; a retry after a failure,
        // being a new click, asks.
        let basis = match (reread, changed) {
            (None, _) if dont_ask => Some(Basis::Recorded),
            // A question asked after the panel was reopened: under a saved
            // "Don't ask again" the Ask click consents, with the count shown
            // as the run starts (the gate checks the click was the person's
            // own, here); otherwise the confirm step asks, with its count.
            (Some(reread), _) if reread.for_question && dont_ask => Some(Basis::Recorded),
            // (Frozen test e14 requires a stale Send without the tick to ask
            // again even when unchanged, so only a tick, or a saved
            // "Don't ask again", goes without asking.)
            (Some(reread), false)
                if reread.from_send && (dont_ask || tick) && !window.is_whole_conversation() =>
            {
                Some(Basis::Reread(reread.counted))
            }
            _ => None,
        };
        let reread_tick = tick && matches!(basis, Some(Basis::Reread(_)));
        let step = match basis {
            Some(basis) => self.dispatch_counted(conversation, set, basis, false),
            None => self.ask(conversation, set),
        };
        if reread_tick && matches!(step, Step::Dispatch { .. }) {
            self.tick_to_save.insert(conversation.clone());
        }
        step
    }

    /// A tick the person made on a Send whose run was then dispatched after a
    /// re-read, for the window to save (it is never saved otherwise).
    pub fn take_dont_ask_to_save(&mut self, conversation: &ConversationId) -> bool {
        self.tick_to_save.remove(conversation)
    }

    /// The exact message ids the open question counted, or the run in
    /// progress was dispatched for.
    pub fn counted_ids(&self, conversation: &ConversationId) -> Option<&[String]> {
        match self.state(conversation) {
            State::Confirming { counted, .. } | State::Loading { counted, .. } => {
                Some(&counted.ids)
            }
            _ => None,
        }
    }

    /// Shows the question for a gathered set: what it counts is what a Send on
    /// it may dispatch.
    fn ask(&mut self, conversation: &ConversationId, set: Gathered) -> Step {
        let counted = Counted {
            attempt: set.attempt,
            ids: set.ids,
            count: set.details.count,
            people: set.details.people,
        };
        self.set(
            conversation,
            State::Confirming {
                attempt: set.attempt,
                request: set.request,
                times: set.times,
                details: set.details,
                point: set.point,
                counted,
                gathered: self.now(),
            },
        );
        Step::Nothing
    }

    /// THE GATE: the only place a gathered set becomes a run, and so the only
    /// place `Step::Dispatch` is built. Every path that sends (a Send, the
    /// automatic resend, the recut, a saved "Don't ask again") comes here, and
    /// a later feature that sends messages (M8's questions) must come here
    /// too, never build a dispatch of its own.
    ///
    /// It dispatches only a counted set: the exact message ids counted for the
    /// person's confirmed window. Anything else (a set that differs from its
    /// counted ids, one with no record, one from an older attempt, one whose
    /// ids and request disagree) is refused: nothing is dispatched and the
    /// set is shown as a fresh question with its own count.
    pub(crate) fn dispatch_counted(
        &mut self,
        conversation: &ConversationId,
        set: Gathered,
        basis: Basis,
        retried: bool,
    ) -> Step {
        // A question goes only on the frozen set of a summary already made.
        if let Basis::SentSet { frozen, question } = basis {
            return self.dispatch_question(conversation, set, frozen, question);
        }
        // The person must be there, by the facts the window gave at this
        // moment: this conversation open and the panel showing it. Otherwise
        // the set becomes nothing (no run, no question); the panel offers it
        // afresh on their return.
        if !self.present(conversation) {
            self.pending_tick.remove(conversation);
            self.set(conversation, State::Idle);
            return Step::Nothing;
        }
        let consistent = !set.ids.is_empty()
            && set.ids.len() == set.request.entries.len()
            && set.ids.len() == set.times.len();
        let counted = if consistent {
            match basis {
                // Only from a gather the person began with their own click
                // here, the recorded count being the one shown as the run
                // starts.
                Basis::Recorded if set.begun_in_view => Some(Counted {
                    attempt: set.attempt,
                    ids: set.ids.clone(),
                    count: set.details.count,
                    people: set.details.people,
                }),
                Basis::Question(counted)
                    if counted.attempt == set.attempt
                        && counted.ids == set.ids
                        && counted.count == set.details.count
                        && counted.people == set.details.people =>
                {
                    Some(counted)
                }
                Basis::Reread(counted)
                    if counted.attempt < set.attempt
                        && counted.ids == set.ids
                        && counted.count == set.details.count
                        && counted.people == set.details.people =>
                {
                    Some(Counted {
                        attempt: set.attempt,
                        ..counted
                    })
                }
                Basis::Recut(counted)
                    if counted.attempt == set.attempt && counted.ids.ends_with(&set.ids) =>
                {
                    Some(Counted {
                        ids: set.ids.clone(),
                        ..counted
                    })
                }
                _ => None,
            }
        } else {
            None
        };
        let Some(counted) = counted else {
            return self.ask(conversation, set);
        };
        let Gathered {
            attempt,
            request,
            times,
            details,
            point,
            ..
        } = set;
        // Whether this summary asks for suggested questions is fixed when it
        // first goes (a retry or recut of the same attempt keeps it).
        if self.suggested.get(conversation).map(|(made, _)| *made) != Some(attempt) {
            self.suggested
                .insert(conversation.clone(), (attempt, self.questions_on));
        }
        // The opening of the panel the summary started in. An automatic resend
        // or recut of the same summary keeps it (it never moves the summary
        // into a later opening).
        let opening = match self.state(conversation) {
            State::Loading { opening, .. } if retried => *opening,
            _ => self.opening,
        };
        self.set(
            conversation,
            State::Loading {
                attempt,
                request: request.clone(),
                times,
                details,
                point,
                counted,
                retried,
                opening,
            },
        );
        Step::Dispatch { attempt, request }
    }

    /// The person's Send on the confirm step.
    pub fn send(
        &mut self,
        settings: &mut CatchUpSettings,
        conversation: &ConversationId,
        dont_ask_again: bool,
    ) -> Step {
        if !self.gate(settings, conversation) {
            return Step::Nothing;
        }
        let State::Confirming {
            attempt,
            request,
            times,
            details,
            point,
            counted,
            gathered,
        } = self.state(conversation).clone()
        else {
            return Step::Nothing;
        };
        // A Send on a question that has not been on screen long enough is
        // ignored, not queued: the person cannot have read what it counted
        // (a double-click on a question that was just asked again).
        let on_screen = self.now().saturating_duration_since(gathered);
        if on_screen < self.send_after {
            return Step::Nothing;
        }
        // The question sat open a while (the panel hidden behind a thread, say):
        // messages may have been edited or deleted since, so they are read again
        // before anything leaves, over exactly the range the question counted:
        // the same start and end, and from the read point the read point the
        // question counted from up to the newest message it counted, so
        // anything that arrived (or was marked unread) since is neither read
        // nor counted against the cap. If what would be sent differs from
        // what was counted, the question comes back, whatever the tick.
        if on_screen > CONFIRM_FRESH_FOR {
            let newest = (!details.window.is_time_window())
                .then_some(details.newest_message)
                .flatten();
            let reread = Reread {
                newest,
                request,
                counted,
                approximate: details.approximate,
                from_send: true,
                for_question: false,
            };
            let step = self.start(
                conversation,
                details.window,
                details.bounds,
                point,
                Some(reread),
            );
            // The tick waits for the re-read: saved only if the run goes.
            if dont_ask_again {
                self.pending_tick.insert(conversation.clone());
            }
            return step;
        }
        let ids = counted.ids.clone();
        let step = self.dispatch_counted(
            conversation,
            Gathered {
                attempt,
                request,
                times,
                ids,
                details,
                point,
                begun_in_view: true,
            },
            Basis::Question(counted),
            false,
        );
        // "Don't ask again" is saved only when something is dispatched, and
        // never for the whole conversation, which always asks.
        if dont_ask_again
            && matches!(step, Step::Dispatch { .. })
            && !self
                .last_window
                .get(conversation)
                .is_some_and(|(window, _)| window.is_whole_conversation())
        {
            settings.dont_ask.insert(conversation.0.clone());
        }
        step
    }

    /// Makes the open Send question older than its freshness limit, so the
    /// next Send reads the messages again.
    #[cfg(test)]
    pub fn expire_question_for_test(&mut self, conversation: &ConversationId) {
        if let Some(State::Confirming { gathered, .. }) = self.states.get_mut(conversation) {
            *gathered -= CONFIRM_FRESH_FOR + std::time::Duration::from_secs(1);
        }
    }

    /// Cancel on the confirm step, or while gathering: nothing is sent.
    pub fn cancel(&mut self, conversation: &ConversationId) {
        // A tick that was waiting on a re-read is never saved by a cancel.
        self.pending_tick.remove(conversation);
        if matches!(
            self.state(conversation),
            State::Confirming { .. } | State::Gathering { .. }
        ) {
            self.set(conversation, State::Idle);
        }
    }

    /// The summarizer answered for an attempt. A connection failure is tried
    /// once more automatically (the window waits two seconds before sending the
    /// returned step); every other failure is shown. A result for an attempt no
    /// longer in flight is discarded.
    pub fn finished(
        &mut self,
        settings: &CatchUpSettings,
        conversation: &ConversationId,
        attempt: u64,
        result: Result<Summary, SummarizeError>,
    ) -> Step {
        self.note_switches(settings);
        if !settings.enabled || !settings.assistant_ready {
            self.set(conversation, State::Idle);
            return Step::Nothing;
        }
        let State::Loading {
            attempt: current,
            request,
            times,
            details,
            point,
            counted,
            retried,
            opening,
        } = self.state(conversation).clone()
        else {
            return Step::Nothing;
        };
        if current != attempt {
            return Step::Nothing;
        }
        match result {
            Ok(summary) if summary.text.trim().is_empty() => {
                self.set(conversation, State::Failed(SummarizeError::Empty));
            }
            Ok(summary) => {
                // What the kept summary remembers once its panel closes: where
                // its messages were read from, never any text.
                self.reopen.insert(
                    conversation.clone(),
                    Reopen {
                        attempt,
                        point: point.clone(),
                        newest: (!details.window.is_time_window())
                            .then_some(details.newest_message)
                            .flatten(),
                        approximate: details.approximate,
                    },
                );
                // The summary's set is frozen now: exactly the ids that were
                // sent (after any too-large cut). Questions never re-read. It
                // is the consent for this panel opening, so it is kept only
                // while the person has the panel showing, and only for a
                // summary that started in this same opening: one that
                // finishes after a close and reopen made no consent here, so
                // a question about it asks again with its count. The panel's
                // questions and answers go on across summaries (the ten
                // questions are for the open panel, not for one summary).
                if self.present(conversation) && opening == self.opening {
                    self.sent.insert(
                        conversation.clone(),
                        SentRecord {
                            set: SentSet {
                                attempt,
                                window: details.window,
                                ids: counted.ids.clone(),
                            },
                            request,
                            times,
                            details: details.clone(),
                            point,
                        },
                    );
                } else {
                    self.sent.remove(conversation);
                }
                self.set(conversation, State::Ready { summary, details });
                // A question that waited for this summary goes now, through
                // the gate, on exactly the set just frozen.
                if let Some(text) = self.awaiting.remove(conversation) {
                    return self.ask_question(settings, conversation, &text);
                }
            }
            // One automatic resend per attempt, so a summary is sent at most
            // twice without the person asking again.
            Err(SummarizeError::Unreachable | SummarizeError::ServiceError) if !retried => {
                // The same set again, through the gate.
                let ids = counted.ids.clone();
                return self.dispatch_counted(
                    conversation,
                    Gathered {
                        attempt,
                        request,
                        times,
                        ids,
                        details,
                        point,
                        begun_in_view: true,
                    },
                    Basis::Question(counted),
                    true,
                );
            }
            // Too large: the newest half of what the person confirmed, so
            // nothing new leaves; the panel then says what it covers.
            Err(SummarizeError::TooLarge) if !retried && request.entries.len() > 1 => {
                let (mut request, dropped) = newest_half(request);
                let times: Vec<Option<i64>> = times.into_iter().skip(dropped).collect();
                let ids: Vec<String> = counted.ids.iter().skip(dropped).cloned().collect();
                // The fact is worked out again over exactly what is sent now:
                // a message or a reader's message that was cut no longer
                // counts.
                request.addressed_to_you = self.addressed_among_ids(conversation, &ids);
                let details = SummaryDetails {
                    covered: request.entries.len(),
                    first_ms: times.iter().flatten().copied().min(),
                    addressed_to_you: request.addressed_to_you,
                    ..details
                };
                return self.dispatch_counted(
                    conversation,
                    Gathered {
                        attempt,
                        request,
                        times,
                        ids,
                        details,
                        point,
                        begun_in_view: true,
                    },
                    Basis::Recut(counted),
                    true,
                );
            }
            Err(error) => self.set(conversation, State::Failed(error)),
        }
        Step::Nothing
    }

    /// The settings changed: off, or Claude Code no longer found signed in, stops everything in
    /// progress. Off also forgets kept summaries.
    pub fn settings_changed(&mut self, settings: &CatchUpSettings) {
        self.note_switches(settings);
        // A switch turned off cancels a question on its way and drops its
        // answer, but the question stays in the panel's count: switches never
        // give questions back. Only Catch me up off forgets them all.
        if !settings.enabled {
            self.qa.clear();
            self.awaiting.clear();
            self.reopen.clear();
            self.typed_clear = true;
        } else {
            for state in self.qa.values_mut() {
                let cancel = match state.running {
                    Some((_, searching)) => {
                        !questions_allowed(settings) || (searching && !search_allowed(settings))
                    }
                    None => false,
                };
                if cancel {
                    state.cancel_running();
                }
            }
            if !questions_allowed(settings) {
                self.awaiting.clear();
            }
        }
        if !settings.enabled {
            self.states.clear();
            self.sent.clear();
            self.suggested.clear();
            self.pending_tick.clear();
            self.retry.clear();
            return;
        }
        if !settings.assistant_ready {
            self.states
                .retain(|_, state| matches!(state, State::Ready { .. }));
            self.pending_tick.clear();
            self.retry.clear();
        }
    }

    /// The panel was closed: every question and answer is forgotten, and a
    /// question still being answered is cancelled.
    pub fn panel_closed(&mut self, conversation: &ConversationId) {
        self.forget_panel(conversation);
    }

    /// Leaving a conversation drops a question or an answer not yet given; a
    /// kept summary stays. Its questions and answers go.
    pub fn left(&mut self, conversation: &ConversationId) {
        self.forget_panel(conversation);
        // Gathering is dropped too, so a span that arrives after leaving finds
        // no attempt waiting and never becomes a question asked while away.
        self.pending_tick.remove(conversation);
        self.retry.remove(conversation);
        if matches!(
            self.state(conversation),
            State::Gathering { .. }
                | State::Confirming { .. }
                | State::Failed(_)
                | State::Empty { .. }
        ) {
            self.set(conversation, State::Idle);
        }
    }

    pub fn panel(&self, conversation: &ConversationId) -> Panel {
        match self.state(conversation) {
            State::Idle => Panel::Hidden,
            State::Gathering { .. } | State::Loading { .. } => Panel::Working,
            State::Confirming { details, .. } => Panel::Confirm(Disclosure {
                count: details.count,
                people: details.people,
                approximate: details.approximate,
            }),
            State::Ready { summary, .. } => Panel::Ready(summary.clone()),
            State::Failed(error) => Panel::Failed(error.clone()),
            State::Empty { .. } => Panel::Empty,
        }
    }

    /// True while the span is being read, false while the summary is being
    /// written or nothing is in progress.
    pub fn is_gathering(&self, conversation: &ConversationId) -> bool {
        matches!(self.state(conversation), State::Gathering { .. })
    }

    /// True while this attempt is the one being summarized: the window checks
    /// it right before sending, so a delayed resend never goes out after the
    /// feature was turned off, Claude Code was found signed out or the attempt
    /// replaced.
    pub fn is_loading(&self, conversation: &ConversationId, attempt: u64) -> bool {
        matches!(
            self.state(conversation),
            State::Loading { attempt: current, .. } if *current == attempt
        )
    }

    /// True while anything is on its way for this conversation.
    pub fn in_progress(&self, conversation: &ConversationId) -> bool {
        matches!(
            self.state(conversation),
            State::Gathering { .. } | State::Loading { .. }
        )
    }

    /// True while a summary is being written: the window menu cannot be used
    /// then. (While gathering or at the Send step it can: choosing a window
    /// there replaces the attempt.)
    pub fn busy(&self, conversation: &ConversationId) -> bool {
        self.is_making(conversation)
    }

    /// The addressed-to-you fact over exactly the messages with these ids (the
    /// ones in a smaller set than was built). A message this controller has no
    /// record of counts as not addressing the reader.
    fn addressed_among_ids(&self, conversation: &ConversationId, ids: &[String]) -> bool {
        let Some(all) = self.addressing.get(conversation) else {
            return false;
        };
        let among: Vec<EntryAddressing> = ids
            .iter()
            .filter_map(|id| all.iter().find(|item| item.id == *id).cloned())
            .collect();
        addressed_among(&among)
    }

    /// The messages the panel's last completed summary covered, frozen when
    /// it finished.
    pub fn sent_set(&self, conversation: &ConversationId) -> Option<&SentSet> {
        self.sent.get(conversation).map(|record| &record.set)
    }

    /// The person's question, through the one gate, on the frozen set of the
    /// kept summary for the current window. Nothing when the switch is off,
    /// there is no summary to ask about, a question is already running, the
    /// limit is reached or the question is empty. Never reads again.
    pub fn ask_question(
        &mut self,
        settings: &CatchUpSettings,
        conversation: &ConversationId,
        text: &str,
    ) -> Step {
        self.note_switches(settings);
        if !questions_allowed(settings) {
            return Step::Nothing;
        }
        let text = text.trim();
        if text.is_empty() || !matches!(self.state(conversation), State::Ready { .. }) {
            return Step::Nothing;
        }
        let qa = self.qa.get(conversation);
        if qa.is_some_and(|qa| qa.running.is_some() || qa.entries.len() >= QUESTION_LIMIT) {
            return Step::Nothing;
        }
        let Some(record) = self.sent.get(conversation) else {
            // The panel was closed since the summary: its consent ended with
            // it, so this question asks again (see below).
            return self.ask_after_consent_ended(conversation, text);
        };
        if self.last_window(conversation) != Some(record.set.window) {
            return Step::Nothing;
        }
        let earlier: Vec<EarlierExchange> = qa
            .map(|qa| {
                qa.entries
                    .iter()
                    .filter_map(|entry| match &entry.outcome {
                        QaOutcome::Answered(answer) => Some(EarlierExchange {
                            question: entry.question.clone(),
                            answer: answer.text.clone(),
                        }),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let frozen = record.set.clone();
        let set = Gathered {
            attempt: frozen.attempt,
            request: record.request.clone(),
            times: record.times.clone(),
            ids: frozen.ids.clone(),
            details: record.details.clone(),
            point: record.point.clone(),
            begun_in_view: true,
        };
        let question = PendingQuestion {
            text: text.to_string(),
            earlier,
            search: search_allowed(settings),
        };
        self.dispatch_counted(
            conversation,
            set,
            Basis::SentSet { frozen, question },
            false,
        )
    }

    /// A question about a summary kept from an earlier opening of the panel:
    /// the sent set is gone, so the same range is read again (its start and
    /// end, and the read point it counted from), the confirm step comes with
    /// its count, a summary is made, and the question then goes through the
    /// gate on exactly what that summary covered. Under a saved "Don't ask
    /// again" the Ask click consents, with the count shown, as in a summary.
    /// The question waits here meanwhile and is dropped with the attempt.
    fn ask_after_consent_ended(&mut self, conversation: &ConversationId, text: &str) -> Step {
        let Some(kept) = self.reopen.get(conversation).cloned() else {
            return Step::Nothing;
        };
        let Some((window, bounds)) = self.last_window.get(conversation).copied() else {
            return Step::Nothing;
        };
        if !self.present(conversation) {
            return Step::Nothing;
        }
        // No messages are kept to compare with: the read always asks.
        let reread = Reread {
            newest: kept.newest,
            request: SummaryRequest {
                viewer_username: String::new(),
                entries: Vec::new(),
                addressed_to_you: false,
            },
            counted: Counted {
                attempt: 0,
                ids: Vec::new(),
                count: 0,
                people: 0,
            },
            approximate: kept.approximate,
            from_send: false,
            for_question: true,
        };
        let step = self.start(conversation, window, bounds, kept.point, Some(reread));
        self.awaiting.insert(conversation.clone(), text.to_string());
        step
    }

    /// Whether a question is waiting for the person's consent and the summary
    /// it needs (the box is emptied meanwhile).
    pub fn waiting_question(&self, conversation: &ConversationId) -> bool {
        self.awaiting.contains_key(conversation)
    }

    /// The gate's side of a question: the same checks as any run (the person
    /// is here, the set is consistent) and, for a question, that the frozen
    /// record is the controller's own for the current window and the set is
    /// exactly its ids. Refusals change nothing on screen.
    fn dispatch_question(
        &mut self,
        conversation: &ConversationId,
        set: Gathered,
        frozen: SentSet,
        question: PendingQuestion,
    ) -> Step {
        let own = self.sent.get(conversation).map(|record| &record.set);
        let allowed = self.present(conversation)
            && self.questions_on
            && matches!(self.state(conversation), State::Ready { .. })
            && own == Some(&frozen)
            && self.last_window(conversation) == Some(frozen.window)
            && !set.ids.is_empty()
            && set.ids.len() == set.request.entries.len()
            && set.ids.len() == set.times.len()
            && set.attempt == frozen.attempt
            && set.ids == frozen.ids
            && self
                .qa
                .get(conversation)
                .is_none_or(|qa| qa.running.is_none() && qa.entries.len() < QUESTION_LIMIT);
        if !allowed {
            return Step::Nothing;
        }
        // Search only when both switches are on right now, whatever was asked.
        let search = question.search && self.search_on;
        let attempt = self.take_attempt();
        let qa = self.qa.entry(conversation.clone()).or_default();
        qa.entries.push(QaEntry {
            question: question.text.clone(),
            outcome: QaOutcome::Waiting,
            window: frozen.window,
            about: format!(
                "About the messages {}",
                super::words::window_words(
                    &frozen.window,
                    &set.details.bounds,
                    super::words::current_ms()
                )
            ),
        });
        qa.running = Some((attempt, search));
        qa.draft.clear();
        Step::Ask {
            attempt,
            request: QuestionRequest {
                transcript: set.request,
                earlier: question.earlier,
                question: question.text,
            },
            search,
        }
    }

    /// An answer (or a failure) for a question. Both switches are read again:
    /// an answer that arrives after either went off, or after the run was
    /// cancelled, is discarded.
    pub fn question_answered(
        &mut self,
        settings: &CatchUpSettings,
        conversation: &ConversationId,
        attempt: u64,
        result: Result<Answer, QuestionError>,
    ) -> Step {
        self.note_switches(settings);
        let Some(qa) = self.qa.get_mut(conversation) else {
            return Step::Nothing;
        };
        let Some((running, searching)) = qa.running else {
            return Step::Nothing;
        };
        if running != attempt {
            return Step::Nothing;
        }
        let searched = searching || result.as_ref().is_ok_and(|answer| answer.search_on);
        let discard = !questions_allowed(settings) || (searched && !search_allowed(settings));
        if discard {
            // The answer is dropped; the question stays in the count.
            qa.cancel_running();
            return Step::Nothing;
        }
        qa.running = None;
        if let Some(entry) = qa
            .entries
            .iter_mut()
            .rev()
            .find(|entry| matches!(entry.outcome, QaOutcome::Waiting))
        {
            entry.outcome = match result {
                Ok(answer) => QaOutcome::Answered(answer),
                Err(error) => QaOutcome::Failed(error),
            };
        }
        Step::Nothing
    }

    /// True while this question's run should go on: false once a switch went
    /// off, the panel closed or the person left.
    pub fn is_asking(&self, conversation: &ConversationId, attempt: u64) -> bool {
        self.qa
            .get(conversation)
            .is_some_and(|qa| qa.running.is_some_and(|(running, _)| running == attempt))
    }

    /// Whether the summary dispatched for this attempt was made with the
    /// questions switch on (so it asked for suggested questions).
    pub fn wants_suggestions(&self, conversation: &ConversationId, attempt: u64) -> bool {
        self.suggested
            .get(conversation)
            .is_some_and(|(made, suggest)| *made == attempt && *suggest)
    }

    /// Whether the kept summary asked for suggested questions (it was made
    /// with the questions switch on), so its "Q:" lines are not summary rows.
    pub fn suggestions_requested(&self, conversation: &ConversationId) -> bool {
        match (
            self.reopen.get(conversation),
            self.suggested.get(conversation),
        ) {
            (Some(kept), Some((made, suggest))) => *suggest && *made == kept.attempt,
            _ => false,
        }
    }

    /// The suggested questions of the kept summary, if it asked for them.
    fn kept_suggestions(&self, conversation: &ConversationId) -> Vec<String> {
        let State::Ready { summary, .. } = self.state(conversation) else {
            return Vec::new();
        };
        if self.suggestions_requested(conversation) {
            suggested_questions(&summary.text)
        } else {
            Vec::new()
        }
    }

    /// Tapping a suggested question only fills the box; it never sends.
    pub fn tap_suggestion(&mut self, conversation: &ConversationId, index: usize) -> Step {
        if let Some(question) = self.kept_suggestions(conversation).get(index).cloned() {
            self.qa.entry(conversation.clone()).or_default().draft = question;
        }
        Step::Nothing
    }

    /// The suggestion waiting in the box, taken once by the window to fill it.
    pub fn take_draft(&mut self, conversation: &ConversationId) -> Option<String> {
        let qa = self.qa.get_mut(conversation)?;
        (!qa.draft.is_empty()).then(|| std::mem::take(&mut qa.draft))
    }

    /// What the panel draws for questions.
    pub fn questions(
        &self,
        settings: &CatchUpSettings,
        conversation: &ConversationId,
    ) -> QuestionsView {
        let ready = matches!(self.state(conversation), State::Ready { .. });
        let qa = self.qa.get(conversation);
        let asked = qa.map_or(0, |qa| qa.entries.len());
        let running = qa.is_some_and(|qa| qa.running.is_some());
        let box_shown = ready && settings.enabled && settings.questions;
        let at_limit = asked >= QUESTION_LIMIT;
        let box_enabled = box_shown
            && settings.assistant_ready
            && !running
            && !at_limit
            && (self.sent.contains_key(conversation) || self.reopen.contains_key(conversation));
        QuestionsView {
            box_shown,
            box_enabled,
            count_words: format!("{asked}/{QUESTION_LIMIT}"),
            footnote: QUESTIONS_FOOTNOTE.to_string(),
            limit_words: (box_shown && at_limit).then(|| QUESTION_LIMIT_WORDS.to_string()),
            settings_hint: (ready && settings.enabled && !settings.questions)
                .then(|| QUESTIONS_SETTINGS_HINT.to_string()),
            suggestions: if box_shown && asked == 0 {
                self.kept_suggestions(conversation)
            } else {
                Vec::new()
            },
            draft: qa.map(|qa| qa.draft.clone()).unwrap_or_default(),
            asked,
            entries: qa.map(|qa| qa.entries.clone()).unwrap_or_default(),
        }
    }

    pub fn details(&self, conversation: &ConversationId) -> Option<&SummaryDetails> {
        match self.state(conversation) {
            State::Confirming { details, .. }
            | State::Loading { details, .. }
            | State::Ready { details, .. } => Some(details),
            _ => None,
        }
    }
}

/// How one message bears on the reader, kept so the fact can be worked out
/// again over any subset that is sent.
#[derive(Clone, Debug)]
struct EntryAddressing {
    id: String,
    /// The reader wrote it.
    by_reader: bool,
    /// It @mentions the reader, names them as a whole word, or uses @here or
    /// @channel (never true for the reader's own message).
    mentions: bool,
    /// The messages it replies to or whose thread it is in.
    replies_to: Vec<String>,
}

/// Whether any message among these addresses the reader: one that mentions
/// them, or replies to a message of the reader's that is also among these.
fn addressed_among(among: &[EntryAddressing]) -> bool {
    let readers: HashSet<&str> = among
        .iter()
        .filter(|item| item.by_reader)
        .map(|item| item.id.as_str())
        .collect();
    among.iter().any(|item| {
        !item.by_reader
            && (item.mentions
                || item
                    .replies_to
                    .iter()
                    .any(|target| readers.contains(target.as_str())))
    })
}

struct BuiltRequest {
    request: SummaryRequest,
    /// How each message of the request bears on the reader, in the same order.
    addressing: Vec<EntryAddressing>,
    /// The time of each message of the request, in the same order.
    times: Vec<Option<i64>>,
    /// The message id of each message of the request, in the same order.
    ids: Vec<String>,
    /// Messages in the window that may travel, before the caps.
    count: usize,
    people: usize,
    /// The newest message number among those kept.
    newest_id: Option<u64>,
}

/// The newest half of a request's messages and of its characters, whichever is
/// smaller: always a subset of what was confirmed. Also says how many of the
/// oldest were dropped.
fn newest_half(mut request: SummaryRequest) -> (SummaryRequest, usize) {
    let before = request.entries.len();
    let keep = (before / 2).max(1);
    request.entries.drain(..before - keep);
    let limit = CHARACTER_CAP / 2;
    let mut text_len: usize = request.entries.iter().map(entry_characters).sum();
    while text_len > limit && request.entries.len() > 1 {
        text_len -= entry_characters(&request.entries[0]);
        request.entries.remove(0);
    }
    let dropped = before - request.entries.len();
    (request, dropped)
}

/// The person's local time, as the summary should name it.
pub fn local_time_words(timestamp_ms: i64) -> String {
    Local
        .timestamp_millis_opt(timestamp_ms)
        .single()
        .map(|time| time.format("%b %-d, %-I:%M %p").to_string())
        .unwrap_or_default()
}

/// Whether this message would be sent if it falls inside the span: the span
/// reader counts only these against the cap.
pub fn would_travel(conversation: &ConversationId, entry: &SpanEntry) -> bool {
    may_travel(conversation, entry) && transcript_entry(entry).is_some()
}

/// Whether a message of the span may travel at all: not exploding, not
/// for a restricted bot, not a system event, not another conversation's, not a
/// send that never completed, and not empty (a deletion or a reaction).
fn may_travel(conversation: &ConversationId, entry: &SpanEntry) -> bool {
    let record = &entry.record;
    !entry.exploding
        && record.bot_username.is_none()
        && record.event.is_none()
        && record.conversation_id == *conversation
        && record.send_state == MessageSendState::Sent
}

/// Whether a message is inside the window it was read for. A window from the
/// read point has no times; a time window never takes a message whose time is
/// unknown, one before its start, or one at or after its end. The reader
/// applies the same rule first; this is the second fence.
fn inside_window(window: &Window, bounds: &Bounds, entry: &SpanEntry) -> bool {
    !window.is_time_window()
        || entry
            .record
            .timestamp_ms
            .is_some_and(|time| bounds.contains(time))
}

/// Whether a message is no newer than the fence set for a re-read of an open
/// question (none set: every message passes). A message whose number cannot
/// be read is not passed when there is a fence.
fn within_fence(fence: Option<u64>, entry: &SpanEntry) -> bool {
    fence.is_none_or(|newest| {
        entry
            .record
            .id
            .0
            .parse::<u64>()
            .is_ok_and(|id| id <= newest)
    })
}

fn transcript_entry(entry: &SpanEntry) -> Option<TranscriptEntry> {
    let record = &entry.record;
    // The words travel exactly as written (no trimming), so what the service
    // reads is what the person sent.
    let text = match record.source_text.as_deref() {
        Some(source) if !source.trim().is_empty() => source.to_string(),
        _ => message_text(record),
    };
    let attachments: Vec<String> = record
        .attachments
        .iter()
        .map(|attachment| attachment.name.clone())
        .filter(|name| !name.is_empty())
        .collect();
    if text.is_empty() && attachments.is_empty() {
        return None;
    }
    Some(TranscriptEntry {
        from: entry.author_username.clone(),
        time: record
            .timestamp_ms
            .map(local_time_words)
            .unwrap_or_default(),
        text,
        attachments,
        reply: record.reply_to.is_some() || record.thread_root_id.is_some(),
    })
}

/// Characters (not bytes) of one entry: its text and attachment names.
fn entry_characters(entry: &TranscriptEntry) -> usize {
    entry.text.chars().count()
        + entry
            .attachments
            .iter()
            .map(|name| name.chars().count())
            .sum::<usize>()
}

fn people_in(entries: &[TranscriptEntry]) -> usize {
    entries
        .iter()
        .map(|entry| entry.from.as_str())
        .collect::<HashSet<_>>()
        .len()
}

/// Builds what travels from a loaded span: the allowed messages inside the
/// window, oldest first, cut to the newest `MESSAGE_CAP` and about
/// `CHARACTER_CAP` characters.
fn build_request(
    conversation: &ConversationId,
    span: &LoadedSpan,
    window: &Window,
    bounds: &Bounds,
    fence: Option<u64>,
) -> BuiltRequest {
    type Kept = (
        Option<i64>,
        Option<u64>,
        String,
        TranscriptEntry,
        EntryAddressing,
    );
    let mut kept: Vec<Kept> = span
        .entries
        .iter()
        .filter(|entry| inside_window(window, bounds, entry))
        .filter(|entry| within_fence(fence, entry))
        .filter(|entry| may_travel(conversation, entry))
        .filter_map(|entry| {
            transcript_entry(entry).map(|item| {
                let addressing = addressing_of(span, entry, &item);
                (
                    entry.record.timestamp_ms,
                    entry.record.id.0.parse::<u64>().ok(),
                    entry.record.id.0.clone(),
                    item,
                    addressing,
                )
            })
        })
        .collect();
    let count = kept.len();
    if kept.len() > MESSAGE_CAP {
        kept.drain(..kept.len() - MESSAGE_CAP);
    }
    let mut text_len: usize = kept
        .iter()
        .map(|(_, _, _, entry, _)| entry_characters(entry))
        .sum();
    while text_len > CHARACTER_CAP && kept.len() > 1 {
        text_len -= entry_characters(&kept[0].3);
        kept.remove(0);
    }
    let newest_id = kept.iter().filter_map(|(_, id, _, _, _)| *id).max();
    let ids: Vec<String> = kept.iter().map(|(_, _, id, _, _)| id.clone()).collect();
    // Worked out over exactly what leaves: a message the caps cut, or a
    // message of the reader's that was cut, no longer counts.
    let addressing: Vec<EntryAddressing> = kept.iter().map(|item| item.4.clone()).collect();
    let addressed_to_you = addressed_among(&addressing);
    let (times, entries): (Vec<_>, Vec<_>) = kept
        .into_iter()
        .map(|(time, _, _, entry, _)| (time, entry))
        .unzip();
    // Counted over what leaves, after the cuts, so the confirm step's
    // "from P people" names only people whose messages are sent.
    let people = people_in(&entries);
    BuiltRequest {
        request: SummaryRequest {
            viewer_username: span.viewer_username.clone(),
            entries,
            addressed_to_you,
        },
        addressing,
        times,
        ids,
        count,
        people,
        newest_id,
    }
}

/// Whether a message of the span was written by the reader.
fn is_the_reader(span: &LoadedSpan, entry: &SpanEntry) -> bool {
    !span.viewer_username.is_empty()
        && entry
            .author_username
            .eq_ignore_ascii_case(&span.viewer_username)
}

/// How a message bears on the reader: whether the reader wrote it, whether its
/// words @mention them, name their username as a whole word in any case, or
/// use @here or @channel (never for the reader's own message), and which
/// messages it replies to.
fn addressing_of(span: &LoadedSpan, entry: &SpanEntry, item: &TranscriptEntry) -> EntryAddressing {
    let record = &entry.record;
    let by_reader = is_the_reader(span, entry);
    let mentions = !by_reader && {
        let text = item.text.to_lowercase();
        contains_whole_word(&text, &span.viewer_username.to_lowercase())
            || contains_whole_word(&text, "@here")
            || contains_whole_word(&text, "@channel")
    };
    EntryAddressing {
        id: record.id.0.clone(),
        by_reader,
        mentions,
        replies_to: [record.reply_to.as_ref(), record.thread_root_id.as_ref()]
            .into_iter()
            .flatten()
            .map(|id| id.0.clone())
            .collect(),
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Whether `needle` occurs in `haystack` with no letter, digit or underscore
/// touching either end of it. Both are already lowercase.
fn contains_whole_word(haystack: &str, needle: &str) -> bool {
    let Some(first) = needle.chars().next() else {
        return false;
    };
    let mut start = 0;
    while let Some(found) = haystack[start..].find(needle) {
        let at = start + found;
        let end = at + needle.len();
        let before_ok = haystack[..at]
            .chars()
            .next_back()
            .is_none_or(|c| !is_word_char(c));
        let after_ok = haystack[end..]
            .chars()
            .next()
            .is_none_or(|c| !is_word_char(c));
        if before_ok && after_ok {
            return true;
        }
        start = at + first.len_utf8();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::ids::{MessageId, UserId};
    use crate::domain::message::MessageFragment;

    const CONV: &str = "conv-test-1";

    fn conv() -> ConversationId {
        ConversationId::new(CONV)
    }

    fn record(id: u64, author: &str, text: &str) -> MessageRecord {
        MessageRecord {
            id: MessageId::new(id.to_string()),
            conversation_id: conv(),
            author_id: UserId::new(author),
            bot_username: None,
            reply_to: None,
            thread_root_id: None,
            timestamp_ms: Some(1_765_000_000_000 + id as i64 * 60_000),
            event: None,
            link_previews: Vec::new(),
            permalink: String::new(),
            fragments: vec![MessageFragment::Text(text.into())],
            source_text: Some(text.into()),
            attachments: Vec::new(),
            reactions: Vec::new(),
            thread_reply_count: 0,
            send_state: MessageSendState::Sent,
            edited: None,
        }
    }

    fn entry(id: u64, author: &str, text: &str) -> SpanEntry {
        SpanEntry {
            record: record(id, author, text),
            author_username: author.into(),
            exploding: false,
        }
    }

    fn span(entries: Vec<SpanEntry>) -> LoadedSpan {
        LoadedSpan {
            viewer_username: "robin".into(),
            entries,
            complete: true,
        }
    }

    fn ready_dont_ask() -> CatchUpSettings {
        let mut settings = CatchUpSettings {
            enabled: true,
            assistant_ready: true,
            ..Default::default()
        };
        settings.dont_ask.insert(CONV.into());
        settings
    }

    fn summary(text: &str) -> Summary {
        Summary {
            text: text.into(),
            service_name: "Claude".into(),
        }
    }

    fn dispatched(controller: &mut CatchUpController, settings: &CatchUpSettings) -> u64 {
        let Step::LoadSpan { attempt } = controller.click(settings, &conv()) else {
            panic!("expected a load");
        };
        match controller.span_loaded(
            settings,
            &conv(),
            attempt,
            Ok(span(vec![entry(1, "alice", "hi"), entry(2, "bob", "yo")])),
        ) {
            Step::Dispatch { attempt, .. } => attempt,
            other => panic!("expected a dispatch, got {other:?}"),
        }
    }

    #[test]
    fn a_connection_failure_is_retried_once_then_shown() {
        let mut controller = CatchUpController::new("Claude");
        let settings = ready_dont_ask();
        let attempt = dispatched(&mut controller, &settings);
        let step = controller.finished(
            &settings,
            &conv(),
            attempt,
            Err(SummarizeError::Unreachable),
        );
        assert!(matches!(step, Step::Dispatch { attempt: a, .. } if a == attempt));
        assert!(matches!(controller.panel(&conv()), Panel::Working));
        let step = controller.finished(
            &settings,
            &conv(),
            attempt,
            Err(SummarizeError::Unreachable),
        );
        assert!(matches!(step, Step::Nothing));
        assert!(matches!(
            controller.panel(&conv()),
            Panel::Failed(SummarizeError::Unreachable)
        ));
    }

    #[test]
    fn other_failures_are_not_retried() {
        for error in [
            SummarizeError::TimedOut,
            SummarizeError::Busy,
            SummarizeError::Other,
            SummarizeError::NotInstalled,
            SummarizeError::NotSignedIn,
            SummarizeError::UsageLimit,
            SummarizeError::Declined,
            SummarizeError::CouldNotAnswer(403),
            SummarizeError::CouldNotAnswer(404),
        ] {
            let mut controller = CatchUpController::new("Claude");
            let settings = ready_dont_ask();
            let attempt = dispatched(&mut controller, &settings);
            assert!(matches!(
                controller.finished(&settings, &conv(), attempt, Err(error.clone())),
                Step::Nothing
            ));
            assert!(matches!(controller.panel(&conv()), Panel::Failed(e) if e == error));
        }
    }

    /// Leaving while the summary is being written keeps it; the result
    /// is filed with its conversation and the next click shows it with no
    /// new request.
    #[test]
    fn a_summary_finished_after_leaving_is_kept_for_the_return() {
        let mut controller = CatchUpController::new("Claude");
        let settings = ready_dont_ask();
        let attempt = dispatched(&mut controller, &settings);
        controller.left(&conv());
        assert!(controller.in_progress(&conv()));
        controller.finished(&settings, &conv(), attempt, Ok(summary("- kept")));
        assert!(matches!(
            controller.click(&settings, &conv()),
            Step::Nothing
        ));
        assert!(matches!(controller.panel(&conv()), Panel::Ready(_)));
        controller.left(&conv());
        assert!(matches!(controller.panel(&conv()), Panel::Ready(_)));
    }

    /// A span that arrives after the person left while it was being
    /// gathered never becomes a question asked while they were away.
    #[test]
    fn a_span_that_arrives_after_leaving_is_dropped() {
        let mut controller = CatchUpController::new("Claude");
        let settings = CatchUpSettings {
            enabled: true,
            assistant_ready: true,
            ..Default::default()
        };
        let Step::LoadSpan { attempt } = controller.click(&settings, &conv()) else {
            panic!("expected a load");
        };
        controller.left(&conv());
        let step = controller.span_loaded(
            &settings,
            &conv(),
            attempt,
            Ok(span(vec![entry(1, "alice", "hi")])),
        );
        assert!(matches!(step, Step::Nothing));
        assert!(matches!(controller.panel(&conv()), Panel::Hidden));
    }

    /// "Try again" repeats the window that failed, with its start and end,
    /// and a window with nothing in it says so.
    #[test]
    fn try_again_repeats_the_chosen_window_and_empty_windows_are_said() {
        let mut controller = CatchUpController::new("Claude");
        let settings = ready_dont_ask();
        let Step::LoadSpan { attempt } = controller.click(&settings, &conv()) else {
            panic!("expected a load");
        };
        controller.span_loaded(&settings, &conv(), attempt, Ok(span(Vec::new())));
        assert!(matches!(controller.panel(&conv()), Panel::Empty));
        assert_eq!(
            controller.empty_window(&conv()),
            Some(Window::SinceLastRead)
        );

        let now = 1_765_000_000_000;
        let Step::LoadSpan { attempt } =
            controller.choose_window(&settings, &conv(), Window::LastHour, now)
        else {
            panic!("expected a load");
        };
        controller.span_loaded(&settings, &conv(), attempt, Ok(span(Vec::new())));
        assert_eq!(controller.empty_window(&conv()), Some(Window::LastHour));

        let Step::LoadSpan { attempt } =
            controller.choose_window(&settings, &conv(), Window::Last24Hours, now)
        else {
            panic!("expected a load");
        };
        assert_eq!(controller.empty_window(&conv()), None);
        let chosen = controller.span_window(&conv(), attempt).unwrap();
        controller.span_loaded(
            &settings,
            &conv(),
            attempt,
            Ok(LoadedSpan {
                complete: false,
                ..span(Vec::new())
            }),
        );
        assert!(matches!(controller.panel(&conv()), Panel::Failed(_)));
        let Step::LoadSpan { attempt } = controller.try_again(&settings, &conv()) else {
            panic!("expected a load");
        };
        assert_eq!(controller.span_window(&conv(), attempt), Some(chosen));
    }

    /// "from P people" counts only people whose messages are sent.
    #[test]
    fn people_are_counted_over_what_is_sent() {
        let mut entries: Vec<SpanEntry> = (1..=5)
            .map(|id| entry(id, &format!("early{id}"), "old"))
            .collect();
        entries.extend(
            (6..=6 + MESSAGE_CAP as u64)
                .map(|id| entry(id, if id % 2 == 0 { "alice" } else { "bob" }, "new")),
        );
        let built = build_request(
            &conv(),
            &span(entries),
            &Window::SinceLastRead,
            &NO_BOUNDS,
            None,
        );
        assert_eq!(built.request.entries.len(), MESSAGE_CAP);
        assert_eq!(built.people, 2);
    }

    /// The window's resend check: only the attempt still being written.
    #[test]
    fn is_loading_names_only_the_current_attempt() {
        let mut controller = CatchUpController::new("Claude");
        let settings = ready_dont_ask();
        let attempt = dispatched(&mut controller, &settings);
        assert!(controller.is_loading(&conv(), attempt));
        assert!(!controller.is_loading(&conv(), attempt + 1));
        controller.settings_changed(&CatchUpSettings::default());
        assert!(!controller.is_loading(&conv(), attempt));
    }

    /// A service fault is sent once more, then shown.
    #[test]
    fn a_service_fault_is_retried_once_then_shown() {
        let mut controller = CatchUpController::new("Claude");
        let settings = ready_dont_ask();
        let attempt = dispatched(&mut controller, &settings);
        let step = controller.finished(
            &settings,
            &conv(),
            attempt,
            Err(SummarizeError::ServiceError),
        );
        assert!(matches!(step, Step::Dispatch { .. }));
        let step = controller.finished(
            &settings,
            &conv(),
            attempt,
            Err(SummarizeError::ServiceError),
        );
        assert!(matches!(step, Step::Nothing));
        assert!(matches!(
            controller.panel(&conv()),
            Panel::Failed(SummarizeError::ServiceError)
        ));
    }

    /// Too large is re-cut to the newest half of what was confirmed, sent
    /// once more, and the details say what the summary covers.
    #[test]
    fn too_large_is_recut_to_the_newest_half_once() {
        let mut controller = CatchUpController::new("Claude");
        let settings = ready_dont_ask();
        let Step::LoadSpan { attempt } = controller.click(&settings, &conv()) else {
            panic!("expected a load");
        };
        let entries: Vec<_> = (1..=10)
            .map(|id| entry(id, "alice", &format!("line {id}")))
            .collect();
        let Step::Dispatch { request: first, .. } =
            controller.span_loaded(&settings, &conv(), attempt, Ok(span(entries)))
        else {
            panic!("expected a dispatch");
        };
        assert_eq!(first.entries.len(), 10);
        let Step::Dispatch {
            request: second, ..
        } = controller.finished(&settings, &conv(), attempt, Err(SummarizeError::TooLarge))
        else {
            panic!("expected the re-cut to be sent");
        };
        assert_eq!(second.entries.len(), 5);
        assert!(second.entries.iter().all(|e| first.entries.contains(e)));
        assert_eq!(second.entries[0].text, "line 6");
        assert_eq!(controller.details(&conv()).unwrap().covered, 5);
        assert_eq!(controller.details(&conv()).unwrap().count, 10);
        assert!(matches!(
            controller.finished(&settings, &conv(), attempt, Err(SummarizeError::TooLarge)),
            Step::Nothing
        ));
        assert!(matches!(
            controller.panel(&conv()),
            Panel::Failed(SummarizeError::TooLarge)
        ));
    }

    fn addressed(entries: Vec<SpanEntry>) -> bool {
        let built = build_request(
            &conv(),
            &span(entries),
            &Window::SinceLastRead,
            &NO_BOUNDS,
            None,
        );
        built.request.addressed_to_you
    }

    #[test]
    fn the_reader_naming_themselves_or_using_here_does_not_address_them() {
        assert!(!addressed(vec![entry(1, "robin", "robin here, @robin")]));
        assert!(!addressed(vec![entry(1, "alice", "here is the plan")]));
        assert!(addressed(vec![entry(1, "alice", "@here standup")]));
        assert!(addressed(vec![entry(1, "alice", "Thanks, ROBIN!")]));
        assert!(!addressed(vec![entry(1, "alice", "robinson shipped it")]));
    }

    #[test]
    fn a_reply_in_a_thread_the_reader_started_addresses_them() {
        let own = entry(1, "robin", "Shall we ship Friday?");
        let mut reply = entry(2, "alice", "Yes");
        reply.record.thread_root_id = Some(MessageId::new("1"));
        assert!(addressed(vec![own.clone(), reply]));
        let mut elsewhere = entry(2, "alice", "Yes");
        elsewhere.record.thread_root_id = Some(MessageId::new("9"));
        assert!(!addressed(vec![own, elsewhere]));
    }

    #[test]
    fn a_message_cut_by_the_caps_no_longer_addresses_the_reader() {
        // The fact is worked out over what travels, after the cuts.
        let mut entries = vec![entry(1, "alice", "@robin please review")];
        for n in 2..=(MESSAGE_CAP as u64 + 1) {
            entries.push(entry(n, "alice", "plain"));
        }
        assert!(!addressed(entries));
    }

    #[test]
    fn the_recut_works_the_fact_out_again_over_what_is_sent() {
        /// The fact of the first send and of the recut, for ten messages.
        fn first_and_recut(entries: Vec<SpanEntry>) -> (bool, bool, bool) {
            let mut controller = CatchUpController::new("Claude");
            let settings = ready_dont_ask();
            let Step::LoadSpan { attempt } = controller.click(&settings, &conv()) else {
                panic!("expected a load");
            };
            let Step::Dispatch { request: first, .. } =
                controller.span_loaded(&settings, &conv(), attempt, Ok(span(entries)))
            else {
                panic!("expected a dispatch");
            };
            let Step::Dispatch {
                request: second, ..
            } = controller.finished(&settings, &conv(), attempt, Err(SummarizeError::TooLarge))
            else {
                panic!("expected the re-cut to be sent");
            };
            assert_eq!(second.entries.len(), 5);
            (
                first.addressed_to_you,
                second.addressed_to_you,
                controller.details(&conv()).unwrap().addressed_to_you,
            )
        }
        let plain = |range: std::ops::RangeInclusive<u64>| -> Vec<SpanEntry> {
            range.map(|id| entry(id, "alice", "plain")).collect()
        };

        // A mention in a message the recut drops: true, then false.
        let mut entries = plain(1..=10);
        entries[0] = entry(1, "alice", "@robin please review");
        assert_eq!(first_and_recut(entries), (true, false, false));

        // A mention in a message the recut keeps: true, then true.
        let mut entries = plain(1..=10);
        entries[9] = entry(10, "alice", "@robin please review");
        assert_eq!(first_and_recut(entries), (true, true, true));

        // A reply to the reader's message, which the recut drops: the reply
        // no longer points at anything sent, so false.
        let mut entries = plain(1..=10);
        entries[0] = entry(1, "robin", "Shall we ship Friday?");
        entries[8].record.reply_to = Some(MessageId::new("1"));
        assert_eq!(first_and_recut(entries), (true, false, false));

        // A reply to the reader's message when both are kept: true.
        let mut entries = plain(1..=10);
        entries[5] = entry(6, "robin", "Shall we ship Friday?");
        entries[8].record.reply_to = Some(MessageId::new("6"));
        assert_eq!(first_and_recut(entries), (true, true, true));
    }

    #[test]
    fn a_reply_counts_only_when_the_readers_message_is_among_what_is_sent() {
        // The reader's message was cut by the message cap: the reply that
        // points at it no longer addresses the reader.
        let mut entries = vec![entry(1, "robin", "Shall we ship Friday?")];
        for n in 2..=(MESSAGE_CAP as u64 + 1) {
            entries.push(entry(n, "alice", "plain"));
        }
        entries.last_mut().unwrap().record.reply_to = Some(MessageId::new("1"));
        assert!(!addressed(entries));
    }

    #[test]
    fn the_recut_also_halves_the_characters() {
        let long = "x".repeat(CHARACTER_CAP / 4);
        let request = SummaryRequest {
            viewer_username: "robin".into(),
            entries: (0..4)
                .map(|n| TranscriptEntry {
                    from: "alice".into(),
                    time: String::new(),
                    text: format!("{n}{long}"),
                    attachments: Vec::new(),
                    reply: false,
                })
                .collect(),
            addressed_to_you: false,
        };
        let (cut, dropped) = newest_half(request);
        assert_eq!(dropped, 3);
        assert!(cut.text_len() <= CHARACTER_CAP / 2);
        assert!(cut.entries.last().unwrap().text.starts_with('3'));
    }

    #[test]
    fn a_kept_summary_shows_again_and_summarize_again_starts_fresh() {
        let mut controller = CatchUpController::new("Claude");
        let settings = ready_dont_ask();
        let attempt = dispatched(&mut controller, &settings);
        controller.finished(&settings, &conv(), attempt, Ok(summary("- hi")));
        assert!(matches!(controller.panel(&conv()), Panel::Ready(_)));
        let details = controller.details(&conv()).unwrap().clone();
        assert_eq!(details.count, 2);
        assert_eq!(details.people, 2);
        assert_eq!(details.covered, 2);
        assert_eq!(details.total_about, 2);
        assert_eq!(details.window, Window::SinceLastRead);
        // Another click only shows what is kept.
        assert!(matches!(
            controller.click(&settings, &conv()),
            Step::Nothing
        ));
        assert!(matches!(controller.panel(&conv()), Panel::Ready(_)));
        // Leaving and coming back keeps it; Summarize again starts over.
        controller.left(&conv());
        assert!(matches!(controller.panel(&conv()), Panel::Ready(_)));
        let step = controller.summarize_again(&settings, &conv(), 1_765_000_000_000);
        assert!(matches!(step, Step::LoadSpan { attempt: a } if a > attempt));
        assert!(controller.is_gathering(&conv()));
    }

    #[test]
    fn choosing_a_window_records_the_window_its_bounds_and_facts() {
        let mut controller = CatchUpController::new("Claude");
        let settings = ready_dont_ask();
        let Step::LoadSpan { attempt } = controller.click(&settings, &conv()) else {
            panic!()
        };
        assert_eq!(
            controller.span_window(&conv(), attempt),
            Some((Window::SinceLastRead, NO_BOUNDS))
        );
        controller.span_loaded(&settings, &conv(), attempt, Ok(span(Vec::new())));
        assert!(matches!(controller.panel(&conv()), Panel::Empty));
        let now = 1_765_000_000_000 + 10 * 60_000;
        let Step::LoadSpan { attempt } =
            controller.choose_window(&settings, &conv(), Window::Last24Hours, now)
        else {
            panic!()
        };
        let (window, bounds) = controller.span_window(&conv(), attempt).unwrap();
        assert_eq!(window, Window::Last24Hours);
        assert_eq!(bounds.until_ms, Some(now));
        controller.note_span_facts(
            &conv(),
            attempt,
            SpanFacts {
                approximate: true,
                total_about: Some(1_230),
                newest_message: Some(5_000),
                older_left_out: true,
            },
        );
        let step = controller.span_loaded(
            &settings,
            &conv(),
            attempt,
            Ok(span(vec![entry(1, "alice", "hi")])),
        );
        assert!(matches!(step, Step::Dispatch { .. }));
        let details = controller.details(&conv()).unwrap();
        assert!(details.approximate);
        assert!(details.older_left_out);
        assert_eq!(details.total_about, 1_230);
        // A time window counts from the newest message inside it, not the
        // newest the reader saw (5,000).
        assert_eq!(details.newest_message, Some(1));
        assert_eq!(details.window, Window::Last24Hours);
        assert_eq!(details.bounds, bounds);
        assert_eq!(details.first_ms, Some(1_765_000_000_000 + 60_000));
        assert!(!controller.is_gathering(&conv()));
        assert!(controller.in_progress(&conv()));
    }

    #[test]
    fn the_cap_keeps_the_newest_messages() {
        let entries: Vec<SpanEntry> = (1..=1_100)
            .map(|id| {
                entry(
                    id,
                    if id % 2 == 0 { "alice" } else { "bob" },
                    &format!("m{id}"),
                )
            })
            .collect();
        let built = build_request(
            &conv(),
            &span(entries),
            &Window::SinceLastRead,
            &NO_BOUNDS,
            None,
        );
        assert_eq!(built.count, 1_100);
        assert_eq!(built.people, 2);
        assert_eq!(built.request.entries.len(), MESSAGE_CAP);
        assert_eq!(built.request.entries[0].text, "m101");
        assert_eq!(built.request.entries.last().unwrap().text, "m1100");

        let long: Vec<SpanEntry> = (1..=30)
            .map(|id| entry(id, "alice", &"x".repeat(25_000)))
            .collect();
        let built = build_request(
            &conv(),
            &span(long),
            &Window::SinceLastRead,
            &NO_BOUNDS,
            None,
        );
        assert_eq!(built.request.entries.len(), 10);
        assert!(built.request.text_len() <= CHARACTER_CAP);
    }

    #[test]
    fn only_messages_that_may_travel_do() {
        let mut pending = entry(3, "alice", "not yet sent");
        pending.record.send_state = MessageSendState::Pending;
        let mut other = entry(4, "alice", "elsewhere");
        other.record.conversation_id = ConversationId::new("conv-other");
        let mut exploding = entry(5, "alice", "boom");
        exploding.exploding = true;
        let mut bot = entry(6, "alice", "bot only");
        bot.record.bot_username = Some("bot".into());
        let mut deleted = entry(7, "alice", "");
        deleted.record.source_text = None;
        deleted.record.fragments.clear();
        let mut reply = entry(8, "bob", "answer");
        reply.record.reply_to = Some(MessageId::new("1"));
        let built = build_request(
            &conv(),
            &span(vec![
                entry(1, "alice", "kept"),
                pending,
                other,
                exploding,
                bot,
                deleted,
                reply,
            ]),
            &Window::SinceLastRead,
            &NO_BOUNDS,
            None,
        );
        let texts: Vec<&str> = built
            .request
            .entries
            .iter()
            .map(|entry| entry.text.as_str())
            .collect();
        assert_eq!(texts, ["kept", "answer"]);
        assert!(built.request.entries[1].reply);
        assert!(!built.request.entries[0].reply);
        assert_eq!(built.people, 2);
        assert!(built.times.iter().all(Option::is_some));
    }

    #[test]
    fn stale_span_and_cancel_while_gathering() {
        let mut controller = CatchUpController::new("Claude");
        let settings = ready_dont_ask();
        let Step::LoadSpan { attempt } = controller.click(&settings, &conv()) else {
            panic!()
        };
        controller.cancel(&conv());
        assert!(matches!(controller.panel(&conv()), Panel::Hidden));
        let step = controller.span_loaded(
            &settings,
            &conv(),
            attempt,
            Ok(span(vec![entry(1, "alice", "hi")])),
        );
        assert!(
            matches!(step, Step::Nothing),
            "a cancelled gather never sends"
        );
        assert!(matches!(controller.panel(&conv()), Panel::Hidden));
    }

    #[test]
    fn losing_the_assistant_keeps_a_summary_but_drops_work_in_progress() {
        let mut controller = CatchUpController::new("Claude");
        let mut settings = ready_dont_ask();
        let attempt = dispatched(&mut controller, &settings);
        controller.finished(&settings, &conv(), attempt, Ok(summary("- kept")));
        let other = ConversationId::new("conv-2");
        settings.dont_ask.insert("conv-2".into());
        let Step::LoadSpan { .. } = controller.click(&settings, &other) else {
            panic!()
        };
        settings.set_assistant_ready(false);
        controller.settings_changed(&settings);
        assert!(matches!(controller.panel(&conv()), Panel::Ready(_)));
        assert!(matches!(controller.panel(&other), Panel::Hidden));
        settings.set_enabled(false);
        controller.settings_changed(&settings);
        assert!(matches!(controller.panel(&conv()), Panel::Hidden));
    }

    #[test]
    fn local_time_words_are_short() {
        let words = local_time_words(1_765_000_000_000);
        assert!(words.contains(':'));
        assert!(words.len() < 24, "{words}");
        assert_eq!(local_time_words(i64::MAX), "");
    }

    #[test]
    fn a_send_long_after_the_question_reads_the_messages_again() {
        let mut controller = CatchUpController::new("Claude");
        let mut settings = ready_dont_ask();
        settings.dont_ask.clear();
        let Step::LoadSpan { attempt } = controller.click(&settings, &conv()) else {
            panic!()
        };
        controller.span_loaded(
            &settings,
            &conv(),
            attempt,
            Ok(span(vec![entry(1, "alice", "hi"), entry(2, "bob", "yo")])),
        );
        assert!(matches!(controller.panel(&conv()), Panel::Confirm(_)));
        if let Some(State::Confirming { gathered, .. }) = controller.states.get_mut(&conv()) {
            *gathered -= CONFIRM_FRESH_FOR + std::time::Duration::from_secs(1);
        }
        let step = controller.send(&mut settings, &conv(), false);
        assert!(matches!(step, Step::LoadSpan { .. }), "gathered again");
        assert!(matches!(controller.panel(&conv()), Panel::Working));
    }

    /// From the read point, the re-read after a stale Send never includes a
    /// message newer than the newest one the question counted, even with
    /// "Don't ask again" ticked at that Send (so nothing unconfirmed leaves).
    #[test]
    fn a_stale_send_never_adds_messages_newer_than_the_question() {
        for noted in [None, Some(2)] {
            let mut controller = CatchUpController::new("Claude");
            let mut settings = ready_dont_ask();
            settings.dont_ask.clear();
            let Step::LoadSpan { attempt } = controller.click(&settings, &conv()) else {
                panic!()
            };
            if let Some(newest) = noted {
                controller.note_span_facts(
                    &conv(),
                    attempt,
                    SpanFacts {
                        newest_message: Some(newest),
                        ..SpanFacts::default()
                    },
                );
            }
            controller.span_loaded(
                &settings,
                &conv(),
                attempt,
                Ok(span(vec![entry(1, "alice", "hi"), entry(2, "bob", "yo")])),
            );
            controller.expire_question_for_test(&conv());
            let Step::LoadSpan { attempt: again } = controller.send(&mut settings, &conv(), true)
            else {
                panic!("the messages are read again")
            };
            // Saved only once a run is dispatched, not at the Send.
            assert!(!settings.dont_ask.contains(CONV));
            let step = controller.span_loaded(
                &settings,
                &conv(),
                again,
                Ok(span(vec![
                    entry(1, "alice", "hi"),
                    entry(2, "bob", "yo"),
                    entry(3, "alice", "arrived after the question"),
                ])),
            );
            let Step::Dispatch { request, .. } = step else {
                panic!("don't-ask goes straight to the summary, got {step:?}")
            };
            assert!(controller.take_dont_ask_to_save(&conv()));
            let texts: Vec<&str> = request
                .entries
                .iter()
                .map(|entry| entry.text.as_str())
                .collect();
            assert_eq!(texts, ["hi", "yo"], "{noted:?}");
        }
    }

    /// A real build waits half a second before a Send counts, with no setup
    /// by the window; only test builds start at none.
    #[test]
    fn a_real_build_starts_with_the_half_second_wait() {
        assert_eq!(initial_send_after(false), SEND_AFTER_ON_SCREEN);
        assert_eq!(SEND_AFTER_ON_SCREEN, std::time::Duration::from_millis(500));
        assert_eq!(initial_send_after(true), std::time::Duration::ZERO);
    }

    fn ask_since_last_read(
        controller: &mut CatchUpController,
        settings: &CatchUpSettings,
        point: &str,
        loader_newest: u64,
        entries: Vec<SpanEntry>,
    ) {
        let Step::LoadSpan { attempt } = controller.click(settings, &conv()) else {
            panic!()
        };
        controller.note_point(&conv(), attempt, Some(MessageId::new(point)));
        controller.note_span_facts(
            &conv(),
            attempt,
            SpanFacts {
                newest_message: Some(loader_newest),
                ..SpanFacts::default()
            },
        );
        controller.span_loaded(settings, &conv(), attempt, Ok(span(entries)));
        assert!(matches!(controller.panel(&conv()), Panel::Confirm(_)));
        controller.expire_question_for_test(&conv());
    }

    /// A stale Send reads exactly the range the question counted: the read
    /// point stored with it (not the current one) up to the newest message it
    /// counted, so messages that arrived or were marked unread since are
    /// neither read nor counted against the cap.
    #[test]
    fn a_stale_send_reads_the_range_the_question_counted() {
        let mut controller = CatchUpController::new("Claude");
        let mut settings = ready_dont_ask();
        settings.dont_ask.clear();
        ask_since_last_read(
            &mut controller,
            &settings,
            "10",
            12,
            vec![entry(11, "alice", "hi"), entry(12, "bob", "yo")],
        );
        let Step::LoadSpan { attempt } = controller.send(&mut settings, &conv(), true) else {
            panic!("the messages are read again")
        };
        assert_eq!(
            controller.span_range(&conv(), attempt),
            SpanRange {
                point: Some(MessageId::new("10")),
                at_or_before: Some(MessageId::new("12")),
                approximate: Some(false),
            }
        );
        // A first read has no stored range.
        assert_eq!(
            controller.span_range(&conv(), attempt + 1),
            SpanRange::default()
        );
    }

    /// After a re-read, "new since this summary" counts from the newest
    /// message actually sent, not the loader's newest; and what was counted
    /// and found again unchanged goes out unasked with "Don't ask again".
    #[test]
    fn a_stale_re_read_marks_the_newest_message_sent() {
        let mut controller = CatchUpController::new("Claude");
        let mut settings = ready_dont_ask();
        settings.dont_ask.clear();
        // Message 13 (a reaction, say) was the loader's newest but not sent.
        let sent = vec![entry(11, "alice", "hi"), entry(12, "bob", "yo")];
        ask_since_last_read(&mut controller, &settings, "10", 13, sent.clone());
        let Step::LoadSpan { attempt } = controller.send(&mut settings, &conv(), true) else {
            panic!()
        };
        controller.note_span_facts(
            &conv(),
            attempt,
            SpanFacts {
                newest_message: Some(13),
                ..SpanFacts::default()
            },
        );
        let step = controller.span_loaded(&settings, &conv(), attempt, Ok(span(sent)));
        assert!(matches!(step, Step::Dispatch { .. }), "{step:?}");
        assert_eq!(
            controller.details(&conv()).unwrap().newest_message,
            Some(12)
        );
    }

    /// If the re-read finds something other than what the question counted,
    /// the question is asked again, even with "Don't ask again" ticked.
    #[test]
    fn a_stale_re_read_that_differs_is_asked_again() {
        for changed in [
            vec![entry(11, "alice", "hi")],
            vec![entry(11, "alice", "hi"), entry(12, "bob", "edited")],
            vec![
                entry(9, "carol", "older"),
                entry(11, "alice", "hi"),
                entry(12, "bob", "yo"),
            ],
        ] {
            let mut controller = CatchUpController::new("Claude");
            let mut settings = ready_dont_ask();
            settings.dont_ask.clear();
            ask_since_last_read(
                &mut controller,
                &settings,
                "10",
                12,
                vec![entry(11, "alice", "hi"), entry(12, "bob", "yo")],
            );
            let Step::LoadSpan { attempt } = controller.send(&mut settings, &conv(), true) else {
                panic!()
            };
            // The tick is not saved: nothing was dispatched.
            assert!(!settings.dont_ask.contains(CONV));
            let step = controller.span_loaded(&settings, &conv(), attempt, Ok(span(changed)));
            assert!(!controller.take_dont_ask_to_save(&conv()));
            assert!(matches!(step, Step::Nothing), "asked again, got {step:?}");
            assert!(matches!(controller.panel(&conv()), Panel::Confirm(_)));
        }
    }

    /// In a time window, "new since this summary" counts from the newest
    /// message inside the window.
    #[test]
    fn a_time_window_counts_new_messages_from_the_newest_inside_it() {
        let mut controller = CatchUpController::new("Claude");
        let settings = ready_dont_ask();
        let now = 1_765_000_000_000 + 6 * 60_000;
        let Step::LoadSpan { attempt } =
            controller.choose_window(&settings, &conv(), Window::LastHour, now)
        else {
            panic!()
        };
        // Facts say a newer message (9) was read, outside the window's end.
        controller.note_span_facts(
            &conv(),
            attempt,
            SpanFacts {
                newest_message: Some(9),
                ..SpanFacts::default()
            },
        );
        controller.span_loaded(
            &settings,
            &conv(),
            attempt,
            Ok(span(vec![
                entry(3, "alice", "inside"),
                entry(4, "bob", "also inside"),
                entry(9, "bob", "after the end"),
            ])),
        );
        assert_eq!(controller.details(&conv()).unwrap().newest_message, Some(4));
    }

    /// Choosing a window while the question is open replaces it; closing the
    /// panel on "nothing found" forgets that answer.
    #[test]
    fn nothing_found_is_forgotten_when_the_panel_is_opened_afresh() {
        let mut controller = CatchUpController::new("Claude");
        let settings = ready_dont_ask();
        let Step::LoadSpan { attempt } = controller.click(&settings, &conv()) else {
            panic!()
        };
        controller.span_loaded(&settings, &conv(), attempt, Ok(span(Vec::new())));
        assert!(matches!(controller.panel(&conv()), Panel::Empty));
        controller.forget_empty(&conv());
        assert!(matches!(controller.panel(&conv()), Panel::Hidden));
        assert!(matches!(
            controller.click(&settings, &conv()),
            Step::LoadSpan { .. }
        ));
    }
}

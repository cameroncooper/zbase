//! The state of Catch me up for each conversation, as a plain state machine
//! with no I/O: the window feeds it clicks, loaded spans and finished
//! summaries, and it answers with the one next step the window may take.
//! `Step::Dispatch` is the only step after which anything may be handed to the
//! assistant (and so leave the computer); every other guard (feature off,
//! Claude Code not signed in, a second click, a stale result) ends in
//! `Step::Nothing`.
use std::collections::{HashMap, HashSet};

use chrono::{Local, TimeZone};

use crate::domain::ids::ConversationId;
use crate::domain::message::{MessageRecord, MessageSendState};
use crate::domain::message_preview::message_text;

use super::settings::CatchUpSettings;
use super::summarizer::{SummarizeError, Summary, SummaryRequest, TranscriptEntry};

/// The newest messages one summary carries.
pub const MESSAGE_CAP: usize = 400;
/// About this many characters of text, whichever cap comes first.
pub const CHARACTER_CAP: usize = 100_000;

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
    /// The gap's size in message numbers when the cap stopped the read.
    pub total_about: Option<usize>,
    /// The newest message number read.
    pub newest_message: Option<u64>,
}

impl std::fmt::Debug for SpanPage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpanPage")
            .field("entries", &self.entries.len())
            .field("complete", &self.complete)
            .field("total_about", &self.total_about)
            .finish()
    }
}

/// The span could not be read at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpanError;

/// Which messages a summary covers: since last read, or one of the spans
/// offered for a conversation with nothing missed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpanChoice {
    SinceLastRead,
    Today,
    YesterdayAndToday,
    Last50,
}

/// What the window knows about a span when it arrives: whether the point was
/// approximate, how many messages the gap holds when the load stopped at the
/// cap, and the newest message number covered (for "N new since").
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpanFacts {
    pub approximate: bool,
    pub total_about: Option<usize>,
    pub newest_message: Option<u64>,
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
}

/// What the confirm step says before anything is sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Disclosure {
    pub count: usize,
    pub people: usize,
    pub since: Option<String>,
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
    OfferSpans,
}

/// The facts the panel draws beside a summary or a confirm step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SummaryDetails {
    pub count: usize,
    pub people: usize,
    pub since: Option<String>,
    /// How many of the gap's messages travel (the cap).
    pub covered: usize,
    pub total_about: usize,
    pub approximate: bool,
    pub newest_message: Option<u64>,
    pub choice: SpanChoice,
}

/// How long gathered messages stay fresh enough to send from the confirm step.
const CONFIRM_FRESH_FOR: std::time::Duration = std::time::Duration::from_secs(120);

#[derive(Clone, Debug)]
enum State {
    Idle,
    Gathering {
        attempt: u64,
        choice: SpanChoice,
        facts: SpanFacts,
    },
    Confirming {
        attempt: u64,
        request: SummaryRequest,
        details: SummaryDetails,
        /// When the messages were gathered; a Send long after reads them again.
        gathered: std::time::Instant,
    },
    Loading {
        attempt: u64,
        request: SummaryRequest,
        details: SummaryDetails,
        retried: bool,
    },
    Ready {
        summary: Summary,
        details: SummaryDetails,
    },
    Failed(SummarizeError),
    OfferSpans,
}

pub struct CatchUpController {
    service_name: String,
    states: HashMap<ConversationId, State>,
    next_attempt: u64,
    /// The span each conversation last asked for, so "Try again" repeats it.
    last_choice: HashMap<ConversationId, SpanChoice>,
    /// Conversations whose chosen span (Today, Yesterday and today, Last 50)
    /// held nothing to send, so the offer can say so.
    empty_choice: HashSet<ConversationId>,
}

impl CatchUpController {
    pub fn new(service_name: &str) -> Self {
        Self {
            service_name: service_name.to_string(),
            states: HashMap::new(),
            last_choice: HashMap::new(),
            empty_choice: HashSet::new(),
            next_attempt: 1,
        }
    }

    pub fn service_name(&self) -> &str {
        &self.service_name
    }

    fn state(&self, conversation: &ConversationId) -> &State {
        self.states.get(conversation).unwrap_or(&State::Idle)
    }

    fn set(&mut self, conversation: &ConversationId, state: State) {
        self.states.insert(conversation.clone(), state);
    }

    fn take_attempt(&mut self) -> u64 {
        let attempt = self.next_attempt;
        self.next_attempt += 1;
        attempt
    }

    /// Feature off: nothing is kept, nothing shows. Claude Code not found
    /// signed in: nothing starts (the control is hidden then, so this is only
    /// a click that was already on its way). Returns true when the caller may
    /// go on.
    fn gate(&mut self, settings: &CatchUpSettings, conversation: &ConversationId) -> bool {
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

    fn start(&mut self, conversation: &ConversationId, choice: SpanChoice) -> Step {
        let attempt = self.take_attempt();
        self.last_choice.insert(conversation.clone(), choice);
        self.empty_choice.remove(conversation);
        self.set(
            conversation,
            State::Gathering {
                attempt,
                choice,
                facts: SpanFacts::default(),
            },
        );
        Step::LoadSpan { attempt }
    }

    /// The Catch me up control, keystroke or palette entry.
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
            | State::OfferSpans => Step::Nothing,
            State::Idle | State::Failed(_) => self.start(conversation, SpanChoice::SinceLastRead),
        }
    }

    /// "Try again" after a failure: the same span the failed attempt read.
    pub fn try_again(&mut self, settings: &CatchUpSettings, conversation: &ConversationId) -> Step {
        if !self.gate(settings, conversation) {
            return Step::Nothing;
        }
        match self.state(conversation) {
            State::Failed(_) => {
                let choice = self
                    .last_choice
                    .get(conversation)
                    .copied()
                    .unwrap_or(SpanChoice::SinceLastRead);
                self.start(conversation, choice)
            }
            _ => self.click(settings, conversation),
        }
    }

    /// Whether the span offer follows a chosen span that held nothing.
    pub fn chosen_span_was_empty(&self, conversation: &ConversationId) -> bool {
        self.empty_choice.contains(conversation)
    }

    /// "Summarize again" on a kept summary.
    pub fn summarize_again(
        &mut self,
        settings: &CatchUpSettings,
        conversation: &ConversationId,
    ) -> Step {
        if !self.gate(settings, conversation) {
            return Step::Nothing;
        }
        match self.state(conversation) {
            State::Gathering { .. } | State::Loading { .. } | State::Confirming { .. } => {
                Step::Nothing
            }
            _ => self.start(conversation, SpanChoice::SinceLastRead),
        }
    }

    /// One of the spans offered when nothing was missed.
    pub fn choose_span(
        &mut self,
        settings: &CatchUpSettings,
        conversation: &ConversationId,
        choice: SpanChoice,
    ) -> Step {
        if !self.gate(settings, conversation) {
            return Step::Nothing;
        }
        match self.state(conversation) {
            State::Gathering { .. } | State::Loading { .. } | State::Confirming { .. } => {
                Step::Nothing
            }
            _ => self.start(conversation, choice),
        }
    }

    /// Which span the attempt being gathered asks for, so the window can form
    /// the load command.
    pub fn span_choice(&self, conversation: &ConversationId, attempt: u64) -> Option<SpanChoice> {
        match self.state(conversation) {
            State::Gathering {
                attempt: current,
                choice,
                ..
            } if *current == attempt => Some(*choice),
            _ => None,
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
        let (choice, facts) = match self.state(conversation) {
            State::Gathering {
                attempt: current,
                choice,
                facts,
            } if *current == attempt => (*choice, *facts),
            _ => return Step::Nothing,
        };
        let span = match span {
            Ok(span) if span.complete => span,
            _ => {
                self.set(
                    conversation,
                    State::Failed(SummarizeError::CouldNotLoadMessages),
                );
                return Step::Nothing;
            }
        };
        let built = build_request(conversation, &span);
        if built.request.entries.is_empty() {
            if choice != SpanChoice::SinceLastRead {
                self.empty_choice.insert(conversation.clone());
            }
            self.set(conversation, State::OfferSpans);
            return Step::Nothing;
        }
        let details = SummaryDetails {
            count: built.count,
            people: built.people,
            since: built.since,
            covered: built.request.entries.len(),
            total_about: facts.total_about.unwrap_or(built.count).max(built.count),
            approximate: facts.approximate,
            newest_message: facts.newest_message,
            choice,
        };
        if settings.dont_ask.contains(&conversation.0) {
            let request = built.request;
            self.set(
                conversation,
                State::Loading {
                    attempt,
                    request: request.clone(),
                    details,
                    retried: false,
                },
            );
            Step::Dispatch { attempt, request }
        } else {
            self.set(
                conversation,
                State::Confirming {
                    attempt,
                    request: built.request,
                    details,
                    gathered: std::time::Instant::now(),
                },
            );
            Step::Nothing
        }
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
            details,
            gathered,
        } = self.state(conversation).clone()
        else {
            return Step::Nothing;
        };
        if dont_ask_again {
            settings.dont_ask.insert(conversation.0.clone());
        }
        // The question sat open a while (the panel hidden behind a thread, say):
        // messages may have been edited or deleted since, so they are read again
        // before anything leaves; without "don't ask again" the question comes
        // back with the fresh count.
        if gathered.elapsed() > CONFIRM_FRESH_FOR {
            return self.start(conversation, details.choice);
        }
        self.set(
            conversation,
            State::Loading {
                attempt,
                request: request.clone(),
                details,
                retried: false,
            },
        );
        Step::Dispatch { attempt, request }
    }

    /// Cancel on the confirm step, or while gathering: nothing is sent.
    pub fn cancel(&mut self, conversation: &ConversationId) {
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
        if !settings.enabled || !settings.assistant_ready {
            self.set(conversation, State::Idle);
            return Step::Nothing;
        }
        let State::Loading {
            attempt: current,
            request,
            details,
            retried,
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
            Ok(summary) => self.set(conversation, State::Ready { summary, details }),
            // One automatic resend per attempt, so a summary is sent at most
            // twice without the person asking again.
            Err(SummarizeError::Unreachable | SummarizeError::ServiceError) if !retried => {
                self.set(
                    conversation,
                    State::Loading {
                        attempt,
                        request: request.clone(),
                        details,
                        retried: true,
                    },
                );
                return Step::Dispatch { attempt, request };
            }
            // Too large: the newest half of what the person confirmed, so
            // nothing new leaves; the panel then says what it covers.
            Err(SummarizeError::TooLarge) if !retried && request.entries.len() > 1 => {
                let request = newest_half(request);
                let details = SummaryDetails {
                    covered: request.entries.len(),
                    since: request
                        .entries
                        .first()
                        .map(|entry| entry.time.clone())
                        .filter(|time| !time.is_empty()),
                    ..details
                };
                self.set(
                    conversation,
                    State::Loading {
                        attempt,
                        request: request.clone(),
                        details,
                        retried: true,
                    },
                );
                return Step::Dispatch { attempt, request };
            }
            Err(error) => self.set(conversation, State::Failed(error)),
        }
        Step::Nothing
    }

    /// The settings changed: off, or Claude Code no longer found signed in, stops everything in
    /// progress. Off also forgets kept summaries.
    pub fn settings_changed(&mut self, settings: &CatchUpSettings) {
        if !settings.enabled {
            self.states.clear();
            return;
        }
        if !settings.assistant_ready {
            self.states
                .retain(|_, state| matches!(state, State::Ready { .. }));
        }
    }

    /// Leaving a conversation drops a question or an answer not yet given; a
    /// kept summary stays.
    pub fn left(&mut self, conversation: &ConversationId) {
        // Gathering is dropped too, so a span that arrives after leaving finds
        // no attempt waiting and never becomes a question asked while away.
        if matches!(
            self.state(conversation),
            State::Gathering { .. }
                | State::Confirming { .. }
                | State::Failed(_)
                | State::OfferSpans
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
                since: details.since.clone(),
                approximate: details.approximate,
            }),
            State::Ready { summary, .. } => Panel::Ready(summary.clone()),
            State::Failed(error) => Panel::Failed(error.clone()),
            State::OfferSpans => Panel::OfferSpans,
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

    pub fn details(&self, conversation: &ConversationId) -> Option<&SummaryDetails> {
        match self.state(conversation) {
            State::Confirming { details, .. }
            | State::Loading { details, .. }
            | State::Ready { details, .. } => Some(details),
            _ => None,
        }
    }
}

struct BuiltRequest {
    request: SummaryRequest,
    /// Messages in the span that may travel, before the cap.
    count: usize,
    people: usize,
    since: Option<String>,
}

/// The newest half of a request's messages and of its characters, whichever is
/// smaller: always a subset of what was confirmed.
fn newest_half(mut request: SummaryRequest) -> SummaryRequest {
    let keep = (request.entries.len() / 2).max(1);
    request.entries.drain(..request.entries.len() - keep);
    let limit = CHARACTER_CAP / 2;
    let mut text_len: usize = request.entries.iter().map(entry_characters).sum();
    while text_len > limit && request.entries.len() > 1 {
        text_len -= entry_characters(&request.entries[0]);
        request.entries.remove(0);
    }
    request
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
/// reader counts only these against the cap, so "Last 50" means 50 sent.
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

/// Builds what travels from a loaded span: the allowed messages, oldest first,
/// cut to the newest `MESSAGE_CAP` and about `CHARACTER_CAP` characters.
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

fn build_request(conversation: &ConversationId, span: &LoadedSpan) -> BuiltRequest {
    let mut entries: Vec<TranscriptEntry> = span
        .entries
        .iter()
        .filter(|entry| may_travel(conversation, entry))
        .filter_map(transcript_entry)
        .collect();
    let count = entries.len();
    if entries.len() > MESSAGE_CAP {
        entries.drain(..entries.len() - MESSAGE_CAP);
    }
    let mut text_len: usize = entries.iter().map(entry_characters).sum();
    while text_len > CHARACTER_CAP && entries.len() > 1 {
        text_len -= entry_characters(&entries[0]);
        entries.remove(0);
    }
    // Counted over what leaves, after the cuts, so the confirm step's
    // "from P people" names only people whose messages are sent.
    let people = people_in(&entries);
    let since = entries
        .first()
        .map(|entry| entry.time.clone())
        .filter(|time| !time.is_empty());
    BuiltRequest {
        request: SummaryRequest {
            viewer_username: span.viewer_username.clone(),
            entries,
        },
        count,
        people,
        since,
    }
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

    /// "Try again" repeats the span that failed, and a chosen span with
    /// nothing in it says so.
    #[test]
    fn try_again_repeats_the_chosen_span_and_empty_spans_are_said() {
        let mut controller = CatchUpController::new("Claude");
        let settings = ready_dont_ask();
        let Step::LoadSpan { attempt } = controller.click(&settings, &conv()) else {
            panic!("expected a load");
        };
        controller.span_loaded(&settings, &conv(), attempt, Ok(span(Vec::new())));
        assert!(matches!(controller.panel(&conv()), Panel::OfferSpans));
        assert!(!controller.chosen_span_was_empty(&conv()));

        let Step::LoadSpan { attempt } =
            controller.choose_span(&settings, &conv(), SpanChoice::Today)
        else {
            panic!("expected a load");
        };
        controller.span_loaded(&settings, &conv(), attempt, Ok(span(Vec::new())));
        assert!(controller.chosen_span_was_empty(&conv()));

        let Step::LoadSpan { attempt } =
            controller.choose_span(&settings, &conv(), SpanChoice::Last50)
        else {
            panic!("expected a load");
        };
        assert!(!controller.chosen_span_was_empty(&conv()));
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
        assert_eq!(
            controller.span_choice(&conv(), attempt),
            Some(SpanChoice::Last50)
        );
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
        let built = build_request(&conv(), &span(entries));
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
        };
        let cut = newest_half(request);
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
        assert_eq!(details.choice, SpanChoice::SinceLastRead);
        // Another click only shows what is kept.
        assert!(matches!(
            controller.click(&settings, &conv()),
            Step::Nothing
        ));
        assert!(matches!(controller.panel(&conv()), Panel::Ready(_)));
        // Leaving and coming back keeps it; Summarize again starts over.
        controller.left(&conv());
        assert!(matches!(controller.panel(&conv()), Panel::Ready(_)));
        let step = controller.summarize_again(&settings, &conv());
        assert!(matches!(step, Step::LoadSpan { attempt: a } if a > attempt));
        assert!(controller.is_gathering(&conv()));
    }

    #[test]
    fn choosing_a_span_records_the_choice_and_facts() {
        let mut controller = CatchUpController::new("Claude");
        let settings = ready_dont_ask();
        let Step::LoadSpan { attempt } = controller.click(&settings, &conv()) else {
            panic!()
        };
        assert_eq!(
            controller.span_choice(&conv(), attempt),
            Some(SpanChoice::SinceLastRead)
        );
        controller.span_loaded(&settings, &conv(), attempt, Ok(span(Vec::new())));
        assert!(matches!(controller.panel(&conv()), Panel::OfferSpans));
        let Step::LoadSpan { attempt } =
            controller.choose_span(&settings, &conv(), SpanChoice::YesterdayAndToday)
        else {
            panic!()
        };
        assert_eq!(
            controller.span_choice(&conv(), attempt),
            Some(SpanChoice::YesterdayAndToday)
        );
        controller.note_span_facts(
            &conv(),
            attempt,
            SpanFacts {
                approximate: true,
                total_about: Some(1_230),
                newest_message: Some(5_000),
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
        assert_eq!(details.total_about, 1_230);
        assert_eq!(details.newest_message, Some(5_000));
        assert_eq!(details.choice, SpanChoice::YesterdayAndToday);
        assert!(!controller.is_gathering(&conv()));
        assert!(controller.in_progress(&conv()));
    }

    #[test]
    fn the_cap_keeps_the_newest_messages() {
        let entries: Vec<SpanEntry> = (1..=450)
            .map(|id| {
                entry(
                    id,
                    if id % 2 == 0 { "alice" } else { "bob" },
                    &format!("m{id}"),
                )
            })
            .collect();
        let built = build_request(&conv(), &span(entries));
        assert_eq!(built.count, 450);
        assert_eq!(built.people, 2);
        assert_eq!(built.request.entries.len(), MESSAGE_CAP);
        assert_eq!(built.request.entries[0].text, "m51");
        assert_eq!(built.request.entries.last().unwrap().text, "m450");

        let long: Vec<SpanEntry> = (1..=30)
            .map(|id| entry(id, "alice", &"x".repeat(5_000)))
            .collect();
        let built = build_request(&conv(), &span(long));
        assert_eq!(built.request.entries.len(), 20);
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
        assert!(built.since.is_some());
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
}

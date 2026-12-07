//! Refusal tests for "Catch me up" M6 (goal G2): choose the time window.
//! Written on 7 December 2026 from the frozen contract alone (the G2 contract
//! as amended by "M5" and by "M6: choose the time window": E3, E9, E10, E11,
//! E13, E14, E15, the "New messages" scoping, F3, and states M6-1 to M6-20),
//! before the reader, controller and words changes existed. They define what
//! must be refused and what must never happen. The builder may add tests but
//! may not weaken or remove these; any change to one is stated in the
//! close-out with the reason. Names may be adjusted to the build; behavior may
//! not.
//!
//! The builder wires this file in (`#[cfg(test)] mod refusal_tests_m6;` inside
//! `src/catch_up/mod.rs`) once the interface below exists. It does not compile
//! before then, by design.
//!
//! All data here is fictional: fictional people, conversations and words.
//!
//! ---------------------------------------------------------------------------
//! Interface these tests drive
//! ---------------------------------------------------------------------------
//! Already built: `crate::catch_up::window::{Window, Bounds, resolve,
//! LocalZone, SystemZone, WindowError}`.
//!
//! `crate::catch_up::controller`:
//! - `MESSAGE_CAP == 1000`, `CHARACTER_CAP == 250_000`.
//! - `choose_window(&settings, &conversation, Window, now_ms) -> Step`
//!   replaces `choose_span`; it works the window out with the computer's own
//!   zone (`SystemZone`), and stores the resolved `Bounds` on the attempt.
//! - `span_window(&conversation, attempt) -> Option<(Window, Bounds)>`
//!   replaces `span_choice`: what the window passes to the reader.
//! - `summarize_again(&settings, &conversation, now_ms)` works the window out
//!   afresh; `try_again(&settings, &conversation)` and a stale `send` re-read
//!   with the attempt's SAME bounds.
//! - `SummaryDetails` gains `window: Window` and `bounds: Bounds`.
//! - `SpanFacts` gains `older_left_out: bool`; `SpanPage` gains
//!   `older_left_out: bool`.
//! - `SpanError` becomes an enum: `CouldNotLoad` (a page failed, the overall
//!   deadline passed: "Couldn't load the messages") and `TooFarBack` (a time
//!   window whose read ran out of pages before finding any of its messages:
//!   "Couldn't read that far back in this conversation."). `span_loaded`
//!   turns each into a `Panel::Failed(error)` whose `words(..)` say so.
//! - The controller keeps only messages inside the attempt's bounds in a time
//!   window (`since_ms <= time < until_ms`, and a message with no time is
//!   never sent), whatever the reader handed it: the reader is the first
//!   fence, the controller the second (F3: "A window never reaches outside
//!   its own start and end").
//! - Test seam: `#[cfg(test)] expire_question_for_test(&conversation)` makes
//!   the open Send question older than its freshness limit, so the next Send
//!   re-reads (the existing behavior a private test drives by editing the
//!   private `gathered` field, which this file cannot reach).
//!
//! The span reader (`services/backends/keybase/adapter/catch_up_span.rs`),
//! made reachable for tests as
//! `crate::services::backends::keybase::catch_up_reader` (a `pub(crate)`
//! re-export of the reader's page loop, so the real loop is what is tested):
//! - `enum PageAnswer { Page(rmpv::Value), Failed, PastDeadline }`: one raw
//!   `GetThreadLocal` answer as Keybase sends it, a call that failed, or the
//!   read's overall deadline (`SPAN_DEADLINE`) having passed.
//! - `read_span_from(&conversation_id, after: Option<MessageId>, since_ms:
//!   Option<i64>, until_ms: Option<i64>, limit: usize, next_page: &mut dyn
//!   FnMut(Option<&[u8]>) -> PageAnswer) -> Result<SpanPage, SpanError>`.
//!   `read_span` runs exactly this loop with pages from the Keybase socket.
//!
//! The words (`crate::catch_up::words`, moved out of the window's private
//! module so tests can reach them; the window calls these):
//! - `confirm_words(&details, service_name)`: the Send step, naming the window.
//! - `cap_words(&details) -> Option<String>`: "Covers the latest …".
//! - `window_words(&window, &bounds, now_ms) -> String`: "from the last
//!   hour", "since last night", "in the last 24 hours", "since your last
//!   read", or "from Dec 5, 4:10 PM to Dec 6, 9:00 AM" (local time; the year
//!   added when it is not `now_ms`'s year).
//!
//! ---------------------------------------------------------------------------
//! Contract lines not tested here, and why
//! ---------------------------------------------------------------------------
//! - E13's disabled menu and the custom picker's look (M6-15): drawn by the
//!   window; demo scenes and a real look. Here: choosing while busy changes
//!   nothing in the controller (M6-19).
//! - E15's refusal words shown under the picker's fields: the picker is drawn
//!   by the window; the words themselves are `WindowError::words`, tested in
//!   `window.rs` and repeated here.
//! - E9 "says so … in the Send step": the words are tested here; that the
//!   confirm panel draws `cap_words` beside `confirm_words` is checked by the
//!   demo scene `CatchUpConfirm` and review.
//! - "Never less than the New messages line" is reducer behavior, held by the
//!   reducer's own test `the_point_never_covers_less_than_the_new_messages_line`,
//!   which must keep passing unchanged. Here: "Since your last read" still
//!   reads from the point with no time bounds, so nothing after the point is
//!   cut by any time rule.
//! - M6-2 clock changes and M6-1 arithmetic: `window.rs`'s own tests. A time
//!   zone change while Zbase runs is a named gap in the spec.
//! - Year in dates: tested on `window_words`; the subtitle and kept-summary
//!   header are checked by look.

#![cfg(test)]

use std::{cell::Cell, path::Path};

use chrono::{Datelike, Local, NaiveDate, TimeZone};
use rmpv::Value;

use crate::catch_up::{
    claude_code::SERVICE_NAME,
    controller::{
        CHARACTER_CAP, CatchUpController, LoadedSpan, MESSAGE_CAP, Panel, SpanEntry, SpanError,
        SpanFacts, SpanPage, Step, SummaryDetails, would_travel,
    },
    settings::CatchUpSettings,
    summarizer::{SummarizeError, Summary, SummaryRequest},
    window::{Bounds, SystemZone, Window, WindowError, resolve},
    words::{cap_words, confirm_words, window_words},
};
use crate::domain::{
    ids::{ConversationId, MessageId, UserId},
    message::{MessageFragment, MessageRecord, MessageSendState},
};
use crate::services::backends::keybase::catch_up_reader::{PageAnswer, read_span_from};

// ---------------------------------------------------------------------------
// Fixed facts
// ---------------------------------------------------------------------------

const CONV: &str = "conv-fictional-m6-a1c4";
const VIEWER: &str = "viewer_fictional";
const ALICE: &str = "alice_fictional";
const BOB: &str = "bob_fictional";

const SECOND: i64 = 1_000;
const MIN: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MIN;
const DAY: i64 = 24 * HOUR;

/// 6 December 2026, 15:00 UTC: "now" when a window is chosen.
const NOW: i64 = 1_796_569_200_000;

/// Keybase's page size as the reader asks for it.
const PAGE: usize = 200;

const TOO_FAR_BACK: &str = "Couldn't read that far back in this conversation.";
const COULD_NOT_LOAD: &str = "Couldn't load the messages";
const OLDER_LEFT_OUT: &str = "older ones were left out";

fn conv() -> ConversationId {
    ConversationId::new(CONV)
}

/// The four time windows, chosen at `now`.
fn time_windows(now: i64) -> Vec<Window> {
    vec![
        Window::LastHour,
        Window::SinceLastNight,
        Window::Last24Hours,
        Window::Custom {
            start_ms: now - 3 * HOUR,
            end_ms: now - HOUR,
        },
    ]
}

/// Every window, the read point included.
fn all_windows(now: i64) -> Vec<Window> {
    let mut windows = vec![Window::SinceLastRead];
    windows.extend(time_windows(now));
    windows
}

/// A message time that lies inside the window chosen at `NOW` (the custom
/// window ends an hour before `NOW`, so a fixed recent time would be outside it).
fn time_inside(window: Window) -> i64 {
    match window {
        Window::Custom { start_ms, end_ms } => start_ms + (end_ms - start_ms) / 2,
        _ => NOW - 10 * MIN,
    }
}

fn bounds_of(window: Window, now: i64) -> Bounds {
    resolve(window, now, &SystemZone).expect("a valid window")
}

fn since(bounds: Bounds) -> i64 {
    bounds.since_ms.expect("a time window has a start")
}

fn until(bounds: Bounds) -> i64 {
    bounds.until_ms.expect("a time window has an end")
}

// ---------------------------------------------------------------------------
// Messages as the controller sees them
// ---------------------------------------------------------------------------

fn record(id: u64, author: &str, time: Option<i64>, text: &str) -> MessageRecord {
    MessageRecord {
        id: MessageId::new(id.to_string()),
        conversation_id: conv(),
        author_id: UserId::new(author),
        bot_username: None,
        reply_to: None,
        thread_root_id: None,
        timestamp_ms: time,
        event: None,
        link_previews: Vec::new(),
        permalink: String::new(),
        fragments: vec![MessageFragment::Text(text.to_string())],
        source_text: Some(text.to_string()),
        attachments: Vec::new(),
        reactions: Vec::new(),
        thread_reply_count: 0,
        send_state: MessageSendState::Sent,
        edited: None,
    }
}

fn entry(id: u64, time: Option<i64>, text: &str) -> SpanEntry {
    let author = if id.is_multiple_of(2) { ALICE } else { BOB };
    SpanEntry {
        record: record(id, author, time, text),
        author_username: author.to_string(),
        exploding: false,
    }
}

fn span(entries: Vec<SpanEntry>) -> LoadedSpan {
    LoadedSpan {
        viewer_username: VIEWER.to_string(),
        entries,
        complete: true,
    }
}

/// One message on each side of each edge of a window, and one with no time.
fn edge_span(bounds: Bounds) -> LoadedSpan {
    let (start, end) = (since(bounds), until(bounds));
    span(vec![
        entry(1, Some(start - 1), "m6-before-start"),
        entry(2, Some(start), "m6-at-start"),
        entry(3, None, "m6-no-time"),
        entry(4, Some(start + (end - start) / 2), "m6-inside"),
        entry(5, Some(end - 1), "m6-just-before-end"),
        entry(6, Some(end), "m6-at-end"),
        entry(7, Some(end + MIN), "m6-after-end"),
    ])
}

const EDGE_KEPT: [&str; 3] = ["m6-at-start", "m6-inside", "m6-just-before-end"];

/// `count` messages inside a window, oldest first, each `text_len` long.
fn inside_span(bounds: Bounds, count: usize, text_len: usize) -> LoadedSpan {
    let (start, end) = (since(bounds), until(bounds));
    let step = ((end - start - 2) / count as i64).max(1);
    span(
        (0..count)
            .map(|index| {
                let mut text = format!("m6-inside-{index:05} ");
                while text.chars().count() < text_len {
                    text.push('x');
                }
                entry(
                    index as u64 + 1,
                    Some(start + 1 + index as i64 * step),
                    &text,
                )
            })
            .collect(),
    )
}

fn texts(request: &SummaryRequest) -> Vec<String> {
    let mut texts: Vec<String> = request
        .entries
        .iter()
        .map(|entry| entry.text.clone())
        .collect();
    texts.sort();
    texts
}

fn sorted(words: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = words.iter().map(|word| word.to_string()).collect();
    out.sort();
    out
}

// ---------------------------------------------------------------------------
// Controller helpers
// ---------------------------------------------------------------------------

fn controller() -> CatchUpController {
    CatchUpController::new(SERVICE_NAME)
}

fn ready() -> CatchUpSettings {
    CatchUpSettings {
        enabled: true,
        assistant_ready: true,
        ..Default::default()
    }
}

fn ready_dont_ask() -> CatchUpSettings {
    let mut settings = ready();
    settings.dont_ask.insert(CONV.to_string());
    settings
}

fn expect_load(step: Step) -> u64 {
    match step {
        Step::LoadSpan { attempt } => attempt,
        other => panic!("expected the messages to be read first, got {other:?}"),
    }
}

fn expect_dispatch(step: Step) -> SummaryRequest {
    match step {
        Step::Dispatch { request, .. } => request,
        other => panic!("expected a dispatch, got {other:?}"),
    }
}

fn expect_nothing(step: Step, what: &str) {
    assert!(matches!(step, Step::Nothing), "{what}: got {step:?}");
}

/// Starts a window: the read point by the control, a time window by the menu.
fn start(
    controller: &mut CatchUpController,
    settings: &CatchUpSettings,
    window: Window,
    now: i64,
) -> u64 {
    match window {
        Window::SinceLastRead => expect_load(controller.click(settings, &conv())),
        window => expect_load(controller.choose_window(settings, &conv(), window, now)),
    }
}

fn is_busy_or_shown(panel: &Panel) -> bool {
    matches!(panel, Panel::Working | Panel::Confirm(_) | Panel::Ready(_))
}

fn failure_words_of(panel: &Panel) -> String {
    match panel {
        Panel::Failed(error) => error.words(SERVICE_NAME),
        other => panic!("expected a failure, got {other:?}"),
    }
}

fn fictional_summary() -> Summary {
    Summary {
        text: "- Alice asked about the fictional plan.".into(),
        service_name: SERVICE_NAME.into(),
    }
}

// ---------------------------------------------------------------------------
// Raw Keybase pages, as the reader's own tests build them
// ---------------------------------------------------------------------------

fn raw_text(id: u64, time: Option<i64>, text: &str) -> Value {
    let mut server = vec![(Value::from("messageID"), Value::from(id))];
    if let Some(time) = time {
        server.push((Value::from("ctime"), Value::from(time)));
    }
    Value::Map(vec![(
        Value::from("valid"),
        Value::Map(vec![
            (Value::from("serverHeader"), Value::Map(server)),
            (Value::from("clientHeader"), Value::Map(vec![])),
            (
                Value::from("messageBody"),
                Value::Map(vec![
                    (Value::from("messageType"), Value::from(1)),
                    (
                        Value::from("text"),
                        Value::Map(vec![(Value::from("body"), Value::from(text))]),
                    ),
                ]),
            ),
            (Value::from("senderUsername"), Value::from(ALICE)),
        ]),
    )])
}

/// An edit: never summarized itself, and not a sendable message.
fn raw_edit(id: u64, time: i64, edit_of: u64) -> Value {
    Value::Map(vec![(
        Value::from("valid"),
        Value::Map(vec![
            (
                Value::from("serverHeader"),
                Value::Map(vec![
                    (Value::from("messageID"), Value::from(id)),
                    (Value::from("ctime"), Value::from(time)),
                ]),
            ),
            (Value::from("clientHeader"), Value::Map(vec![])),
            (
                Value::from("messageBody"),
                Value::Map(vec![
                    (Value::from("messageType"), Value::from(3)),
                    (
                        Value::from("edit"),
                        Value::Map(vec![
                            (Value::from("messageID"), Value::from(edit_of)),
                            (Value::from("body"), Value::from("m6-fictional-edit")),
                        ]),
                    ),
                ]),
            ),
            (Value::from("senderUsername"), Value::from(BOB)),
        ]),
    )])
}

fn raw_page(messages: Vec<Value>, more: bool, index: usize) -> Value {
    Value::Map(vec![(
        Value::from("thread"),
        Value::Map(vec![
            (Value::from("messages"), Value::Array(messages)),
            (
                Value::from("pagination"),
                Value::Map(vec![
                    (
                        Value::from("next"),
                        Value::Binary((index as u32 + 1).to_be_bytes().to_vec()),
                    ),
                    (Value::from("last"), Value::from(!more)),
                ]),
            ),
        ]),
    )])
}

/// Raw messages, newest first, served in pages of 200; the last page says so.
/// A call past the last page is a failed call (a reader that asks for it has
/// ignored "last").
fn paged(items: Vec<Value>) -> impl FnMut(usize) -> PageAnswer {
    assert!(!items.is_empty(), "a test serves at least one message");
    let chunks: Vec<Vec<Value>> = items.chunks(PAGE).map(|chunk| chunk.to_vec()).collect();
    move |index| match chunks.get(index) {
        Some(chunk) => PageAnswer::Page(raw_page(chunk.clone(), index + 1 < chunks.len(), index)),
        None => PageAnswer::Failed,
    }
}

/// Runs the real page loop over served pages; returns its answer and how
/// many pages it asked for.
fn read_with(
    after: Option<u64>,
    bounds: Bounds,
    mut pages: impl FnMut(usize) -> PageAnswer,
) -> (Result<SpanPage, SpanError>, usize) {
    let calls = Cell::new(0usize);
    let mut next = |_cursor: Option<&[u8]>| {
        let answer = pages(calls.get());
        calls.set(calls.get() + 1);
        answer
    };
    let result = read_span_from(
        &conv(),
        after.map(|id| MessageId::new(id.to_string())),
        bounds.since_ms,
        bounds.until_ms,
        MESSAGE_CAP,
        &mut next,
    );
    (result, calls.get())
}

fn sendable(page: &SpanPage) -> Vec<&SpanEntry> {
    page.entries
        .iter()
        .filter(|entry| would_travel(&conv(), entry))
        .collect()
}

fn sendable_ids(page: &SpanPage) -> Vec<u64> {
    let mut ids: Vec<u64> = sendable(page)
        .iter()
        .map(|entry| entry.record.id.0.parse().expect("a message number"))
        .collect();
    ids.sort();
    ids
}

/// F3: every message the reader would let travel is inside the window and
/// has a time.
fn assert_all_inside(page: &SpanPage, bounds: Bounds, what: &str) {
    for entry in sendable(page) {
        let time = entry
            .record
            .timestamp_ms
            .unwrap_or_else(|| panic!("{what}: message {} has no time", entry.record.id.0));
        assert!(
            time >= since(bounds) && time < until(bounds),
            "{what}: message {} at {time} is outside {bounds:?}",
            entry.record.id.0
        );
    }
}

/// The whole path a time window takes: chosen at `now`, read by the real
/// page loop with the attempt's own bounds, handed to the controller as the
/// window hands it. "Don't ask again" is set, so whatever the controller
/// would send is dispatched at once.
struct Chain {
    request: Option<SummaryRequest>,
    panel: Panel,
    details: Option<SummaryDetails>,
}

fn chain(
    window: Window,
    now: i64,
    after: Option<u64>,
    pages: impl FnMut(usize) -> PageAnswer,
) -> Chain {
    let mut controller = controller();
    let settings = ready_dont_ask();
    let attempt = start(&mut controller, &settings, window, now);
    let (chosen, bounds) = controller
        .span_window(&conv(), attempt)
        .expect("the attempt being gathered names its window");
    assert_eq!(chosen, window);
    let (result, _) = read_with(after, bounds, pages);
    let step = match result {
        Ok(page) => {
            controller.note_span_facts(
                &conv(),
                attempt,
                SpanFacts {
                    total_about: page.total_about,
                    newest_message: page.newest_message,
                    older_left_out: page.older_left_out,
                    ..Default::default()
                },
            );
            controller.span_loaded(
                &settings,
                &conv(),
                attempt,
                Ok(LoadedSpan {
                    viewer_username: VIEWER.to_string(),
                    entries: page.entries,
                    complete: page.complete,
                }),
            )
        }
        Err(error) => controller.span_loaded(&settings, &conv(), attempt, Err(error)),
    };
    let request = match step {
        Step::Dispatch { request, .. } => Some(request),
        Step::Nothing => None,
        other => panic!("a loaded span leads to a dispatch or nothing, got {other:?}"),
    };
    Chain {
        request,
        panel: controller.panel(&conv()),
        details: controller.details(&conv()).cloned(),
    }
}

// ===========================================================================
// Caps
// ===========================================================================

/// E9 (amended): 1,000 messages; the character cap raised so 1,000 fit.
#[test]
fn e9_caps_are_1000_messages_and_250000_characters() {
    assert_eq!(MESSAGE_CAP, 1_000);
    assert_eq!(CHARACTER_CAP, 250_000);
}

// ===========================================================================
// F3 through the controller: nothing outside the window is dispatched
// ===========================================================================

/// M6-12, F3: for every time window, only messages with
/// `start <= time < end` are dispatched; one before the start, at or after
/// the end, or with no time never is. "Don't ask again" set.
#[test]
fn f3_each_time_window_dispatches_only_its_own_times_with_dont_ask() {
    for window in time_windows(NOW) {
        let bounds = bounds_of(window, NOW);
        let mut controller = controller();
        let settings = ready_dont_ask();
        let attempt = start(&mut controller, &settings, window, NOW);
        assert_eq!(
            controller.span_window(&conv(), attempt),
            Some((window, bounds)),
            "{window:?}: the attempt keeps the bounds worked out when chosen"
        );
        let request = expect_dispatch(controller.span_loaded(
            &settings,
            &conv(),
            attempt,
            Ok(edge_span(bounds)),
        ));
        assert_eq!(texts(&request), sorted(&EDGE_KEPT), "{window:?}");
    }
}

/// The same with the question asked: Send dispatches only the window's own
/// messages.
#[test]
fn f3_each_time_window_dispatches_only_its_own_times_after_send() {
    for window in time_windows(NOW) {
        let bounds = bounds_of(window, NOW);
        let mut controller = controller();
        let mut settings = ready();
        let attempt = start(&mut controller, &settings, window, NOW);
        expect_nothing(
            controller.span_loaded(&settings, &conv(), attempt, Ok(edge_span(bounds))),
            "nothing leaves before Send",
        );
        assert!(matches!(controller.panel(&conv()), Panel::Confirm(_)));
        let request = expect_dispatch(controller.send(&mut settings, &conv(), false));
        assert_eq!(texts(&request), sorted(&EDGE_KEPT), "{window:?}");
    }
}

/// M6-16: in a time window a message whose time cannot be read is never
/// sent, even when it is the only message.
#[test]
fn f3_a_message_with_no_time_never_travels_in_a_time_window() {
    for window in time_windows(NOW) {
        let mut controller = controller();
        let settings = ready_dont_ask();
        let attempt = start(&mut controller, &settings, window, NOW);
        let step = controller.span_loaded(
            &settings,
            &conv(),
            attempt,
            Ok(span(vec![
                entry(10, None, "m6-no-time-a"),
                entry(11, None, "m6-no-time-b"),
            ])),
        );
        if let Step::Dispatch { request, .. } = &step {
            panic!(
                "{window:?}: messages with no time were sent: {:?}",
                texts(request)
            );
        }
        assert!(
            !is_busy_or_shown(&controller.panel(&conv())),
            "{window:?}: nothing to send is not a summary under way"
        );
    }
}

/// M6-9, E14: a message that arrives after the window was chosen (newer than
/// its end) is not in it, even when the reader hands it over.
#[test]
fn m6_9_messages_arriving_mid_run_are_not_sent() {
    for window in [
        Window::LastHour,
        Window::SinceLastNight,
        Window::Last24Hours,
    ] {
        let mut controller = controller();
        let settings = ready_dont_ask();
        let attempt = start(&mut controller, &settings, window, NOW);
        let request = expect_dispatch(controller.span_loaded(
            &settings,
            &conv(),
            attempt,
            Ok(span(vec![
                entry(1, Some(NOW - 10 * MIN), "m6-before-the-choice"),
                entry(2, Some(NOW + SECOND), "m6-arrived-while-gathering"),
                entry(3, Some(NOW + 5 * MIN), "m6-arrived-later"),
            ])),
        ));
        assert_eq!(
            texts(&request),
            sorted(&["m6-before-the-choice"]),
            "{window:?}"
        );
    }
}

// ===========================================================================
// F3 through the reader, fed raw Keybase pages
// ===========================================================================

/// One page holding a message on each side of each edge, a message with no
/// time, then a run of older ones.
fn raw_edges(bounds: Bounds) -> Vec<Value> {
    let (start, end) = (since(bounds), until(bounds));
    let mut items = vec![
        raw_text(207, Some(end + MIN), "m6-after-end"),
        raw_text(206, Some(end), "m6-at-end"),
        raw_text(205, Some(end - 1), "m6-just-before-end"),
        raw_text(204, Some(start + (end - start) / 2), "m6-inside"),
        raw_text(203, None, "m6-no-time"),
        raw_text(202, Some(start), "m6-at-start"),
        raw_text(201, Some(start - 1), "m6-before-start"),
    ];
    for k in 0..30u64 {
        items.push(raw_text(
            200 - k,
            Some(start - (k as i64 + 2) * MIN),
            "m6-older",
        ));
    }
    items
}

/// M6-12, F3: the reader keeps only `start <= time < end`; nothing older than
/// the start, at or after the end, or without a time, for every time window.
#[test]
fn f3_reader_keeps_only_messages_inside_each_window() {
    for window in time_windows(NOW) {
        let bounds = bounds_of(window, NOW);
        let (result, _) = read_with(None, bounds, paged(raw_edges(bounds)));
        let page = result.unwrap_or_else(|error| panic!("{window:?}: {error:?}"));
        assert!(page.complete, "{window:?}");
        assert_eq!(sendable_ids(&page), vec![202, 204, 205], "{window:?}");
        assert_all_inside(&page, bounds, &format!("{window:?}"));
        assert!(
            !page.older_left_out,
            "{window:?}: read to its start, nothing was left out"
        );
    }
}

/// M6-9, M6-12: messages at or after the end are skipped and not counted, so
/// 1,500 messages that arrived after the window do not use up its 1,000.
#[test]
fn f3_reader_skips_messages_at_or_after_the_end_and_does_not_count_them() {
    let bounds = bounds_of(Window::LastHour, NOW);
    let (start, end) = (since(bounds), until(bounds));
    let mut items = Vec::new();
    let mut id = 10_000u64;
    for k in 0..1_500i64 {
        items.push(raw_text(id, Some(end + 10 * MIN - k * 100), "m6-after-end"));
        id -= 1;
    }
    for k in 0..10i64 {
        items.push(raw_text(id, Some(end - MIN - k * MIN), "m6-in-window"));
        id -= 1;
    }
    for k in 0..30i64 {
        items.push(raw_text(id, Some(start - MIN - k * MIN), "m6-older"));
        id -= 1;
    }
    let (result, _) = read_with(None, bounds, paged(items));
    let page = result.expect("the window was reached");
    assert!(page.complete);
    assert_eq!(sendable(&page).len(), 10);
    assert_all_inside(&page, bounds, "after-end skipped");
    assert!(!page.older_left_out);
    assert_eq!(sendable_ids(&page), (8_491..=8_500).collect::<Vec<u64>>());
}

/// M6-16: a message with no readable time in a time window is never
/// included, wherever it sits among in-window messages.
#[test]
fn f3_reader_never_includes_a_message_without_a_time_in_a_time_window() {
    let bounds = bounds_of(Window::Last24Hours, NOW);
    let (start, end) = (since(bounds), until(bounds));
    let mut items = vec![
        raw_text(60, None, "m6-no-time-newest"),
        raw_text(59, Some(end - HOUR), "m6-in-window-1"),
        raw_text(58, None, "m6-no-time-middle"),
        raw_text(57, Some(end - 2 * HOUR), "m6-in-window-2"),
        raw_text(56, None, "m6-no-time-oldest"),
    ];
    for k in 0..25u64 {
        items.push(raw_text(
            55 - k,
            Some(start - (k as i64 + 1) * MIN),
            "m6-older",
        ));
    }
    let (result, _) = read_with(None, bounds, paged(items));
    let page = result.expect("readable");
    assert_eq!(sendable_ids(&page), vec![57, 59]);
    assert_all_inside(&page, bounds, "no-time");
}

/// M6-17: message times need not follow message numbers. A few older
/// messages between newer in-window ones do not end the read early, and the
/// older ones never travel.
#[test]
fn m6_17_out_of_order_times_do_not_end_the_read_early_and_nothing_outside_travels() {
    let bounds = bounds_of(Window::LastHour, NOW);
    let start = since(bounds);
    let mut items = vec![raw_text(130, Some(start + 30 * MIN), "m6-in-window-newer")];
    for k in 0..5u64 {
        items.push(raw_text(
            129 - k,
            Some(start - (k as i64 + 1) * MIN),
            "m6-older-early",
        ));
    }
    items.push(raw_text(
        124,
        Some(start + 10 * SECOND),
        "m6-in-window-after-older",
    ));
    for k in 0..30u64 {
        items.push(raw_text(
            123 - k,
            Some(start - (k as i64 + 10) * MIN),
            "m6-older",
        ));
    }
    let (result, _) = read_with(None, bounds, paged(items));
    let page = result.expect("readable");
    assert_eq!(
        sendable_ids(&page),
        vec![124, 130],
        "the read went past the five older messages and kept only the window's"
    );
    assert_all_inside(&page, bounds, "out of order");
}

/// M6-17: a long run of older messages ends the read; it is never treated as
/// "couldn't read that far back", and nothing older travels.
#[test]
fn m6_17_a_long_run_of_older_messages_ends_the_read() {
    let bounds = bounds_of(Window::LastHour, NOW);
    let start = since(bounds);
    let (result, calls) = read_with(None, bounds, |index| {
        let messages = (0..PAGE as u64)
            .map(|k| {
                let id = 1_000_000 - index as u64 * PAGE as u64 - k;
                raw_text(id, Some(start - HOUR - k as i64 * MIN), "m6-older")
            })
            .collect();
        PageAnswer::Page(raw_page(messages, true, index))
    });
    let page = result.expect("a window with no messages is not a failure");
    assert!(page.complete);
    assert!(sendable(&page).is_empty());
    assert!(!page.older_left_out);
    assert!(calls <= 25, "the read stopped: {calls} pages");
}

/// M6-6, E9: once 1,000 sendable messages are found in a time window the read
/// stops; the newest 1,000 are kept, every one inside the window, and
/// "older left out" is said.
#[test]
fn e9_reader_stops_at_1000_sendable_in_a_time_window_and_says_older_left_out() {
    let bounds = bounds_of(Window::LastHour, NOW);
    let (start, end) = (since(bounds), until(bounds));
    let mut items = Vec::new();
    for id in (1..=1_500u64).rev() {
        items.push(raw_text(
            id + 100,
            Some(start + 1_000 + id as i64 * 2_000),
            "m6-busy",
        ));
    }
    assert!(start + 1_000 + 1_500 * 2_000 < end);
    for k in 0..30u64 {
        items.push(raw_text(
            100 - k,
            Some(start - (k as i64 + 1) * MIN),
            "m6-older",
        ));
    }
    let (result, _) = read_with(None, bounds, paged(items));
    let page = result.expect("readable");
    let ids = sendable_ids(&page);
    assert_eq!(ids.len(), MESSAGE_CAP, "the newest 1,000 are kept");
    assert!(
        ids.iter().all(|id| *id >= 601),
        "only the newest are kept: oldest kept {}",
        ids[0]
    );
    assert!(
        page.older_left_out,
        "the panel can say older ones were left out"
    );
    assert_all_inside(&page, bounds, "cap");
}

/// M6-18: out of pages after finding some of the window's messages: the
/// newest found are sent, "older ones were left out" is said, and nothing
/// outside the window travels.
#[test]
fn m6_18_out_of_pages_after_finding_some_sends_them_with_older_left_out() {
    let window = Window::LastHour;
    let bounds = bounds_of(window, NOW);
    let end = until(bounds);
    let pages = move |index: usize| {
        let base = 10_000_000 - index as u64 * PAGE as u64;
        let messages: Vec<Value> = if index == 0 {
            // Arrived after the window was chosen.
            (0..PAGE as u64)
                .map(|k| {
                    raw_text(
                        base - k,
                        Some(end + MIN + (PAGE as i64 - k as i64) * SECOND),
                        "m6-after-end",
                    )
                })
                .collect()
        } else {
            // Inside the window, but mostly edits: few count against the cap.
            (0..PAGE as u64)
                .map(|k| {
                    let global = (index as i64 - 1) * PAGE as i64 + k as i64;
                    let time = end - SECOND - global * 500;
                    if k < 5 {
                        raw_text(base - k, Some(time), "m6-in-window")
                    } else {
                        raw_edit(base - k, time, 7)
                    }
                })
                .collect()
        };
        PageAnswer::Page(raw_page(messages, true, index))
    };
    let (result, calls) = read_with(None, bounds, pages);
    assert!(calls <= 25, "a stuck cursor cannot loop: {calls} pages");
    let page = result.expect("some of the window was found");
    assert!(page.complete);
    assert!(!sendable(&page).is_empty());
    assert!(page.older_left_out);
    assert_all_inside(&page, bounds, "out of pages");

    let outcome = chain(window, NOW, None, pages);
    let request = outcome.request.expect("the newest found are sent");
    assert!(
        request
            .entries
            .iter()
            .all(|entry| entry.text == "m6-in-window")
    );
    let details = outcome.details.expect("details");
    let words = cap_words(&details).expect("the panel says what it covers");
    assert!(words.contains(OLDER_LEFT_OUT), "{words}");
}

/// M6-10, M6-18, E9: out of pages before reaching any of the window's
/// messages: "Couldn't read that far back in this conversation." and nothing
/// is sent, never a partial window.
#[test]
fn m6_18_out_of_pages_before_finding_any_says_too_far_back_and_sends_nothing() {
    let window = Window::Custom {
        start_ms: NOW - 90 * DAY,
        end_ms: NOW - 89 * DAY,
    };
    let bounds = bounds_of(window, NOW);
    let pages = |index: usize| {
        let messages = (0..PAGE as u64)
            .map(|k| {
                let id = 50_000_000 - index as u64 * PAGE as u64 - k;
                raw_text(
                    id,
                    Some(NOW - (index as i64 * PAGE as i64 + k as i64) * MIN),
                    "m6-recent",
                )
            })
            .collect();
        PageAnswer::Page(raw_page(messages, true, index))
    };
    let (result, calls) = read_with(None, bounds, pages);
    assert!(calls <= 25, "a stuck cursor cannot loop: {calls} pages");
    assert!(
        matches!(result, Err(SpanError::TooFarBack)),
        "got {:?}",
        result.map(|page| page.entries.len())
    );

    let outcome = chain(window, NOW, None, pages);
    assert!(outcome.request.is_none(), "nothing is sent");
    assert!(failure_words_of(&outcome.panel).contains(TOO_FAR_BACK));
}

/// M6-18: the read running out of time is "Couldn't load the messages", and
/// nothing is sent, not even the part already read.
#[test]
fn m6_18_out_of_time_says_could_not_load_and_sends_nothing() {
    let window = Window::Last24Hours;
    let bounds = bounds_of(window, NOW);
    let end = until(bounds);
    let pages = move |index: usize| match index {
        0 => PageAnswer::Page(raw_page(
            (0..10u64)
                .map(|k| raw_text(900 - k, Some(end - (k as i64 + 1) * MIN), "m6-in-window"))
                .collect(),
            true,
            0,
        )),
        _ => PageAnswer::PastDeadline,
    };
    let (result, _) = read_with(None, bounds, pages);
    match &result {
        Err(SpanError::CouldNotLoad) => {}
        Ok(page) => assert!(!page.complete, "a read that ran out of time is never whole"),
        Err(other) => panic!("expected could-not-load, got {other:?}"),
    }
    let outcome = chain(window, NOW, None, pages);
    assert!(outcome.request.is_none(), "nothing is sent");
    assert!(failure_words_of(&outcome.panel).contains(COULD_NOT_LOAD));
}

/// E5 carried into windows: a page that fails mid-window sends nothing.
#[test]
fn m6_a_failed_page_mid_window_sends_nothing() {
    for window in time_windows(NOW) {
        let bounds = bounds_of(window, NOW);
        let end = until(bounds);
        let pages = move |index: usize| match index {
            0 => PageAnswer::Page(raw_page(
                (0..10u64)
                    .map(|k| raw_text(900 - k, Some(end - (k as i64 + 1) * SECOND), "m6-in-window"))
                    .collect(),
                true,
                0,
            )),
            _ => PageAnswer::Failed,
        };
        let outcome = chain(window, NOW, None, pages);
        assert!(outcome.request.is_none(), "{window:?}: nothing is sent");
        assert!(
            failure_words_of(&outcome.panel).contains(COULD_NOT_LOAD),
            "{window:?}"
        );
    }
}

/// M6-12 end to end: raw pages → the real reader with the attempt's bounds
/// → the controller → the dispatched request, for every time window.
#[test]
fn f3_end_to_end_every_time_window_dispatches_only_its_own_messages() {
    for window in time_windows(NOW) {
        let bounds = bounds_of(window, NOW);
        let outcome = chain(window, NOW, None, paged(raw_edges(bounds)));
        let request = outcome
            .request
            .unwrap_or_else(|| panic!("{window:?}: the window's messages are sent"));
        assert_eq!(texts(&request), sorted(&EDGE_KEPT), "{window:?}");
    }
}

// ===========================================================================
// E15: refusals dispatch nothing
// ===========================================================================

/// M6-3, E15: a custom end before or at its start is refused; nothing is
/// gathered or sent, even with "Don't ask again" set.
#[test]
fn e15_custom_end_before_or_at_start_dispatches_nothing() {
    let start_ms = NOW - 5 * HOUR;
    for end_ms in [start_ms - MIN, start_ms] {
        let window = Window::Custom { start_ms, end_ms };
        assert_eq!(
            resolve(window, NOW, &SystemZone),
            Err(WindowError::EndNotAfterStart)
        );
        assert_eq!(
            WindowError::EndNotAfterStart.words(),
            "The end must be after the start."
        );
        let mut controller = controller();
        let settings = ready_dont_ask();
        expect_nothing(
            controller.choose_window(&settings, &conv(), window, NOW),
            "a refused range gathers nothing",
        );
        assert!(!controller.in_progress(&conv()));
        assert!(!controller.is_gathering(&conv()));
        assert!(!is_busy_or_shown(&controller.panel(&conv())));
        // No attempt is waiting: a span arriving for any attempt sends nothing.
        for attempt in 0..8 {
            expect_nothing(
                controller.span_loaded(
                    &settings,
                    &conv(),
                    attempt,
                    Ok(span(vec![entry(1, Some(start_ms), "m6-refused")])),
                ),
                "no attempt was started",
            );
        }
    }
}

/// M6-4, E15: a custom start in the future has no messages: nothing is
/// gathered or sent.
#[test]
fn e15_custom_start_in_the_future_dispatches_nothing() {
    let window = Window::Custom {
        start_ms: NOW + MIN,
        end_ms: NOW + HOUR,
    };
    assert_eq!(
        resolve(window, NOW, &SystemZone),
        Err(WindowError::StartInFuture)
    );
    assert_eq!(
        WindowError::StartInFuture.words(),
        "No messages in this window."
    );
    let mut controller = controller();
    let settings = ready_dont_ask();
    expect_nothing(
        controller.choose_window(&settings, &conv(), window, NOW),
        "a future start gathers nothing",
    );
    assert!(!controller.in_progress(&conv()));
    assert!(!is_busy_or_shown(&controller.panel(&conv())));
}

/// M6-5, E15: a window with no messages sends nothing and is not shown as a
/// summary under way.
#[test]
fn e15_a_window_with_no_messages_dispatches_nothing() {
    for window in time_windows(NOW) {
        let bounds = bounds_of(window, NOW);
        let mut controller = controller();
        let settings = ready_dont_ask();
        let attempt = start(&mut controller, &settings, window, NOW);
        expect_nothing(
            controller.span_loaded(
                &settings,
                &conv(),
                attempt,
                Ok(span(vec![
                    entry(1, Some(since(bounds) - HOUR), "m6-too-old"),
                    entry(2, Some(until(bounds) + HOUR), "m6-too-new"),
                ])),
            ),
            "nothing in the window",
        );
        assert!(!is_busy_or_shown(&controller.panel(&conv())), "{window:?}");
        assert!(!controller.in_progress(&conv()));
    }
}

/// M6-4, E15: a custom end in the future is taken as now, so a message after
/// the moment of choosing is not in it.
#[test]
fn e15_a_custom_end_in_the_future_is_taken_as_now() {
    let window = Window::Custom {
        start_ms: NOW - HOUR,
        end_ms: NOW + DAY,
    };
    let mut controller = controller();
    let settings = ready_dont_ask();
    let attempt = start(&mut controller, &settings, window, NOW);
    let (_, bounds) = controller.span_window(&conv(), attempt).unwrap();
    assert_eq!(bounds.until_ms, Some(NOW));
    let request = expect_dispatch(controller.span_loaded(
        &settings,
        &conv(),
        attempt,
        Ok(span(vec![
            entry(1, Some(NOW - 10 * MIN), "m6-before-now"),
            entry(2, Some(NOW + 10 * MIN), "m6-after-now"),
        ])),
    ));
    assert_eq!(texts(&request), sorted(&["m6-before-now"]));
}

// ===========================================================================
// E14: the window is fixed when chosen
// ===========================================================================

/// M6-13, E14: Try again after a failed read re-reads with the SAME start and
/// end, however much later it is; a message that arrived after the original
/// end is not sent.
#[test]
fn e14_try_again_after_a_failed_read_reuses_the_same_bounds() {
    for window in time_windows(NOW) {
        let original = bounds_of(window, NOW);
        let mut controller = controller();
        let settings = ready_dont_ask();
        let attempt = start(&mut controller, &settings, window, NOW);
        expect_nothing(
            controller.span_loaded(&settings, &conv(), attempt, Err(SpanError::CouldNotLoad)),
            "a failed read sends nothing",
        );
        assert!(matches!(controller.panel(&conv()), Panel::Failed(_)));
        // Two hours pass before Try again.
        let again = expect_load(controller.try_again(&settings, &conv()));
        assert!(again != attempt);
        assert_eq!(
            controller.span_window(&conv(), again),
            Some((window, original)),
            "{window:?}: Try again keeps the original start and end"
        );
        let late = until(original) + 2 * HOUR - MIN;
        let request = expect_dispatch(controller.span_loaded(
            &settings,
            &conv(),
            again,
            Ok(span(vec![
                entry(1, Some(until(original) - SECOND), "m6-in-original"),
                entry(2, Some(late), "m6-arrived-after-the-original-end"),
            ])),
        ));
        assert_eq!(texts(&request), sorted(&["m6-in-original"]), "{window:?}");
    }
}

/// M6-13, E14: Try again after the summary itself failed never reaches past
/// the original end either, whether it re-reads or re-sends.
#[test]
fn e14_try_again_after_a_failed_summary_reuses_the_same_bounds() {
    let window = Window::LastHour;
    let original = bounds_of(window, NOW);
    let mut controller = controller();
    let settings = ready_dont_ask();
    let attempt = start(&mut controller, &settings, window, NOW);
    expect_dispatch(controller.span_loaded(
        &settings,
        &conv(),
        attempt,
        Ok(span(vec![entry(1, Some(NOW - MIN), "m6-in-original")])),
    ));
    controller.finished(&settings, &conv(), attempt, Err(SummarizeError::TimedOut));
    assert!(matches!(controller.panel(&conv()), Panel::Failed(_)));
    match controller.try_again(&settings, &conv()) {
        Step::LoadSpan { attempt: again } => {
            assert_eq!(
                controller.span_window(&conv(), again),
                Some((window, original))
            );
            let request = expect_dispatch(controller.span_loaded(
                &settings,
                &conv(),
                again,
                Ok(span(vec![
                    entry(1, Some(NOW - MIN), "m6-in-original"),
                    entry(2, Some(NOW + 30 * MIN), "m6-arrived-after-the-original-end"),
                ])),
            ));
            assert_eq!(texts(&request), sorted(&["m6-in-original"]));
        }
        Step::Dispatch { request, .. } => {
            assert_eq!(texts(&request), sorted(&["m6-in-original"]));
        }
        Step::Nothing => panic!("Try again does something"),
        Step::Ask { .. } => panic!("Try again never asks a question"),
    }
}

/// M6-13, E14 (the challenge's serious finding): a Send long after the
/// question re-reads with the SAME bounds. With "Don't ask again" ticked on
/// that Send, the re-read goes straight out, and still carries nothing that
/// arrived after the original end.
#[test]
fn e14_a_stale_send_rereads_with_the_same_bounds_and_sends_nothing_newer() {
    for window in time_windows(NOW) {
        let original = bounds_of(window, NOW);
        let mut controller = controller();
        let mut settings = ready();
        let attempt = start(&mut controller, &settings, window, NOW);
        expect_nothing(
            controller.span_loaded(
                &settings,
                &conv(),
                attempt,
                Ok(span(vec![entry(
                    1,
                    Some(until(original) - MIN),
                    "m6-confirmed",
                )])),
            ),
            "the question is asked",
        );
        controller.expire_question_for_test(&conv());
        let again = expect_load(controller.send(&mut settings, &conv(), true));
        assert_eq!(
            controller.span_window(&conv(), again),
            Some((window, original)),
            "{window:?}: a stale Send keeps the original start and end"
        );
        let request = expect_dispatch(controller.span_loaded(
            &settings,
            &conv(),
            again,
            Ok(span(vec![
                entry(1, Some(until(original) - MIN), "m6-confirmed"),
                entry(
                    2,
                    Some(until(original) + SECOND),
                    "m6-arrived-after-the-question",
                ),
                entry(3, Some(until(original) + 3 * HOUR), "m6-arrived-much-later"),
            ])),
        ));
        assert_eq!(texts(&request), sorted(&["m6-confirmed"]), "{window:?}");
    }
}

/// E14, F1: a stale Send without "Don't ask again" re-reads and asks again;
/// nothing leaves until the second Send, and that one is the original window.
#[test]
fn e14_a_stale_send_without_dont_ask_asks_again_before_anything_leaves() {
    let window = Window::LastHour;
    let original = bounds_of(window, NOW);
    let mut controller = controller();
    let mut settings = ready();
    let attempt = start(&mut controller, &settings, window, NOW);
    controller.span_loaded(
        &settings,
        &conv(),
        attempt,
        Ok(span(vec![entry(1, Some(NOW - MIN), "m6-confirmed")])),
    );
    controller.expire_question_for_test(&conv());
    let again = expect_load(controller.send(&mut settings, &conv(), false));
    assert_eq!(
        controller.span_window(&conv(), again),
        Some((window, original))
    );
    expect_nothing(
        controller.span_loaded(
            &settings,
            &conv(),
            again,
            Ok(span(vec![
                entry(1, Some(NOW - MIN), "m6-confirmed"),
                entry(2, Some(NOW + 10 * MIN), "m6-newer"),
            ])),
        ),
        "the question is asked again with the fresh count",
    );
    assert!(matches!(controller.panel(&conv()), Panel::Confirm(_)));
    let request = expect_dispatch(controller.send(&mut settings, &conv(), false));
    assert_eq!(texts(&request), sorted(&["m6-confirmed"]));
}

/// M6-13, E14: "Summarize again" works the window out afresh at the moment it
/// is clicked, and asks first unless "Don't ask again" is set.
#[test]
fn e14_summarize_again_works_the_window_out_afresh_and_asks_first() {
    for dont_ask in [false, true] {
        let mut controller = controller();
        let mut settings = if dont_ask { ready_dont_ask() } else { ready() };
        let attempt = start(&mut controller, &settings, Window::LastHour, NOW);
        controller.span_loaded(
            &settings,
            &conv(),
            attempt,
            Ok(span(vec![entry(1, Some(NOW - MIN), "m6-first")])),
        );
        if !dont_ask {
            expect_dispatch(controller.send(&mut settings, &conv(), false));
        }
        controller.finished(&settings, &conv(), attempt, Ok(fictional_summary()));
        assert!(matches!(controller.panel(&conv()), Panel::Ready(_)));

        let later = NOW + 2 * HOUR;
        let again = expect_load(controller.summarize_again(&settings, &conv(), later));
        assert_eq!(
            controller.span_window(&conv(), again),
            Some((Window::LastHour, bounds_of(Window::LastHour, later)))
        );
        let step = controller.span_loaded(
            &settings,
            &conv(),
            again,
            Ok(span(vec![
                entry(1, Some(NOW - MIN), "m6-first"),
                entry(2, Some(later - MIN), "m6-fresh"),
            ])),
        );
        if dont_ask {
            assert_eq!(texts(&expect_dispatch(step)), sorted(&["m6-fresh"]));
        } else {
            expect_nothing(step, "Summarize again asks first");
            assert!(matches!(controller.panel(&conv()), Panel::Confirm(_)));
        }
    }
}

/// E10 (amended): the kept summary carries its window and the start and end
/// it covered; choosing another window makes a new one in its place.
#[test]
fn e10_one_kept_summary_with_its_window_and_times() {
    let mut controller = controller();
    let settings = ready_dont_ask();
    let attempt = start(&mut controller, &settings, Window::LastHour, NOW);
    controller.span_loaded(
        &settings,
        &conv(),
        attempt,
        Ok(span(vec![entry(1, Some(NOW - MIN), "m6-first")])),
    );
    controller.finished(&settings, &conv(), attempt, Ok(fictional_summary()));
    let details = controller.details(&conv()).expect("kept").clone();
    assert_eq!(details.window, Window::LastHour);
    assert_eq!(details.bounds, bounds_of(Window::LastHour, NOW));

    let later = NOW + MIN;
    let again =
        expect_load(controller.choose_window(&settings, &conv(), Window::Last24Hours, later));
    controller.span_loaded(
        &settings,
        &conv(),
        again,
        Ok(span(vec![entry(1, Some(NOW - 5 * HOUR), "m6-second")])),
    );
    controller.finished(&settings, &conv(), again, Ok(fictional_summary()));
    let details = controller.details(&conv()).expect("kept").clone();
    assert_eq!(details.window, Window::Last24Hours);
    assert_eq!(details.bounds, bounds_of(Window::Last24Hours, later));
    // A stale result for the replaced attempt changes nothing.
    expect_nothing(
        controller.finished(&settings, &conv(), attempt, Ok(fictional_summary())),
        "a result for a replaced attempt",
    );
    assert_eq!(
        controller.details(&conv()).unwrap().window,
        Window::Last24Hours
    );
}

// ===========================================================================
// E9 in the controller and the words: never more than 1,000, the real count
// ===========================================================================

/// M6-6, E9: a time window never sends more than 1,000 messages, keeps the
/// newest, and the words say "older ones were left out" with the real count.
#[test]
fn e9_a_time_window_never_sends_more_than_1000() {
    let window = Window::LastHour;
    let bounds = bounds_of(window, NOW);
    let mut controller = controller();
    let settings = ready_dont_ask();
    let attempt = start(&mut controller, &settings, window, NOW);
    let request = expect_dispatch(controller.span_loaded(
        &settings,
        &conv(),
        attempt,
        Ok(inside_span(bounds, 1_200, 20)),
    ));
    assert_eq!(request.entries.len(), MESSAGE_CAP);
    assert!(
        request.entries[0].text.starts_with("m6-inside-00200"),
        "the newest 1,000 are kept"
    );
    let details = controller.details(&conv()).unwrap().clone();
    assert_eq!(details.covered, 1_000);
    let words = cap_words(&details).expect("the cut is said");
    assert!(
        words.contains("Covers the latest 1,000 messages in this window; older ones were left out"),
        "{words}"
    );
}

/// M6-7, E9: from the read point, the newest 1,000 "of about N".
#[test]
fn e9_since_your_last_read_over_the_cap_says_of_about() {
    let mut controller = controller();
    let settings = ready_dont_ask();
    let attempt = expect_load(controller.click(&settings, &conv()));
    controller.note_span_facts(
        &conv(),
        attempt,
        SpanFacts {
            total_about: Some(1_230),
            ..Default::default()
        },
    );
    let entries = (1..=1_230u64)
        .map(|id| {
            entry(
                id,
                Some(NOW - DAY + id as i64 * MIN),
                &format!("m6-missed-{id:05}"),
            )
        })
        .collect();
    let request =
        expect_dispatch(controller.span_loaded(&settings, &conv(), attempt, Ok(span(entries))));
    assert_eq!(request.entries.len(), MESSAGE_CAP);
    let details = controller.details(&conv()).unwrap().clone();
    let words = cap_words(&details).expect("the cut is said");
    assert!(
        words.contains("Covers the latest 1,000 of about 1,230 messages"),
        "{words}"
    );
}

/// E9: when the characters run out first, the words name the number actually
/// sent, never 1,000.
#[test]
fn e9_the_character_cap_words_say_the_real_count() {
    let window = Window::LastHour;
    let bounds = bounds_of(window, NOW);
    let mut controller = controller();
    let settings = ready_dont_ask();
    let attempt = start(&mut controller, &settings, window, NOW);
    let request = expect_dispatch(controller.span_loaded(
        &settings,
        &conv(),
        attempt,
        Ok(inside_span(bounds, 1_000, 400)),
    ));
    let sent = request.entries.len();
    assert!(sent < 1_000, "400,000 characters do not fit: {sent}");
    assert!(request.text_len() <= CHARACTER_CAP);
    let details = controller.details(&conv()).unwrap().clone();
    assert_eq!(details.covered, sent);
    let words = cap_words(&details).expect("the cut is said");
    assert!(
        words.contains(&format!("Covers the latest {sent} messages in this window")),
        "{words}"
    );
    assert!(words.contains(OLDER_LEFT_OUT), "{words}");
    assert!(!words.contains("1,000"), "{words}");
    let confirm = confirm_words(&details, SERVICE_NAME);
    assert!(!confirm.contains("1,000"), "{confirm}");
}

/// E9: after a too-large retry the words name the half actually sent, for
/// the read point and for a time window.
#[test]
fn e9_a_too_large_retry_words_say_the_real_count() {
    for window in [Window::SinceLastRead, Window::LastHour] {
        let mut controller = controller();
        let settings = ready_dont_ask();
        let attempt = start(&mut controller, &settings, window, NOW);
        let entries = (1..=10u64)
            .map(|id| {
                entry(
                    id,
                    Some(NOW - 30 * MIN + id as i64 * MIN),
                    &format!("m6-line-{id:02}"),
                )
            })
            .collect();
        let first =
            expect_dispatch(controller.span_loaded(&settings, &conv(), attempt, Ok(span(entries))));
        assert_eq!(first.entries.len(), 10);
        let second = expect_dispatch(controller.finished(
            &settings,
            &conv(),
            attempt,
            Err(SummarizeError::TooLarge),
        ));
        assert_eq!(second.entries.len(), 5);
        let details = controller.details(&conv()).unwrap().clone();
        assert_eq!(details.covered, 5);
        let words = cap_words(&details).expect("the cut is said");
        assert!(
            words.contains("Covers the latest 5 "),
            "{window:?}: {words}"
        );
    }
}

/// E9: a time window the reader could not read to its start says older ones
/// were left out, with the real count, even well under 1,000.
#[test]
fn e9_older_left_out_from_the_reader_is_said_under_the_cap() {
    let window = Window::Last24Hours;
    let bounds = bounds_of(window, NOW);
    let mut controller = controller();
    let settings = ready_dont_ask();
    let attempt = start(&mut controller, &settings, window, NOW);
    controller.note_span_facts(
        &conv(),
        attempt,
        SpanFacts {
            older_left_out: true,
            ..Default::default()
        },
    );
    expect_dispatch(controller.span_loaded(
        &settings,
        &conv(),
        attempt,
        Ok(inside_span(bounds, 120, 20)),
    ));
    let details = controller.details(&conv()).unwrap().clone();
    let words = cap_words(&details).expect("the cut is said");
    assert!(
        words.contains("Covers the latest 120 messages in this window; older ones were left out"),
        "{words}"
    );
}

// ===========================================================================
// M6-19: the menu while a summary is under way changes nothing
// ===========================================================================

#[test]
fn m6_19_the_menu_while_gathering_or_confirming_replaces_the_attempt_and_while_loading_changes_nothing()
 {
    let others = |now: i64| {
        let mut windows = time_windows(now);
        windows.push(Window::SinceLastRead);
        windows
    };

    // Gathering: choosing a window drops the attempt and starts the chosen
    // window; nothing from the old attempt is ever sent.
    for window in others(NOW + MIN) {
        let mut controller = controller();
        let settings = ready();
        let old = start(&mut controller, &settings, Window::LastHour, NOW);
        expect_nothing(
            controller.click(&settings, &conv()),
            "click while gathering",
        );
        let new = expect_load(controller.choose_window(&settings, &conv(), window, NOW + MIN));
        assert_ne!(old, new, "{window:?}: a new attempt");
        assert_eq!(controller.span_window(&conv(), old), None, "{window:?}");
        assert_eq!(
            controller
                .span_window(&conv(), new)
                .map(|(window, _)| window),
            Some(window)
        );
        expect_nothing(
            controller.span_loaded(
                &settings,
                &conv(),
                old,
                Ok(span(vec![entry(
                    1,
                    Some(NOW - MIN),
                    "m6-from-the-old-attempt",
                )])),
            ),
            "a late span for the dropped attempt",
        );
        assert!(
            controller.is_gathering(&conv()),
            "{window:?}: the new attempt is still gathering"
        );
        expect_nothing(
            controller.send(&mut ready(), &conv(), false),
            "Send is not open while gathering",
        );
    }

    // Confirming: choosing a window drops the open question and starts the
    // chosen window; the old question's Send and span send nothing.
    let mut controller = controller();
    let mut settings = ready();
    let old = start(&mut controller, &settings, Window::LastHour, NOW);
    expect_nothing(
        controller.span_loaded(
            &settings,
            &conv(),
            old,
            Ok(span(vec![
                entry(1, Some(NOW - MIN), "m6-from-the-old-question"),
                entry(2, Some(NOW - 2 * HOUR), "m6-outside"),
            ])),
        ),
        "the question is asked",
    );
    assert!(matches!(controller.panel(&conv()), Panel::Confirm(_)));
    let new = start(&mut controller, &settings, Window::Last24Hours, NOW + MIN);
    assert!(controller.is_gathering(&conv()));
    expect_nothing(
        controller.send(&mut settings, &conv(), false),
        "Send on the dropped question",
    );
    expect_nothing(
        controller.span_loaded(
            &settings,
            &conv(),
            old,
            Ok(span(vec![entry(3, Some(NOW - MIN), "m6-late-old-span")])),
        ),
        "a late span for the dropped question",
    );
    expect_nothing(
        controller.finished(&settings, &conv(), old, Ok(fictional_summary())),
        "a late answer for the dropped question",
    );
    expect_nothing(
        controller.span_loaded(
            &settings,
            &conv(),
            new,
            Ok(span(vec![
                entry(4, Some(NOW - MIN), "m6-confirmed"),
                entry(5, Some(NOW - 30 * HOUR), "m6-outside-the-new-window"),
            ])),
        ),
        "the new question is asked",
    );
    assert_eq!(
        controller.details(&conv()).unwrap().window,
        Window::Last24Hours
    );
    let original = controller.details(&conv()).unwrap().bounds;
    let request = expect_dispatch(controller.send(&mut settings, &conv(), false));
    assert_eq!(texts(&request), sorted(&["m6-confirmed"]));
    let attempt = new;

    // Loading.
    for window in others(NOW + MIN) {
        expect_nothing(
            controller.choose_window(&settings, &conv(), window, NOW + MIN),
            "the menu while the summary is being made",
        );
    }
    expect_nothing(
        controller.summarize_again(&settings, &conv(), NOW + MIN),
        "Summarize again while busy",
    );
    assert!(controller.is_loading(&conv(), attempt));
    controller.finished(&settings, &conv(), attempt, Ok(fictional_summary()));
    assert!(matches!(controller.panel(&conv()), Panel::Ready(_)));
    assert_eq!(controller.details(&conv()).unwrap().bounds, original);
}

// ===========================================================================
// E3: "Don't ask again" for every window; nothing without Send otherwise
// ===========================================================================

/// M6-11, E3: "Don't ask again for this conversation" goes straight to the
/// summary whichever window is chosen.
#[test]
fn e3_dont_ask_again_applies_to_every_window() {
    for window in all_windows(NOW) {
        let mut controller = controller();
        let settings = ready_dont_ask();
        let attempt = start(&mut controller, &settings, window, NOW);
        let step = controller.span_loaded(
            &settings,
            &conv(),
            attempt,
            Ok(span(vec![entry(1, Some(time_inside(window)), "m6-one")])),
        );
        assert_eq!(
            texts(&expect_dispatch(step)),
            sorted(&["m6-one"]),
            "{window:?}"
        );
    }
}

/// F1, E3: without "Don't ask again", no window dispatches anything before
/// Send; Cancel sends nothing and a later Send is refused.
#[test]
fn f1_without_dont_ask_no_window_dispatches_before_send() {
    for window in all_windows(NOW) {
        let mut controller = controller();
        let mut settings = ready();
        let attempt = start(&mut controller, &settings, window, NOW);
        expect_nothing(
            controller.span_loaded(
                &settings,
                &conv(),
                attempt,
                Ok(span(vec![entry(1, Some(time_inside(window)), "m6-one")])),
            ),
            "nothing leaves before Send",
        );
        assert!(
            matches!(controller.panel(&conv()), Panel::Confirm(_)),
            "{window:?}"
        );
        controller.cancel(&conv());
        expect_nothing(
            controller.send(&mut settings, &conv(), false),
            "Send after Cancel",
        );
        assert!(settings.dont_ask.is_empty());
    }
}

// ===========================================================================
// Words
// ===========================================================================

/// E3 (amended): the Send step names the window and counts what is sent.
#[test]
fn e3_the_send_step_names_each_window() {
    let cases = [
        (Window::SinceLastRead, "since your last read"),
        (Window::LastHour, "from the last hour"),
        (Window::SinceLastNight, "since last night"),
        (Window::Last24Hours, "in the last 24 hours"),
    ];
    for (window, named) in cases {
        let mut controller = controller();
        let settings = ready();
        let attempt = start(&mut controller, &settings, window, NOW);
        controller.span_loaded(
            &settings,
            &conv(),
            attempt,
            Ok(span(vec![
                entry(1, Some(NOW - 30 * MIN), "m6-a"),
                entry(2, Some(NOW - 20 * MIN), "m6-b"),
                entry(3, Some(NOW - 10 * MIN), "m6-c"),
            ])),
        );
        let details = controller.details(&conv()).expect("asking").clone();
        assert_eq!(details.window, window);
        let words = confirm_words(&details, SERVICE_NAME);
        assert!(words.contains(named), "{window:?}: {words}");
        assert!(words.contains("3 messages"), "{window:?}: {words}");
        assert!(!words.to_lowercase().contains("you last read"), "{words}");
        let bounds = bounds_of(window, NOW);
        assert!(window_words(&window, &bounds, NOW).contains(named));
    }
}

/// M6-20, E3: a custom range is named by its start and end in local time,
/// with the year only when it is not the current year.
#[test]
fn e3_a_custom_window_is_named_by_its_times_with_the_year_when_not_current() {
    let local = |y: i32, m: u32, d: u32, h: u32, min: u32| {
        Local
            .from_local_datetime(
                &NaiveDate::from_ymd_opt(y, m, d)
                    .unwrap()
                    .and_hms_opt(h, min, 0)
                    .unwrap(),
            )
            .earliest()
            .expect("an ordinary local time")
            .timestamp_millis()
    };
    let now = local(2026, 12, 7, 12, 0);
    let window = Window::Custom {
        start_ms: local(2026, 12, 5, 16, 10),
        end_ms: local(2026, 12, 6, 9, 0),
    };
    let bounds = resolve(window, now, &SystemZone).unwrap();
    let words = window_words(&window, &bounds, now);
    assert!(
        words.contains("from Dec 5, 4:10 PM to Dec 6, 9:00 AM"),
        "{words}"
    );
    assert!(
        !words.contains("2026"),
        "the current year is not named: {words}"
    );

    let last_year = Window::Custom {
        start_ms: local(2025, 6, 10, 16, 10),
        end_ms: local(2025, 6, 11, 9, 0),
    };
    let bounds = resolve(last_year, now, &SystemZone).unwrap();
    let words = window_words(&last_year, &bounds, now);
    assert!(words.contains("2025"), "another year is named: {words}");
    assert!(
        words.contains("Jun 10") && words.contains("Jun 11"),
        "{words}"
    );
    assert_eq!(Local.timestamp_millis_opt(now).unwrap().year(), 2026);
}

fn panel_source() -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let view = root.join("src/views/app_window/catch_up.rs");
    assert!(view.exists(), "the panel's source is where this test looks");
    let mut text = String::new();
    for file in [
        "src/views/app_window/catch_up.rs",
        "src/catch_up/words.rs",
        "src/catch_up/controller.rs",
        "src/catch_up/window.rs",
        "src/catch_up/render.rs",
    ] {
        if let Ok(contents) = std::fs::read_to_string(root.join(file)) {
            text.push_str(&contents);
            text.push('\n');
        }
    }
    text
}

/// M6-14, wording (owner, 7 December 2026: "\"since your last read\" not
/// \"since you last read\""): the old wording appears nowhere in the panel's
/// source, and "Nothing new since your last read." is there.
#[test]
fn wording_you_last_read_appears_nowhere_in_the_panel_source() {
    let source = panel_source();
    let old = ["you", " last read"].concat();
    assert!(
        !source.to_lowercase().contains(&old),
        "the old wording is still in the panel's source"
    );
    assert!(source.contains("Nothing new since your last read."));
    assert!(source.contains("Since your last read"));
}

/// E11 (replaced): Today, Yesterday and today, and Last 50 are gone.
#[test]
fn e11_the_old_span_choices_are_gone() {
    let source = panel_source();
    for old in [
        "\"Yesterday and today\"",
        "\"Last 50 messages\"",
        "SpanChoice",
    ] {
        assert!(
            !source.contains(old),
            "{old} is still in the panel's source"
        );
    }
}

/// E11 (replaced): with nothing new since the read point nothing is sent and
/// nothing is shown as under way; a time window can still be chosen from the
/// same place.
#[test]
fn e11_nothing_new_since_your_last_read_sends_nothing_and_offers_the_menu() {
    let mut controller = controller();
    let settings = ready_dont_ask();
    let attempt = expect_load(controller.click(&settings, &conv()));
    expect_nothing(
        controller.span_loaded(&settings, &conv(), attempt, Ok(span(Vec::new()))),
        "nothing new",
    );
    assert!(!is_busy_or_shown(&controller.panel(&conv())));
    assert!(!controller.in_progress(&conv()));
    expect_load(controller.choose_window(&settings, &conv(), Window::LastHour, NOW));
}

// ===========================================================================
// The read point: "Since your last read" keeps E2 and no time rule cuts it
// ===========================================================================

/// "Never less than the New messages line" applies to "Since your last
/// read": it has no time bounds, and every message the reader found after the
/// point travels, however old or new its time.
#[test]
fn read_point_since_your_last_read_has_no_time_bounds_and_cuts_nothing_by_time() {
    let mut controller = controller();
    let settings = ready_dont_ask();
    let attempt = expect_load(controller.click(&settings, &conv()));
    assert_eq!(
        controller.span_window(&conv(), attempt),
        Some((
            Window::SinceLastRead,
            Bounds {
                since_ms: None,
                until_ms: None
            }
        ))
    );
    let request = expect_dispatch(controller.span_loaded(
        &settings,
        &conv(),
        attempt,
        Ok(span(vec![
            entry(1, Some(NOW - 30 * DAY), "m6-weeks-old"),
            entry(2, Some(NOW - 2 * DAY), "m6-days-old"),
            entry(3, Some(NOW + 5 * MIN), "m6-gathered-later"),
        ])),
    ));
    assert_eq!(
        texts(&request),
        sorted(&["m6-weeks-old", "m6-days-old", "m6-gathered-later"])
    );
}

/// The reader from the point: every message after the point is kept whatever
/// its time (out of order, weeks old), and the point and below never are.
#[test]
fn read_point_the_reader_ignores_times_and_stops_at_the_point() {
    let no_bounds = Bounds {
        since_ms: None,
        until_ms: None,
    };
    let mut items = Vec::new();
    for id in (490..=520u64).rev() {
        let age = if id % 3 == 0 {
            40 * DAY
        } else {
            (520 - id as i64) * HOUR
        };
        items.push(raw_text(id, Some(NOW - age), "m6-thread"));
    }
    let (result, _) = read_with(Some(500), no_bounds, paged(items));
    let page = result.expect("readable");
    assert!(page.complete);
    assert_eq!(sendable_ids(&page), (501..=520).collect::<Vec<u64>>());
    assert!(!page.older_left_out, "the point was reached");

    let outcome = chain(
        Window::SinceLastRead,
        NOW,
        Some(500),
        paged(
            (490..=520u64)
                .rev()
                .map(|id| raw_text(id, Some(NOW - 40 * DAY + id as i64), "m6-thread"))
                .collect(),
        ),
    );
    assert_eq!(outcome.request.expect("sent").entries.len(), 20);
}

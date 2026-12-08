//! Refusal tests for the one send gate (`CatchUpController::dispatch_counted`).
//!
//! Rule under test: messages leave the computer only as a "counted set": the
//! exact message ids counted for the person's confirmed window, either the
//! count they saw on the question they answered with Send, or, under "Don't
//! ask again", the count recorded when the run starts (the one the panel then
//! shows). Every path that sends goes through the gate; anything else is
//! refused and a fresh question is shown instead.
//!
//! Each test names the path it covers and asserts that the ids dispatched
//! equal the ids counted (and shown), and that a mismatch is refused.
use crate::catch_up::controller::{
    Basis, CatchUpController, Counted, Gathered, LoadedSpan, Panel, SpanEntry, SpanError,
    SpanFacts, Step,
};
use crate::catch_up::settings::CatchUpSettings;
use crate::catch_up::summarizer::{SummarizeError, Summary, SummaryRequest};
use crate::catch_up::window::Window;
use crate::domain::ids::{ConversationId, MessageId, UserId};
use crate::domain::message::{MessageFragment, MessageRecord, MessageSendState};

const CONV: &str = "conv-gate-1";

fn conv() -> ConversationId {
    ConversationId::new(CONV)
}

fn entry(id: u64, author: &str, text: &str) -> SpanEntry {
    SpanEntry {
        record: MessageRecord {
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
        },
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

fn settings(dont_ask: bool) -> CatchUpSettings {
    let mut settings = CatchUpSettings {
        enabled: true,
        assistant_ready: true,
        ..Default::default()
    };
    if dont_ask {
        settings.dont_ask.insert(CONV.into());
    }
    settings
}

fn two() -> Vec<SpanEntry> {
    vec![entry(11, "alice", "hi"), entry(12, "bob", "yo")]
}

fn texts(request: &SummaryRequest) -> Vec<String> {
    request.entries.iter().map(|e| e.text.clone()).collect()
}

fn ids(list: &[&str]) -> Vec<String> {
    list.iter().map(|id| id.to_string()).collect()
}

/// Reads `entries` for a click, noting the read point and the loader's newest.
fn read(
    controller: &mut CatchUpController,
    settings: &CatchUpSettings,
    newest: u64,
    entries: Vec<SpanEntry>,
) -> Step {
    let Step::LoadSpan { attempt } = controller.click(settings, &conv()) else {
        panic!("expected a load")
    };
    controller.note_point(&conv(), attempt, Some(MessageId::new("10")));
    controller.note_span_facts(
        &conv(),
        attempt,
        SpanFacts {
            newest_message: Some(newest),
            ..SpanFacts::default()
        },
    );
    controller.span_loaded(settings, &conv(), attempt, Ok(span(entries)))
}

/// A question with `two()` counted, open and ready to Send.
fn question(settings: &CatchUpSettings) -> CatchUpController {
    let mut controller = CatchUpController::new("Claude");
    let step = read(&mut controller, settings, 12, two());
    assert!(matches!(step, Step::Nothing));
    assert!(matches!(controller.panel(&conv()), Panel::Confirm(_)));
    assert_eq!(controller.counted_ids(&conv()).unwrap(), ids(&["11", "12"]));
    controller
}

fn shown_count(controller: &CatchUpController) -> usize {
    match controller.panel(&conv()) {
        Panel::Confirm(disclosure) => disclosure.count,
        other => panic!("expected the question, got {other:?}"),
    }
}

// -- Send, fresh ------------------------------------------------------------

#[test]
fn send_fresh_dispatches_exactly_the_counted_ids() {
    let mut settings = settings(false);
    let mut controller = question(&settings);
    assert_eq!(shown_count(&controller), 2);
    let Step::Dispatch { request, .. } = controller.send(&mut settings, &conv(), false) else {
        panic!("Send dispatches")
    };
    assert_eq!(texts(&request), ["hi", "yo"]);
    assert_eq!(controller.counted_ids(&conv()).unwrap(), ids(&["11", "12"]));
    assert!(!settings.dont_ask.contains(CONV), "unticked: not saved");
}

// -- Send, stale ------------------------------------------------------------

#[test]
fn send_stale_reads_the_counted_range_and_dispatches_only_what_was_counted() {
    let mut settings = settings(false);
    let mut controller = question(&settings);
    controller.expire_question_for_test(&conv());
    let Step::LoadSpan { attempt } = controller.send(&mut settings, &conv(), true) else {
        panic!("a stale Send reads again")
    };
    let range = controller.span_range(&conv(), attempt);
    assert_eq!(range.point, Some(MessageId::new("10")));
    assert_eq!(range.at_or_before, Some(MessageId::new("12")));
    // Messages that arrived since are read but are outside the range: they
    // never go.
    let mut later = two();
    later.push(entry(13, "carol", "arrived later"));
    let step = controller.span_loaded(&settings, &conv(), attempt, Ok(span(later)));
    let Step::Dispatch { request, .. } = step else {
        panic!("unchanged, ticked: goes, got {step:?}")
    };
    assert_eq!(texts(&request), ["hi", "yo"]);
    assert_eq!(controller.counted_ids(&conv()).unwrap(), ids(&["11", "12"]));
    assert!(controller.take_dont_ask_to_save(&conv()));
}

#[test]
fn send_stale_that_differs_from_what_was_counted_is_refused_and_asked_again() {
    for changed in [
        vec![entry(11, "alice", "hi")],
        vec![entry(11, "alice", "hi"), entry(12, "bob", "edited")],
        vec![
            entry(9, "carol", "older"),
            entry(11, "alice", "hi"),
            entry(12, "bob", "yo"),
        ],
    ] {
        let mut settings = settings(false);
        let mut controller = question(&settings);
        controller.expire_question_for_test(&conv());
        let Step::LoadSpan { attempt } = controller.send(&mut settings, &conv(), true) else {
            panic!()
        };
        let step = controller.span_loaded(&settings, &conv(), attempt, Ok(span(changed.clone())));
        assert!(matches!(step, Step::Nothing), "{step:?}");
        // The question is shown again with the new count, and what it counted
        // is exactly what a Send on it would dispatch.
        assert_eq!(shown_count(&controller), changed.len());
        let counted = controller.counted_ids(&conv()).unwrap().to_vec();
        let expected: Vec<String> = changed.iter().map(|e| e.record.id.0.clone()).collect();
        assert_eq!(counted, expected);
        assert!(!settings.dont_ask.contains(CONV));
        assert!(!controller.take_dont_ask_to_save(&conv()));
    }
}

// -- Try again --------------------------------------------------------------

#[test]
fn try_again_after_a_failed_re_read_reads_the_same_range_and_asks_if_it_differs() {
    let mut settings = settings(false);
    let mut controller = question(&settings);
    controller.expire_question_for_test(&conv());
    let Step::LoadSpan { attempt } = controller.send(&mut settings, &conv(), true) else {
        panic!()
    };
    // The re-read fails.
    let failed = controller.span_loaded(&settings, &conv(), attempt, Err(SpanError::CouldNotLoad));
    assert!(matches!(failed, Step::Nothing));
    assert!(matches!(controller.panel(&conv()), Panel::Failed(_)));
    // The tick was not saved by the failure.
    assert!(!settings.dont_ask.contains(CONV));
    // Try again re-reads the question's own range.
    let Step::LoadSpan { attempt: again } = controller.try_again(&settings, &conv()) else {
        panic!("Try again reads")
    };
    let range = controller.span_range(&conv(), again);
    assert_eq!(range.point, Some(MessageId::new("10")));
    assert_eq!(range.at_or_before, Some(MessageId::new("12")));
    // Even with messages that arrived later, nothing goes unasked.
    let mut later = two();
    later.push(entry(13, "carol", "arrived later"));
    let step = controller.span_loaded(&settings, &conv(), again, Ok(span(later)));
    assert!(!matches!(step, Step::Dispatch { .. }), "{step:?}");
    // A set that differs from what was counted is asked about again.
    let mut controller = question(&settings);
    controller.expire_question_for_test(&conv());
    let Step::LoadSpan { attempt } = controller.send(&mut settings, &conv(), true) else {
        panic!()
    };
    controller.span_loaded(&settings, &conv(), attempt, Err(SpanError::CouldNotLoad));
    let Step::LoadSpan { attempt: again } = controller.try_again(&settings, &conv()) else {
        panic!()
    };
    let step = controller.span_loaded(
        &settings,
        &conv(),
        again,
        Ok(span(vec![entry(11, "alice", "hi")])),
    );
    assert!(matches!(step, Step::Nothing), "{step:?}");
    assert_eq!(controller.counted_ids(&conv()).unwrap(), ids(&["11"]));
}

#[test]
fn try_again_after_a_failed_first_read_counts_what_it_reads_and_dispatches_that() {
    let settings = settings(true);
    let mut controller = CatchUpController::new("Claude");
    let Step::LoadSpan { attempt } = controller.click(&settings, &conv()) else {
        panic!()
    };
    controller.span_loaded(&settings, &conv(), attempt, Err(SpanError::CouldNotLoad));
    let Step::LoadSpan { attempt } = controller.try_again(&settings, &conv()) else {
        panic!()
    };
    let step = controller.span_loaded(&settings, &conv(), attempt, Ok(span(two())));
    let Step::Dispatch { request, .. } = step else {
        panic!("saved don't-ask records its count and goes, got {step:?}")
    };
    // The count the panel then shows for the run is the ids sent.
    assert_eq!(texts(&request), ["hi", "yo"]);
    assert_eq!(controller.counted_ids(&conv()).unwrap(), ids(&["11", "12"]));
    let details = controller.details(&conv()).unwrap();
    assert_eq!((details.count, details.people), (2, 2));
}

#[test]
fn try_again_after_a_failed_run_is_a_new_count_and_a_new_question() {
    let mut settings = settings(false);
    let mut controller = question(&settings);
    let Step::Dispatch { attempt, .. } = controller.send(&mut settings, &conv(), false) else {
        panic!()
    };
    controller.finished(&settings, &conv(), attempt, Err(SummarizeError::Other));
    assert!(matches!(controller.panel(&conv()), Panel::Failed(_)));
    let Step::LoadSpan { attempt } = controller.try_again(&settings, &conv()) else {
        panic!()
    };
    // More messages arrived; the person is asked about the new count.
    let mut more = two();
    more.push(entry(13, "carol", "new"));
    let step = controller.span_loaded(&settings, &conv(), attempt, Ok(span(more)));
    assert!(matches!(step, Step::Nothing), "{step:?}");
    assert_eq!(shown_count(&controller), 3);
    assert_eq!(
        controller.counted_ids(&conv()).unwrap(),
        ids(&["11", "12", "13"])
    );
}

// -- The automatic resend and the recut -------------------------------------

#[test]
fn a_resend_after_a_connection_failure_sends_the_same_counted_ids() {
    let mut settings = settings(false);
    let mut controller = question(&settings);
    let Step::Dispatch { attempt, request } = controller.send(&mut settings, &conv(), false) else {
        panic!()
    };
    let step = controller.finished(
        &settings,
        &conv(),
        attempt,
        Err(SummarizeError::Unreachable),
    );
    let Step::Dispatch { request: again, .. } = step else {
        panic!("one resend, got {step:?}")
    };
    assert!(again == request);
    assert_eq!(controller.counted_ids(&conv()).unwrap(), ids(&["11", "12"]));
}

#[test]
fn a_too_large_recut_sends_only_the_newest_of_the_counted_ids() {
    let mut settings = settings(false);
    let mut controller = CatchUpController::new("Claude");
    let four = vec![
        entry(11, "a", "one"),
        entry(12, "b", "two"),
        entry(13, "a", "three"),
        entry(14, "b", "four"),
    ];
    read(&mut controller, &settings, 14, four);
    let Step::Dispatch { attempt, .. } = controller.send(&mut settings, &conv(), false) else {
        panic!()
    };
    let step = controller.finished(&settings, &conv(), attempt, Err(SummarizeError::TooLarge));
    let Step::Dispatch { request, .. } = step else {
        panic!("recut, got {step:?}")
    };
    assert_eq!(texts(&request), ["three", "four"]);
    assert_eq!(controller.counted_ids(&conv()).unwrap(), ids(&["13", "14"]));
}

// -- Summarize again --------------------------------------------------------

#[test]
fn summarize_again_records_its_new_count_and_dispatches_exactly_it() {
    let settings = settings(true);
    let mut controller = CatchUpController::new("Claude");
    let Step::Dispatch { attempt, .. } = read(&mut controller, &settings, 12, two()) else {
        panic!()
    };
    controller.finished(
        &settings,
        &conv(),
        attempt,
        Ok(Summary {
            text: "done".into(),
            service_name: "Claude".into(),
        }),
    );
    let Step::LoadSpan { attempt } =
        controller.summarize_again(&settings, &conv(), 1_765_001_000_000)
    else {
        panic!("Summarize again reads")
    };
    let mut more = two();
    more.push(entry(13, "carol", "new"));
    let Step::Dispatch { request, .. } =
        controller.span_loaded(&settings, &conv(), attempt, Ok(span(more)))
    else {
        panic!("recorded count goes")
    };
    assert_eq!(texts(&request).len(), 3);
    assert_eq!(
        controller.counted_ids(&conv()).unwrap(),
        ids(&["11", "12", "13"])
    );
    assert_eq!(controller.details(&conv()).unwrap().count, 3);
}

// -- A window change --------------------------------------------------------

#[test]
fn a_window_change_while_gathering_drops_the_old_attempt() {
    let settings = settings(true);
    let mut controller = CatchUpController::new("Claude");
    let Step::LoadSpan { attempt: old } = controller.click(&settings, &conv()) else {
        panic!()
    };
    let Step::LoadSpan { attempt: new } = controller.choose_window(
        &settings,
        &conv(),
        Window::LastHour,
        1_765_000_000_000 + 20 * 60_000,
    ) else {
        panic!()
    };
    // The old attempt's late answer is dropped: nothing is dispatched.
    let step = controller.span_loaded(&settings, &conv(), old, Ok(span(two())));
    assert!(matches!(step, Step::Nothing));
    assert!(controller.counted_ids(&conv()).is_none());
    // The new attempt's set is counted when it arrives, then dispatched.
    let step = controller.span_loaded(&settings, &conv(), new, Ok(span(two())));
    assert!(matches!(step, Step::Dispatch { .. }), "{step:?}");
    assert_eq!(controller.counted_ids(&conv()).unwrap(), ids(&["11", "12"]));
}

#[test]
fn a_window_change_while_confirming_replaces_the_question_and_its_count() {
    let mut settings = settings(false);
    let mut controller = question(&settings);
    let Step::LoadSpan { attempt } = controller.choose_window(
        &settings,
        &conv(),
        Window::LastHour,
        1_765_000_000_000 + 20 * 60_000,
    ) else {
        panic!()
    };
    // The old question is gone: a Send now dispatches nothing.
    assert!(matches!(
        controller.send(&mut settings, &conv(), true),
        Step::Nothing
    ));
    assert!(!settings.dont_ask.contains(CONV), "no run, no saved tick");
    let step = controller.span_loaded(
        &settings,
        &conv(),
        attempt,
        Ok(span(vec![entry(12, "bob", "yo")])),
    );
    assert!(matches!(step, Step::Nothing));
    assert_eq!(controller.counted_ids(&conv()).unwrap(), ids(&["12"]));
}

// -- New messages arriving at each stage ------------------------------------

#[test]
fn messages_arriving_while_the_question_is_open_are_never_sent_by_that_send() {
    let mut settings = settings(false);
    let mut controller = question(&settings);
    // A late span for an attempt that is no longer gathering changes nothing.
    let step = controller.span_loaded(&settings, &conv(), 1, Ok(span(vec![entry(13, "c", "new")])));
    assert!(matches!(step, Step::Nothing));
    let Step::Dispatch { request, .. } = controller.send(&mut settings, &conv(), false) else {
        panic!()
    };
    assert_eq!(texts(&request), ["hi", "yo"]);
}

#[test]
fn messages_arriving_while_gathering_are_counted_before_anything_goes() {
    let settings = settings(true);
    let mut controller = CatchUpController::new("Claude");
    let Step::Dispatch { request, .. } = read(
        &mut controller,
        &settings,
        13,
        vec![
            entry(11, "alice", "hi"),
            entry(12, "bob", "yo"),
            entry(13, "carol", "while gathering"),
        ],
    ) else {
        panic!()
    };
    assert_eq!(texts(&request).len(), 3);
    assert_eq!(
        controller.counted_ids(&conv()).unwrap(),
        ids(&["11", "12", "13"])
    );
    assert_eq!(controller.details(&conv()).unwrap().count, 3);
}

#[test]
fn messages_arriving_while_a_run_is_in_progress_are_not_added_to_it() {
    let settings = settings(true);
    let mut controller = CatchUpController::new("Claude");
    let Step::Dispatch { attempt, .. } = read(&mut controller, &settings, 12, two()) else {
        panic!()
    };
    let step = controller.span_loaded(
        &settings,
        &conv(),
        attempt,
        Ok(span(vec![entry(13, "c", "new")])),
    );
    assert!(matches!(step, Step::Nothing));
    assert_eq!(controller.counted_ids(&conv()).unwrap(), ids(&["11", "12"]));
}

// -- Don't ask again ---------------------------------------------------------

#[test]
fn dont_ask_again_is_saved_only_when_something_is_dispatched() {
    // Ticked on a fresh Send: dispatched, so saved.
    let mut ticked = settings(false);
    let mut controller = question(&ticked);
    assert!(matches!(
        controller.send(&mut ticked, &conv(), true),
        Step::Dispatch { .. }
    ));
    assert!(ticked.dont_ask.contains(CONV));
    // Unticked: never saved.
    let mut plain = settings(false);
    let mut controller = question(&plain);
    controller.send(&mut plain, &conv(), false);
    assert!(plain.dont_ask.is_empty());
    // Ticked on a stale Send, then cancelled while it re-reads: never saved.
    let mut waiting = settings(false);
    let mut controller = question(&waiting);
    controller.expire_question_for_test(&conv());
    let Step::LoadSpan { attempt } = controller.send(&mut waiting, &conv(), true) else {
        panic!()
    };
    controller.cancel(&conv());
    controller.span_loaded(&waiting, &conv(), attempt, Ok(span(two())));
    assert!(waiting.dont_ask.is_empty());
    assert!(!controller.take_dont_ask_to_save(&conv()));
    // Ticked on a stale Send whose re-read differs and is then cancelled:
    // never saved.
    let mut differing = settings(false);
    let mut controller = question(&differing);
    controller.expire_question_for_test(&conv());
    let Step::LoadSpan { attempt } = controller.send(&mut differing, &conv(), true) else {
        panic!()
    };
    controller.span_loaded(
        &differing,
        &conv(),
        attempt,
        Ok(span(vec![entry(11, "alice", "hi")])),
    );
    controller.cancel(&conv());
    assert!(differing.dont_ask.is_empty());
    assert!(!controller.take_dont_ask_to_save(&conv()));
}

// -- The gate itself --------------------------------------------------------

/// A set built from the open question, with its own details.
fn gathered_from(controller: &CatchUpController, ids_of_set: &[&str]) -> Gathered {
    let details = controller.details(&conv()).unwrap().clone();
    let entries: Vec<_> = ids_of_set
        .iter()
        .map(|id| crate::catch_up::summarizer::TranscriptEntry {
            from: "alice".into(),
            time: String::new(),
            text: format!("message {id}"),
            attachments: Vec::new(),
            reply: false,
        })
        .collect();
    Gathered {
        attempt: 1,
        times: vec![None; entries.len()],
        request: SummaryRequest {
            viewer_username: "robin".into(),
            entries,
            addressed_to_you: false,
        },
        ids: ids(ids_of_set),
        details,
        point: None,
        begun_in_view: true,
    }
}

fn counted(attempt: u64, list: &[&str], count: usize, people: usize) -> Counted {
    Counted {
        attempt,
        ids: ids(list),
        count,
        people,
    }
}

#[test]
fn the_gate_refuses_a_set_that_differs_from_its_counted_ids() {
    let settings = settings(false);
    let mut controller = question(&settings);
    // Counted 11 and 12, but the set holds 11 and 13.
    let set = gathered_from(&controller, &["11", "13"]);
    let step = controller.dispatch_counted(
        &conv(),
        set,
        Basis::Question(counted(1, &["11", "12"], 2, 2)),
        false,
    );
    assert!(matches!(step, Step::Nothing), "{step:?}");
    assert!(matches!(controller.panel(&conv()), Panel::Confirm(_)));
    assert_eq!(controller.counted_ids(&conv()).unwrap(), ids(&["11", "13"]));
}

#[test]
fn the_gate_refuses_a_record_from_an_older_attempt() {
    let settings = settings(false);
    let mut controller = question(&settings);
    let set = gathered_from(&controller, &["11", "12"]);
    let step = controller.dispatch_counted(
        &conv(),
        set,
        Basis::Question(counted(0, &["11", "12"], 2, 2)),
        false,
    );
    assert!(matches!(step, Step::Nothing), "{step:?}");
    assert!(matches!(controller.panel(&conv()), Panel::Confirm(_)));
}

#[test]
fn the_gate_refuses_a_count_that_is_not_the_one_the_person_saw() {
    let settings = settings(false);
    let mut controller = question(&settings);
    let set = gathered_from(&controller, &["11", "12"]);
    let step = controller.dispatch_counted(
        &conv(),
        set,
        Basis::Question(counted(1, &["11", "12"], 5, 2)),
        false,
    );
    assert!(matches!(step, Step::Nothing), "{step:?}");
}

#[test]
fn the_gate_refuses_a_set_whose_ids_and_request_disagree() {
    let settings = settings(false);
    let mut controller = question(&settings);
    let mut set = gathered_from(&controller, &["11", "12"]);
    set.ids.pop();
    let step = controller.dispatch_counted(
        &conv(),
        set,
        Basis::Question(counted(1, &["11"], 2, 2)),
        false,
    );
    assert!(matches!(step, Step::Nothing), "{step:?}");
    assert!(matches!(controller.panel(&conv()), Panel::Confirm(_)));
}

#[test]
fn the_gate_refuses_a_recut_that_is_not_the_newest_of_what_was_counted() {
    let settings = settings(false);
    let mut controller = question(&settings);
    let set = gathered_from(&controller, &["11"]);
    let step = controller.dispatch_counted(
        &conv(),
        set,
        Basis::Recut(counted(1, &["11", "12"], 2, 2)),
        true,
    );
    assert!(matches!(step, Step::Nothing), "{step:?}");
    // The newest of what was counted is allowed.
    let set = gathered_from(&controller, &["12"]);
    let step = controller.dispatch_counted(
        &conv(),
        set,
        Basis::Recut(counted(1, &["11", "12"], 2, 2)),
        true,
    );
    assert!(matches!(step, Step::Dispatch { .. }), "{step:?}");
}

#[test]
fn the_gate_with_a_recorded_count_dispatches_and_shows_that_count() {
    let mut controller = question(&settings(false));
    let set = gathered_from(&controller, &["11", "12"]);
    let step = controller.dispatch_counted(&conv(), set, Basis::Recorded, false);
    assert!(matches!(step, Step::Dispatch { .. }), "{step:?}");
    assert_eq!(controller.counted_ids(&conv()).unwrap(), ids(&["11", "12"]));
}

// -- Presence and timing: when a run may start ------------------------------

fn other() -> ConversationId {
    ConversationId::new("conv-gate-other")
}

/// Gap 1: leaving a conversation while it gathers, with "Don't ask again"
/// saved, must not start a run (or ask a question) while the person is away.
#[test]
fn leaving_while_it_gathers_starts_nothing_even_with_dont_ask_saved() {
    let settings = settings(true);
    let mut controller = CatchUpController::new("Claude");
    controller.note_presence(Some(conv()), true);
    let Step::LoadSpan { attempt } = controller.click(&settings, &conv()) else {
        panic!()
    };
    // The person opens another conversation before the messages arrive.
    controller.note_presence(Some(other()), true);
    let step = controller.span_loaded(&settings, &conv(), attempt, Ok(span(two())));
    assert!(matches!(step, Step::Nothing), "{step:?}");
    assert!(controller.counted_ids(&conv()).is_none());
    assert!(matches!(controller.panel(&conv()), Panel::Hidden));
    // On their return the panel offers it afresh: a new click gathers again
    // and, under the saved don't-ask, the recorded count is shown as it runs.
    controller.note_presence(Some(conv()), true);
    let Step::LoadSpan { attempt } = controller.click(&settings, &conv()) else {
        panic!("offered afresh")
    };
    let step = controller.span_loaded(&settings, &conv(), attempt, Ok(span(two())));
    assert!(matches!(step, Step::Dispatch { .. }), "{step:?}");
    assert_eq!(controller.counted_ids(&conv()).unwrap(), ids(&["11", "12"]));
}

/// Fail closed: as in a real build, a controller the window never told who is
/// present, or told about another conversation, starts nothing and asks
/// nothing, even with "Don't ask again" saved.
#[test]
fn presence_never_noted_or_for_another_conversation_is_refused() {
    let settings = settings(true);
    for noted in [None, Some(other())] {
        let mut controller = CatchUpController::new("Claude");
        controller.fail_closed_for_test();
        if let Some(open) = &noted {
            controller.note_presence(Some(open.clone()), true);
        }
        let Step::LoadSpan { attempt } = controller.click(&settings, &conv()) else {
            panic!()
        };
        let step = controller.span_loaded(&settings, &conv(), attempt, Ok(span(two())));
        assert!(matches!(step, Step::Nothing), "{noted:?}: {step:?}");
        assert!(controller.counted_ids(&conv()).is_none());
        assert!(matches!(controller.panel(&conv()), Panel::Hidden));
        // The gate itself refuses too, whatever the caller built.
        let mut controller = CatchUpController::new("Claude");
        controller.fail_closed_for_test();
        let set = Gathered {
            attempt: 1,
            request: SummaryRequest {
                viewer_username: "robin".into(),
                entries: vec![crate::catch_up::summarizer::TranscriptEntry {
                    from: "alice".into(),
                    time: String::new(),
                    text: "hi".into(),
                    attachments: Vec::new(),
                    reply: false,
                }],
                addressed_to_you: false,
            },
            times: vec![None],
            ids: ids(&["11"]),
            details: question(&self::settings(false))
                .details(&conv())
                .unwrap()
                .clone(),
            point: None,
            begun_in_view: true,
        };
        let step = controller.dispatch_counted(&conv(), set, Basis::Recorded, false);
        assert!(matches!(step, Step::Nothing), "{step:?}");
    }
}

/// Gap 2: a double-click on a stale Send must not send the re-asked count
/// before the person has seen it: a Send on a question on screen for less
/// than half a second is ignored, not queued.
#[test]
fn a_double_click_on_a_re_asked_question_sends_nothing() {
    let mut settings = settings(false);
    let mut controller = question(&settings);
    controller.note_presence(Some(conv()), true);
    controller.set_send_after(std::time::Duration::from_millis(500));
    controller.expire_question_for_test(&conv());
    // First click: the question is old, so it re-reads (with the tick).
    let Step::LoadSpan { attempt } = controller.send(&mut settings, &conv(), true) else {
        panic!()
    };
    // The re-read finds a different set: the question is asked again.
    let step = controller.span_loaded(
        &settings,
        &conv(),
        attempt,
        Ok(span(vec![entry(11, "alice", "hi")])),
    );
    assert!(matches!(step, Step::Nothing));
    assert_eq!(controller.counted_ids(&conv()).unwrap(), ids(&["11"]));
    // The second click of the double-click lands at once: ignored.
    assert!(matches!(
        controller.send(&mut settings, &conv(), true),
        Step::Nothing
    ));
    assert!(settings.dont_ask.is_empty(), "nothing went, nothing saved");
    assert!(matches!(controller.panel(&conv()), Panel::Confirm(_)));
    // Once the question has been on screen for half a second a Send counts,
    // and it sends exactly what the question counted.
    controller.advance_clock_for_test(std::time::Duration::from_millis(600));
    let Step::Dispatch { request, .. } = controller.send(&mut settings, &conv(), false) else {
        panic!("a Send on a question that was seen goes")
    };
    assert_eq!(texts(&request), ["hi"]);
    assert_eq!(controller.counted_ids(&conv()).unwrap(), ids(&["11"]));
}

/// Gap 3: with "Don't ask again" saved, a run must not start while the
/// panel is closed (another pane opened over it).
#[test]
fn a_run_never_starts_while_the_panel_is_closed_by_another_pane() {
    let settings = settings(true);
    let mut controller = CatchUpController::new("Claude");
    controller.note_presence(Some(conv()), true);
    let Step::LoadSpan { attempt } = controller.click(&settings, &conv()) else {
        panic!()
    };
    // The person opens Details: this conversation is still open, but the
    // Catch me up panel is not showing.
    controller.note_presence(Some(conv()), false);
    let step = controller.span_loaded(&settings, &conv(), attempt, Ok(span(two())));
    assert!(matches!(step, Step::Nothing), "{step:?}");
    assert!(controller.counted_ids(&conv()).is_none());
    // The same holds for the automatic resend of a run in progress.
    controller.note_presence(Some(conv()), true);
    let Step::LoadSpan { attempt } = controller.click(&settings, &conv()) else {
        panic!()
    };
    let Step::Dispatch { attempt, .. } =
        controller.span_loaded(&settings, &conv(), attempt, Ok(span(two())))
    else {
        panic!("present: the recorded count goes")
    };
    controller.note_presence(Some(conv()), false);
    let step = controller.finished(
        &settings,
        &conv(),
        attempt,
        Err(SummarizeError::Unreachable),
    );
    assert!(
        matches!(step, Step::Nothing),
        "no resend while away: {step:?}"
    );
}

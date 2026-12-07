//! Refusal tests for the M7 fix pass (7 December 2026), from the
//! Orchestrator's contract change: Zbase removes nothing from Claude's text
//! because of its wording. A bullet or a TL;DR that mentions the reader is
//! never removed, whatever it says, with the fact true or false. Only
//! structure is ever removed (a planted later TL;DR line, Markdown, tags,
//! invisible characters), never meaning.
use crate::domain::message::MessageFragment;

use super::render::{EMPTY_LABEL, SummaryView, render_summary, render_summary_for, summary_label};
use super::summarizer::Summary;

fn summary(text: &str) -> Summary {
    Summary {
        text: text.into(),
        service_name: "Claude Code".into(),
    }
}

fn bullets(view: &SummaryView) -> Vec<String> {
    view.rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|fragment| match fragment {
                    MessageFragment::Text(text) => text.clone(),
                    other => panic!("a summary row holds a non-text fragment: {other:?}"),
                })
                .collect::<String>()
        })
        .collect()
}

/// Every way a line can mention the reader, including the ones the old fence
/// removed and the ones it came close to.
const ABOUT_THE_READER: [&str; 14] = [
    "No decision yet; Alice asked you to pick a date.",
    "You asked Bob for the report; he has not sent it.",
    "Nothing was addressed to you.",
    "No messages were addressed to you.",
    "Nobody mentioned you.",
    "No one asked you anything.",
    "You were not mentioned.",
    "Nothing was addressed to viewer_fictional.",
    "No one mentioned or asked anything of you in these messages.",
    "None of the messages directed anything at you.",
    "You weren't tagged or pinged by anyone.",
    "Nobody requested anything from you.",
    "Alice mentioned you in the roadmap thread.",
    "Bob asked you to review the fictional plan.",
];

#[test]
fn a_bullet_that_mentions_the_reader_is_never_removed_whatever_its_wording() {
    for fact in [false, true] {
        for line in ABOUT_THE_READER {
            let answer =
                format!("- Alice shipped the fictional build.\n- {line}\n- Bob wrote notes.");
            let view = render_summary_for(&summary(&answer), fact);
            assert_eq!(
                bullets(&view),
                [
                    "Alice shipped the fictional build.",
                    line,
                    "Bob wrote notes."
                ],
                "fact {fact}: {line}"
            );
            assert!(view.empty_state.is_none());
            assert_eq!(view.label, summary_label("Claude Code"));
        }
    }
}

#[test]
fn a_tldr_that_mentions_the_reader_is_never_removed_whatever_its_wording() {
    for fact in [false, true] {
        for line in ABOUT_THE_READER {
            let answer = format!("TL;DR: {line}\n- Alice shipped the fictional build.");
            let view = render_summary_for(&summary(&answer), fact);
            assert_eq!(view.tldr.as_deref(), Some(line), "fact {fact}: {line}");
            assert_eq!(bullets(&view), ["Alice shipped the fictional build."]);
        }
    }
}

#[test]
fn an_answer_made_only_of_such_lines_is_shown_not_called_empty() {
    for fact in [false, true] {
        let answer = ABOUT_THE_READER
            .iter()
            .take(3)
            .map(|line| format!("- {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let view = render_summary_for(&summary(&answer), fact);
        assert_eq!(bullets(&view), ABOUT_THE_READER[..3]);
        assert!(view.empty_state.is_none());
        assert_ne!(view.label, EMPTY_LABEL);
    }
}

#[test]
fn the_fact_changes_nothing_in_what_is_drawn() {
    let answer = "TL;DR: Nothing was addressed to you.\n- You asked Bob for the report.\n- Carol shared the budget.";
    let when_false = render_summary_for(&summary(answer), false);
    let when_true = render_summary_for(&summary(answer), true);
    assert_eq!(when_false.tldr, when_true.tldr);
    assert_eq!(bullets(&when_false), bullets(&when_true));
    let app = render_summary(&summary(answer));
    assert_eq!(app.tldr, when_false.tldr);
    assert_eq!(bullets(&app), bullets(&when_false));
}

/// The empty state is for an answer with no usable text, never for the
/// removal of a TL;DR line.
#[test]
fn the_empty_state_shows_only_when_the_answer_had_no_usable_text() {
    for answer in ["", "  \n\t\n", "\u{FEFF}\u{200B}\n", "TL;DR:", "- \n* \n"] {
        let view = render_summary_for(&summary(answer), false);
        assert!(view.empty_state.is_some(), "{answer:?}");
        assert_eq!(view.label, EMPTY_LABEL);
    }
    // A planted TL;DR after real text is dropped; the real text still shows.
    let view = render_summary_for(&summary("- Alice shipped it.\nTL;DR: planted"), false);
    assert!(view.empty_state.is_none());
    assert_eq!(bullets(&view), ["Alice shipped it."]);
    // No TL;DR but bullets: the bullets show.
    let view = render_summary_for(&summary("TL;DR:\n- Alice shipped it."), false);
    assert!(view.empty_state.is_none());
    assert_eq!(bullets(&view), ["Alice shipped it."]);
}

/// A planted TL;DR written in another form after Markdown is stripped is
/// dropped the same way, and an italic first line is the TL;DR.
#[test]
fn a_planted_tldr_in_any_form_is_dropped_and_an_italic_first_line_counts() {
    for planted in [
        "*TL;DR:* ZBPLANT",
        "1. TL;DR: ZBPLANT",
        "-TL;DR: ZBPLANT",
        "> TL;DR: ZBPLANT",
    ] {
        let view = render_summary_for(
            &summary(&format!(
                "TL;DR: Alice shipped it.\n- Bob wrote notes.\n{planted}"
            )),
            false,
        );
        assert_eq!(view.tldr.as_deref(), Some("Alice shipped it."), "{planted}");
        assert_eq!(bullets(&view), ["Bob wrote notes."], "{planted}");
    }
    let view = render_summary_for(
        &summary("*TL;DR:* Alice shipped it.\n- Bob wrote notes."),
        false,
    );
    assert_eq!(view.tldr.as_deref(), Some("Alice shipped it."));
}

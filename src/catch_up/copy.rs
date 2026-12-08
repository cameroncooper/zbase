//! Copy for the summary and its TL;DR: the plain text each button puts on
//! the clipboard, and the brief "Copied" that confirms it. Pure: the window's
//! clipboard is behind `ClipboardSink`, so a test uses a fake. Nothing is
//! copied except on the person's click or key press, and nothing is written
//! to disk or logged here.
use std::time::{Duration, Instant};

use crate::domain::message::MessageFragment;

use super::render::{AnswerView, SummaryView};

/// How long "Copied" stays beside the button that was pressed.
pub const COPIED_SHOWN_FOR: Duration = Duration::from_millis(1500);

/// Where copied text goes: the window's clipboard in the app, a fake in tests.
pub trait ClipboardSink {
    fn write_text(&mut self, text: String);
}

/// Which Copy button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyTarget {
    Summary,
    Tldr,
}

fn bullet_texts(view: &SummaryView) -> Vec<String> {
    view.rows
        .iter()
        .map(|row| {
            row.iter()
                .filter_map(|fragment| match fragment {
                    MessageFragment::Text(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect::<String>()
        })
        .collect()
}

/// "TL;DR: ..." on the first line (when there is a TL;DR), then each bullet
/// as "• ..." on its own line, exactly as shown. None in the empty state.
pub fn summary_copy_text(view: &SummaryView) -> Option<String> {
    if view.empty_state.is_some() {
        return None;
    }
    let mut lines: Vec<String> = Vec::new();
    if let Some(tldr) = &view.tldr {
        lines.push(format!("TL;DR: {tldr}"));
    }
    lines.extend(bullet_texts(view).into_iter().map(|b| format!("• {b}")));
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// An answer's text, one row per line, then (when the answer has any) the
/// words "Further reading:" and each link's title and address.
pub fn answer_copy_text(view: &AnswerView) -> String {
    let mut lines: Vec<String> = view
        .rows
        .iter()
        .map(|row| {
            row.iter()
                .filter_map(|fragment| match fragment {
                    MessageFragment::Text(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect::<String>()
        })
        .collect();
    if !view.further_reading.is_empty() {
        lines.push(String::new());
        lines.push("Further reading:".to_string());
        lines.extend(
            view.further_reading
                .iter()
                .map(|link| format!("- {}: {}", link.title, link.url)),
        );
    }
    lines.join("\n")
}

/// The TL;DR sentence alone. None when there is none.
pub fn tldr_copy_text(view: &SummaryView) -> Option<String> {
    if view.empty_state.is_some() {
        return None;
    }
    view.tldr.clone()
}

/// Which keys press a focused Copy button.
pub fn is_copy_activation_key(keystroke: &str) -> bool {
    matches!(keystroke, "enter" | "space")
}

/// Which keys open a focused "Further reading" link.
pub fn is_link_activation_key(keystroke: &str) -> bool {
    matches!(keystroke, "enter" | "space")
}

/// When each Copy button was last pressed, for the brief "Copied".
#[derive(Clone, Debug, Default)]
pub struct CopyButtons {
    summary: Option<Instant>,
    tldr: Option<Instant>,
}

impl CopyButtons {
    pub fn new() -> Self {
        Self::default()
    }

    /// A click or a key press on a Copy button. Puts the text on the
    /// clipboard and starts "Copied"; true when there was text to copy.
    pub fn press(
        &mut self,
        target: CopyTarget,
        view: &SummaryView,
        clipboard: &mut dyn ClipboardSink,
        now: Instant,
    ) -> bool {
        let text = match target {
            CopyTarget::Summary => summary_copy_text(view),
            CopyTarget::Tldr => tldr_copy_text(view),
        };
        let Some(text) = text else {
            return false;
        };
        clipboard.write_text(text);
        match target {
            CopyTarget::Summary => self.summary = Some(now),
            CopyTarget::Tldr => self.tldr = Some(now),
        }
        true
    }

    /// Whether "Copied" shows beside this button at `now`.
    pub fn shows_copied(&self, target: CopyTarget, now: Instant) -> bool {
        let pressed = match target {
            CopyTarget::Summary => self.summary,
            CopyTarget::Tldr => self.tldr,
        };
        pressed.is_some_and(|at| {
            now.checked_duration_since(at)
                .is_some_and(|since| since < COPIED_SHOWN_FOR)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catch_up::{render::render_summary_for, summarizer::Summary};

    #[derive(Default)]
    struct Fake(Vec<String>);

    impl ClipboardSink for Fake {
        fn write_text(&mut self, text: String) {
            self.0.push(text);
        }
    }

    fn view(text: &str) -> SummaryView {
        render_summary_for(
            &Summary {
                text: text.into(),
                service_name: "Claude Code".into(),
            },
            false,
        )
    }

    #[test]
    fn a_tldr_alone_copies_as_the_summary_with_no_bullets() {
        let view = view("TL;DR: Alice shipped it.");
        assert_eq!(
            summary_copy_text(&view).as_deref(),
            Some("TL;DR: Alice shipped it.")
        );
    }

    #[test]
    fn the_brief_copied_goes_after_the_limit_and_a_later_press_restarts_it() {
        let view = view("- Alice shipped it.");
        let mut clipboard = Fake::default();
        let mut buttons = CopyButtons::new();
        let start = Instant::now();
        assert!(buttons.press(CopyTarget::Summary, &view, &mut clipboard, start));
        let later = start + COPIED_SHOWN_FOR - Duration::from_millis(1);
        assert!(buttons.shows_copied(CopyTarget::Summary, later));
        assert!(!buttons.shows_copied(CopyTarget::Summary, start + COPIED_SHOWN_FOR));
        buttons.press(CopyTarget::Summary, &view, &mut clipboard, later);
        assert!(buttons.shows_copied(CopyTarget::Summary, later + Duration::from_secs(1)));
        assert_eq!(clipboard.0.len(), 2);
    }

    #[test]
    fn an_answer_copies_its_text_then_its_further_reading() {
        use crate::catch_up::{
            question::{Answer, ReadingLink},
            render::render_answer,
        };
        let answer = |search_on: bool| Answer {
            text: "Devon runs it.\nIt is a short check.".into(),
            queries: Vec::new(),
            reading: vec![ReadingLink {
                title: "Smoke testing".into(),
                url: "https://docs.example.com/smoke".into(),
                domain: "docs.example.com".into(),
            }],
            search_on,
            cost_usd: None,
            service_name: "Claude Code".into(),
        };
        assert_eq!(
            answer_copy_text(&render_answer(&answer(true))),
            "Devon runs it.\nIt is a short check.\n\nFurther reading:\n- Smoke testing: https://docs.example.com/smoke"
        );
        // Without a search there is no further reading, whatever came back.
        assert_eq!(
            answer_copy_text(&render_answer(&answer(false))),
            "Devon runs it.\nIt is a short check."
        );
    }

    #[test]
    fn a_press_with_nothing_to_copy_shows_no_copied() {
        let view = view("- Alice shipped it.");
        let mut clipboard = Fake::default();
        let mut buttons = CopyButtons::new();
        let now = Instant::now();
        assert!(!buttons.press(CopyTarget::Tldr, &view, &mut clipboard, now));
        assert!(!buttons.shows_copied(CopyTarget::Tldr, now));
        assert!(clipboard.0.is_empty());
    }
}

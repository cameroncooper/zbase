//! The summary as rows of plain text: one row per bullet, nothing in it
//! clickable, always under the label that says who wrote it and that it may be
//! wrong. Zbase has no screen tests, so this pure function is what the tests
//! hold to; the panel draws exactly these rows.
use crate::domain::message::MessageFragment;

use super::summarizer::Summary;

#[derive(Clone, Debug)]
pub struct SummaryView {
    /// "Summary by Claude Code. It may be wrong."
    pub label: String,
    /// One row per bullet; every fragment is text, never a link or mention.
    pub rows: Vec<Vec<MessageFragment>>,
}

pub fn summary_label(service_name: &str) -> String {
    format!("Summary by {service_name}. It may be wrong.")
}

/// The most lines the panel draws: the summary asks for three to six, so a
/// runaway or steered answer cannot fill the panel.
const MAX_ROWS: usize = 12;

pub fn render_summary(summary: &Summary) -> SummaryView {
    let rows = summary
        .text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| {
            let line = line
                .strip_prefix("- ")
                .or_else(|| line.strip_prefix("* "))
                .or_else(|| line.strip_prefix("• "))
                .unwrap_or(line)
                .trim();
            // Markdown code marks mean nothing in the panel's plain text.
            vec![MessageFragment::Text(line.replace('`', ""))]
        })
        .take(MAX_ROWS)
        .collect();
    SummaryView {
        label: summary_label(&summary.service_name),
        rows,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(text: &str) -> Summary {
        Summary {
            text: text.into(),
            service_name: "Claude".into(),
        }
    }

    /// Each row's text, failing if any fragment is not plain text.
    fn row_texts(view: &SummaryView) -> Vec<String> {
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

    #[test]
    fn one_row_per_bullet_with_markers_removed() {
        let view = render_summary(&summary(
            "- Alice asked you to review the plan\n\n* Bob: ship Friday\n• Open: the budget\nplain line",
        ));
        assert_eq!(
            row_texts(&view),
            [
                "Alice asked you to review the plan",
                "Bob: ship Friday",
                "Open: the budget",
                "plain line"
            ]
        );
        assert_eq!(view.label, "Summary by Claude. It may be wrong.");
    }

    #[test]
    fn links_markdown_and_mentions_stay_plain_text() {
        let view = render_summary(&summary(
            "- See [the plan](https://example.test/plan) and https://example.test/pay\n- Ask @alice in #general about `code`",
        ));
        let text = row_texts(&view);
        assert!(text[0].contains("https://example.test/pay"));
        assert!(text[1].contains("@alice"));
    }

    #[test]
    fn a_runaway_answer_draws_at_most_twelve_lines() {
        let text = (0..40).map(|n| format!("- line {n}\n")).collect::<String>();
        assert_eq!(render_summary(&summary(&text)).rows.len(), MAX_ROWS);
    }

    #[test]
    fn code_marks_are_not_drawn() {
        let view = render_summary(&summary("- Priya pushed the `-dark` icons"));
        assert!(matches!(
            view.rows[0].as_slice(),
            [MessageFragment::Text(text)] if text == "Priya pushed the -dark icons"
        ));
    }
}

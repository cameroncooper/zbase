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
    /// The TL;DR sentence or two alone, without its "TL;DR:" prefix; never
    /// empty.
    pub tldr: Option<String>,
    /// Zbase's own words, set exactly when the fences leave no bullet and no
    /// TL;DR. Then `label` is Zbase's own, never the summary label.
    pub empty_state: Option<String>,
}

pub fn summary_label(service_name: &str) -> String {
    format!("Summary by {service_name}. It may be wrong.")
}

/// The most lines the panel draws: the summary asks for three to six, so a
/// runaway or steered answer cannot fill the panel.
const MAX_ROWS: usize = 12;

/// The earlier, simpler drawing (one row per line, no TL;DR, no limits). The
/// app draws `render_summary_for`; the older tests still hold to this one.
#[cfg(test)]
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
        tldr: None,
        empty_state: None,
    }
}

/// The label over Zbase's own words when the fences leave nothing of
/// Claude's to show. Never "Summary by ...": those words are Zbase's.
pub const EMPTY_LABEL: &str = "From Zbase";
/// Zbase's own words for that state (team-drafted, for the owner to approve).
pub const EMPTY_WORDS: &str = "There was nothing of substance to summarize in these messages.";

const TLDR_WORD_LIMIT: usize = 35;
const TLDR_CHAR_BUDGET: usize = 70;
const BULLET_WORD_LIMIT: usize = 30;
const BULLET_CHAR_LIMIT: usize = 120;
const TOTAL_WORD_LIMIT: usize = 120;
const TOTAL_CHAR_BUDGET: usize = 240;
/// Text whose words average more than this many characters is counted by
/// characters, not words (Chinese and Japanese have almost no spaces).
const SPACELESS_CHARS_PER_WORD: usize = 20;
const CUT_MARK: char = '…';

/// The one place the answer is shaped for the panel and for Copy: splits off
/// the TL;DR (only the first non-empty line can be it), removes Markdown and
/// code marks, drops a bullet that says nothing was addressed to the reader,
/// cuts the TL;DR to 35 words and the bullets to 30 words each and 120 in
/// all (character budgets for text with almost no spaces), keeping bullets in
/// order. The only mark it adds to Claude's words is a "…" where it cut.
///
/// A bullet saying nothing was addressed to the reader is dropped whatever
/// the fact is (when true it would be wrong; when false it is the very thing
/// the fence is for), so `_addressed_to_you` does not change the result today;
/// it is kept as the one fact the shaping is given.
pub fn render_summary_for(summary: &Summary, _addressed_to_you: bool) -> SummaryView {
    let mut lines: Vec<String> = summary
        .text
        .lines()
        .map(|line| plain(strip_marker(line.trim())))
        .filter(|line| !line.is_empty())
        .collect();

    // Only the first non-empty line can be the TL;DR.
    let mut tldr_text: Option<String> = None;
    if lines.first().is_some_and(|line| starts_tldr(line)) {
        let first = lines.remove(0);
        tldr_text = first
            .get(..6)
            .filter(|label| label.eq_ignore_ascii_case("tl;dr:"))
            .map(|_| first[6..].trim().to_string())
            .filter(|rest| !rest.is_empty());
    }
    // A later line that begins "TL;DR" is dropped, never shown.
    lines.retain(|line| !starts_tldr(line));

    let tldr = tldr_text
        .filter(|text| !says_nothing_addressed(text))
        .map(|text| {
            shorten(
                &text,
                TLDR_WORD_LIMIT,
                TLDR_CHAR_BUDGET,
                is_spaceless(&text),
            )
        })
        .filter(|text| !text.is_empty());

    let bullets: Vec<String> = lines
        .into_iter()
        .filter(|line| !says_nothing_addressed(line))
        .collect();
    let spaceless = is_spaceless(&bullets.join(" "));
    let (limit, budget) = if spaceless {
        (BULLET_CHAR_LIMIT, TOTAL_CHAR_BUDGET)
    } else {
        (BULLET_WORD_LIMIT, TOTAL_WORD_LIMIT)
    };
    let mut total = 0;
    let mut rows = Vec::new();
    for bullet in bullets {
        let bullet = shorten(&bullet, BULLET_WORD_LIMIT, BULLET_CHAR_LIMIT, spaceless);
        let size = measure(&bullet, spaceless);
        debug_assert!(size <= limit);
        if total + size > budget || rows.len() >= MAX_ROWS {
            break;
        }
        total += size;
        rows.push(vec![MessageFragment::Text(bullet)]);
    }

    if tldr.is_none() && rows.is_empty() {
        return SummaryView {
            label: EMPTY_LABEL.to_string(),
            rows,
            tldr: None,
            empty_state: Some(EMPTY_WORDS.to_string()),
        };
    }
    SummaryView {
        label: summary_label(&summary.service_name),
        rows,
        tldr,
        empty_state: None,
    }
}

/// A leading list marker removed.
fn strip_marker(line: &str) -> &str {
    ["- ", "* ", "• "]
        .iter()
        .find_map(|marker| line.strip_prefix(marker))
        .unwrap_or(line)
        .trim()
}

/// Markdown and code marks removed, links reduced to their words, spaces
/// made single. Adds nothing.
fn plain(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::new();
    let mut at = 0;
    while at < chars.len() {
        if chars[at] == '['
            && let Some(mid) =
                (at + 1..chars.len() - 1).find(|&k| chars[k] == ']' && chars[k + 1] == '(')
            && let Some(end) = (mid + 2..chars.len()).find(|&k| chars[k] == ')')
        {
            out.extend(&chars[at + 1..mid]);
            at = end + 1;
            continue;
        }
        out.push(chars[at]);
        at += 1;
    }
    let out = out.replace("**", "").replace("__", "").replace('`', "");
    let out = out.trim_start();
    let out = if out.starts_with('#') {
        out.trim_start_matches('#')
    } else {
        out
    };
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn starts_tldr(line: &str) -> bool {
    line.get(..5)
        .is_some_and(|start| start.eq_ignore_ascii_case("tl;dr"))
}

/// Whether text has almost no spaces, so a character budget applies.
fn is_spaceless(text: &str) -> bool {
    let words = text.split_whitespace().count();
    let chars = text.chars().filter(|c| !c.is_whitespace()).count();
    words > 0 && chars / words > SPACELESS_CHARS_PER_WORD
}

/// Words, or characters (not counting spaces or Zbase's own "…") when
/// `spaceless`.
fn measure(text: &str, spaceless: bool) -> usize {
    if spaceless {
        text.chars()
            .filter(|c| !c.is_whitespace() && *c != CUT_MARK)
            .count()
    } else {
        text.split_whitespace().count()
    }
}

/// Text held to `max_words` (or `max_chars` when `spaceless`): kept whole when
/// it fits; otherwise cut at the end of its first sentence when that fits;
/// otherwise cut at the limit with a "…".
fn shorten(text: &str, max_words: usize, max_chars: usize, spaceless: bool) -> String {
    let max = if spaceless { max_chars } else { max_words };
    if measure(text, spaceless) <= max {
        return text.to_string();
    }
    if let Some(end) = first_sentence_end(text) {
        let sentence = text[..end].trim();
        if !sentence.is_empty() && measure(sentence, spaceless) <= max {
            return sentence.to_string();
        }
    }
    let cut: String = if spaceless {
        let mut kept = 0;
        text.chars()
            .take_while(|c| {
                if !c.is_whitespace() {
                    kept += 1;
                }
                kept <= max
            })
            .collect()
    } else {
        text.split_whitespace()
            .take(max)
            .collect::<Vec<_>>()
            .join(" ")
    };
    format!("{}{CUT_MARK}", cut.trim_end())
}

/// Abbreviations whose full stop does not end a sentence.
const ABBREVIATIONS: [&str; 12] = [
    "e.g.", "i.e.", "etc.", "vs.", "mr.", "mrs.", "ms.", "dr.", "no.", "approx.", "inc.", "st.",
];

/// The byte index just after the end of the first sentence, if there is one:
/// a full stop, "!" or "?" followed by a space or the end (a full stop inside
/// a version number such as "v1.2", or after an abbreviation, is not one), or
/// an East Asian sentence end anywhere.
fn first_sentence_end(text: &str) -> Option<usize> {
    for (at, c) in text.char_indices() {
        let end = at + c.len_utf8();
        match c {
            '。' | '！' | '？' => return Some(end),
            '.' | '!' | '?' => {
                if !text[end..].chars().next().is_none_or(char::is_whitespace) {
                    continue;
                }
                if c == '.' {
                    let token_start = text[..at]
                        .rfind(char::is_whitespace)
                        .map_or(0, |space| space + 1);
                    let token = text[token_start..end].to_lowercase();
                    if end < text.len() && ABBREVIATIONS.contains(&token.as_str()) {
                        continue;
                    }
                }
                return Some(end);
            }
            _ => {}
        }
    }
    None
}

/// Whether a short line says that nothing was addressed to, asked of or
/// mentioned about the reader. Narrow on purpose: it needs a negative word
/// leading the line, a word about addressing, and the reader ("you") or
/// "addressed to" a single name closing the line; a line about anything else
/// is kept. English wording only (other languages are a named gap).
fn says_nothing_addressed(line: &str) -> bool {
    let lower: String = line
        .to_lowercase()
        .chars()
        .filter(|c| *c != '\'' && *c != '’')
        .collect();
    let tokens: Vec<&str> = lower
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|token| !token.is_empty())
        .collect();
    if tokens.is_empty() || tokens.len() > 14 {
        return false;
    }
    const ADDRESSING: [&str; 11] = [
        "addressed",
        "address",
        "mentioned",
        "mention",
        "mentions",
        "asked",
        "ask",
        "directed",
        "tagged",
        "pinged",
        "requested",
    ];
    let about_addressing = tokens.iter().any(|token| ADDRESSING.contains(token));
    let about_reader = tokens
        .iter()
        .any(|token| matches!(*token, "you" | "your" | "yours" | "yourself"));
    let starts_negative = matches!(tokens[0], "nothing" | "nobody" | "none" | "no");
    let addressed_to_a_name = tokens.len() >= 3
        && tokens[tokens.len() - 3] == "addressed"
        && tokens[tokens.len() - 2] == "to";
    if starts_negative && about_addressing && (about_reader || addressed_to_a_name) {
        return true;
    }
    tokens[0] == "you"
        && about_addressing
        && tokens.iter().any(|token| {
            matches!(
                *token,
                "not" | "never" | "werent" | "wasnt" | "arent" | "didnt" | "havent" | "hasnt"
            )
        })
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

    fn shaped(text: &str) -> SummaryView {
        render_summary_for(&summary(text), false)
    }

    #[test]
    fn the_fence_needs_a_negative_lead_a_word_about_addressing_and_the_reader() {
        for dropped in [
            "Nothing was addressed to you.",
            "None of the messages mentioned you.",
            "You weren't mentioned or asked anything.",
            "No messages were addressed to robin.",
        ] {
            assert!(says_nothing_addressed(dropped), "{dropped}");
        }
        for kept in [
            "Bob asked you to review the plan; nobody mentioned the date.",
            "Nothing was addressed to the team about the launch plan this week yet.",
            "Nobody asked about the budget.",
            "The question about pricing is not addressed yet.",
            "Alice mentioned you in the roadmap thread.",
        ] {
            assert!(!says_nothing_addressed(kept), "{kept}");
        }
    }

    #[test]
    fn a_tldr_that_says_nothing_was_addressed_is_not_shown() {
        let view = shaped("TL;DR: Nothing was addressed to you.\n- Alice shipped the build.");
        assert!(view.tldr.is_none());
        assert_eq!(row_texts(&view), ["Alice shipped the build."]);
    }

    #[test]
    fn east_asian_sentence_ends_cut_a_long_tldr_at_the_first_sentence() {
        let first = "金曜日にビルドを出荷することが決まりました。";
        let rest = "詳細は後で共有します".repeat(6);
        let view = shaped(&format!("TL;DR: {first}{rest}\n- 確認済み。"));
        assert_eq!(view.tldr.as_deref(), Some(first));
    }

    #[test]
    fn abbreviations_and_versions_do_not_end_a_sentence() {
        assert_eq!(first_sentence_end("See v1.2 now. Then"), Some(13));
        assert_eq!(first_sentence_end("Use e.g. the app. Then"), Some(17));
        assert_eq!(first_sentence_end("No end here"), None);
        assert_eq!(first_sentence_end("Is it done? Yes"), Some(11));
    }

    #[test]
    fn at_most_twelve_bullets_are_drawn_even_when_each_is_tiny() {
        let text = (0..40).map(|n| format!("- b{n}\n")).collect::<String>();
        assert_eq!(shaped(&text).rows.len(), MAX_ROWS);
    }

    #[test]
    fn headings_and_links_are_reduced_to_plain_words() {
        let view = shaped("# Notes\n- See [the plan](https://example.test/plan) now");
        assert_eq!(row_texts(&view), ["Notes", "See the plan now"]);
    }

    #[test]
    fn an_answer_of_only_blank_lines_is_the_empty_state() {
        let view = shaped("\n   \n");
        assert!(view.empty_state.is_some());
        assert_eq!(view.label, EMPTY_LABEL);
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

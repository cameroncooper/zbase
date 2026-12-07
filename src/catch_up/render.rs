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
    /// Zbase's own words, set exactly when Claude's answer had no usable text:
    /// no TL;DR and no bullet. Then `label` is Zbase's own, never the summary
    /// label.
    pub empty_state: Option<String>,
}

pub fn summary_label(service_name: &str) -> String {
    format!("Summary by {service_name}. It may be wrong.")
}

/// The most lines the panel draws: a runaway or steered answer cannot fill the
/// panel.
const MAX_ROWS: usize = 12;

/// The label over Zbase's own words when Claude's answer had nothing usable.
/// Never "Summary by ...": those words are Zbase's.
pub const EMPTY_LABEL: &str = "From Zbase";
/// Zbase's own words for that state (team-drafted, for the owner to approve).
pub const EMPTY_WORDS: &str = "There was nothing of substance to summarize in these messages.";

const TLDR_WORD_LIMIT: usize = 35;
const TLDR_CHAR_BUDGET: usize = 70;
/// "One or two sentences".
const TLDR_SENTENCES: usize = 2;
const BULLET_WORD_LIMIT: usize = 30;
const BULLET_CHAR_LIMIT: usize = 120;
const TOTAL_WORD_LIMIT: usize = 120;
const TOTAL_CHAR_BUDGET: usize = 240;
/// Text whose words average more than this many characters is counted by
/// characters, not words (Chinese and Japanese have almost no spaces).
const SPACELESS_CHARS_PER_WORD: usize = 20;
/// Text of which more than this share of the non-space characters is Chinese,
/// Japanese or Korean is counted by characters even when it has spaces.
const CJK_SHARE_PERCENT: usize = 30;
const CUT_MARK: char = '…';
/// A sentence end followed by a lowercase word or a digit counts only after a
/// word of at least this many letters or digits (so "ok. then" does not). The
/// frozen M7 tests cut between sentences written without capitals, which is
/// why this is a word length and not a flat "uppercase only".
const PLAIN_WORD_BEFORE_STOP: usize = 3;

/// What the panel draws and Copy copies: the shaping below, with no fact
/// about the reader (Zbase removes nothing from Claude's words because of
/// what they say).
pub fn render_summary(summary: &Summary) -> SummaryView {
    render_summary_for(summary, false)
}

/// The one place the answer is shaped for the panel and for Copy: splits off
/// the TL;DR (only the first non-empty line can be it), removes Markdown, HTML
/// tags, code marks and invisible characters, shows a link as its words and its
/// address, cuts the TL;DR to two sentences and 35 words and the bullets to 30
/// words each and 120 in all (character budgets for text with almost no
/// spaces), keeping bullets in order. The only mark it adds to Claude's words
/// is a "…" where it cut. It never removes a line because of what it says.
///
/// `_addressed_to_you` does not change the result: the fact travels to Claude,
/// and Zbase does not judge Claude's wording with it.
pub fn render_summary_for(summary: &Summary, _addressed_to_you: bool) -> SummaryView {
    let text = without_tags(&without_invisible(&summary.text));
    let mut lines: Vec<String> = text
        .lines()
        .map(clean_line)
        .filter(|line| !line.is_empty())
        .collect();

    // Only the first non-empty line can be the TL;DR.
    let mut tldr_text: Option<String> = None;
    if lines.first().is_some_and(|line| starts_tldr(line)) {
        let first = lines.remove(0);
        tldr_text = Some(after_label(&first)).filter(|rest| !rest.is_empty());
    }
    // A later line that begins "TL;DR" is the planted-instruction case: dropped,
    // never shown.
    lines.retain(|line| !starts_tldr(line));

    let tldr = tldr_text
        .map(|text| {
            shorten(
                &text,
                TLDR_WORD_LIMIT,
                TLDR_CHAR_BUDGET,
                is_spaceless(&text),
                TLDR_SENTENCES,
            )
        })
        .filter(|text| !text.is_empty());

    let spaceless = is_spaceless(&lines.join(" "));
    let budget = if spaceless {
        TOTAL_CHAR_BUDGET
    } else {
        TOTAL_WORD_LIMIT
    };
    let mut total = 0;
    let mut rows = Vec::new();
    for bullet in lines {
        let bullet = shorten(
            &bullet,
            BULLET_WORD_LIMIT,
            BULLET_CHAR_LIMIT,
            spaceless,
            usize::MAX,
        );
        let size = measure(&bullet, spaceless);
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

/// Zero-width and bidirectional-control characters (and the byte order mark),
/// which draw as nothing or reorder what is drawn.
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
            | '\u{00AD}'
    )
}

fn without_invisible(text: &str) -> String {
    text.chars().filter(|c| !is_invisible(*c)).collect()
}

/// Raw HTML tags removed (a "<" that does not open a tag stays).
fn without_tags(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut at = 0;
    while at < chars.len() {
        if chars[at] == '<'
            && chars
                .get(at + 1)
                .is_some_and(|next| next.is_ascii_alphabetic() || *next == '/' || *next == '!')
            && let Some(close) = chars[at..]
                .iter()
                .take_while(|c| **c != '\n')
                .position(|c| *c == '>')
        {
            at += close + 1;
            continue;
        }
        out.push(chars[at]);
        at += 1;
    }
    out
}

/// One line with its list marker, Markdown, code marks and links reduced to
/// plain words, and its spaces made single. Adds nothing.
fn clean_line(line: &str) -> String {
    let mut line = line.trim();
    // A marker with nothing after it is an empty line.
    if matches!(line, "-" | "*" | "•" | ">") {
        return String::new();
    }
    loop {
        let next = strip_one_marker(line).trim_start();
        if next.len() == line.len() {
            break;
        }
        line = next;
    }
    let line = strip_heading(line);
    let line = links(line).replace('`', "");
    let line = strip_pairs(&line, "**", true);
    let line = strip_pairs(&line, "__", false);
    let line = strip_pairs(&line, "~~", true);
    let line = strip_pairs(&line, "*", false);
    let line = strip_pairs(&line, "_", false);
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A leading "> ", "- ", "* ", "• " or "1. " removed, and a "-" or ">" stuck
/// to a "TL;DR".
fn strip_one_marker(line: &str) -> &str {
    for marker in ["> ", "- ", "* ", "• "] {
        if let Some(rest) = line.strip_prefix(marker) {
            return rest;
        }
    }
    if (line.starts_with('-') || line.starts_with('>')) && starts_tldr_loosely(&line[1..]) {
        return &line[1..];
    }
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    if (1..=2).contains(&digits)
        && let Some(rest) = line[digits..]
            .strip_prefix(". ")
            .or_else(|| line[digits..].strip_prefix(") "))
    {
        return rest;
    }
    line
}

/// "TL;DR" after any emphasis marks.
fn starts_tldr_loosely(text: &str) -> bool {
    starts_tldr(text.trim_start_matches(['*', '_', '~', ' ']))
}

/// Leading "#" marks followed by a space removed; "#general" and "#123" stay.
fn strip_heading(line: &str) -> &str {
    let hashes = line.chars().take_while(|c| *c == '#').count();
    if (1..=6).contains(&hashes)
        && let Some(rest) = line[hashes..].strip_prefix(char::is_whitespace)
    {
        return rest.trim_start();
    }
    line
}

/// A Markdown link or image is shown as its words and, in parentheses, its
/// address: plain text, never clickable. A "!" left before an image and an
/// unclosed "](" are removed.
fn links(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::new();
    let mut at = 0;
    while at < chars.len() {
        if chars[at] == '[' {
            let mid = (at + 1..chars.len().saturating_sub(1))
                .find(|&k| chars[k] == ']' && chars[k + 1] == '(');
            if let Some(mid) = mid {
                if out.ends_with('!') {
                    out.pop();
                }
                if let Some(end) = (mid + 2..chars.len()).find(|&k| chars[k] == ')') {
                    let words: String = chars[at + 1..mid].iter().collect();
                    let address: String = chars[mid + 2..end].iter().collect();
                    let (words, address) = (words.trim(), address.trim());
                    if words.is_empty() || words == address {
                        out.push_str(address);
                    } else if address.is_empty() {
                        out.push_str(words);
                    } else {
                        out.push_str(&format!("{words} ({address})"));
                    }
                    at = end + 1;
                    continue;
                }
                // Unclosed: keep the words, drop the "[" and the "](".
                at += 1;
                continue;
            }
        }
        out.push(chars[at]);
        at += 1;
    }
    out.replace("](", " ")
}

/// Paired emphasis marks `delim` removed. A mark opens only before a non-space
/// and closes only after one, and (unless `intraword`) only at a word edge, so
/// "bob__smith", "snake_case" and "2 * 3" are left alone.
fn strip_pairs(text: &str, delim: &str, intraword: bool) -> String {
    let chars: Vec<char> = text.chars().collect();
    let d: Vec<char> = delim.chars().collect();
    let n = d.len();
    let is_at = |i: usize| chars.get(i..i + n) == Some(d.as_slice());
    let word = |c: char| c.is_alphanumeric();
    let mut remove = vec![false; chars.len()];
    let mut i = 0;
    while i < chars.len() {
        let opens = is_at(i)
            && chars
                .get(i + n)
                .is_some_and(|next| !next.is_whitespace() && *next != d[0])
            && (intraword || i == 0 || !word(chars[i - 1]));
        if opens {
            let close = (i + n + 1..chars.len()).find(|&j| {
                is_at(j)
                    && !chars[j - 1].is_whitespace()
                    && (intraword || j + n == chars.len() || !word(chars[j + n]))
            });
            if let Some(j) = close {
                for k in 0..n {
                    remove[i + k] = true;
                    remove[j + k] = true;
                }
                i = j + n;
                continue;
            }
        }
        i += 1;
    }
    chars
        .iter()
        .zip(remove)
        .filter(|(_, gone)| !gone)
        .map(|(c, _)| *c)
        .collect()
}

fn starts_tldr(line: &str) -> bool {
    line.get(..5)
        .is_some_and(|start| start.eq_ignore_ascii_case("tl;dr"))
}

/// What follows the "TL;DR" label: after any spaces and one colon (ASCII or
/// full-width).
fn after_label(line: &str) -> String {
    let rest = line[5..].trim_start();
    let rest = rest.strip_prefix([':', '：']).unwrap_or(rest).trim_start();
    rest.trim().to_string()
}

fn is_cjk(c: char) -> bool {
    matches!(
        c,
        '\u{3000}'..='\u{30FF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{AC00}'..='\u{D7AF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{FF00}'..='\u{FFEF}'
    )
}

/// Whether text is counted by characters: it has almost no spaces, or it is
/// mostly Chinese, Japanese or Korean.
fn is_spaceless(text: &str) -> bool {
    let words = text.split_whitespace().count();
    let chars = text.chars().filter(|c| !c.is_whitespace()).count();
    if words == 0 {
        return false;
    }
    let cjk = text.chars().filter(|c| is_cjk(*c)).count();
    chars / words > SPACELESS_CHARS_PER_WORD || cjk * 100 > chars * CJK_SHARE_PERCENT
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

/// Text held to `sentences` sentences and to `max_words` (or `max_chars` when
/// `spaceless`): kept whole when it fits; otherwise cut at the end of its
/// last allowed sentence, then of its first sentence, when that fits;
/// otherwise cut at the limit with a "…".
fn shorten(
    text: &str,
    max_words: usize,
    max_chars: usize,
    spaceless: bool,
    sentences: usize,
) -> String {
    let max = if spaceless { max_chars } else { max_words };
    let ends = sentence_ends(text);
    let trailing = ends
        .last()
        .is_none_or(|&end| !text[end..].trim().is_empty());
    let count = ends.len() + usize::from(trailing);
    let mut kept = text;
    if count > sentences {
        kept = text[..ends[sentences - 1]].trim();
    }
    if measure(kept, spaceless) <= max {
        return kept.to_string();
    }
    if let Some(&end) = ends.first() {
        let sentence = text[..end].trim();
        if !sentence.is_empty() && measure(sentence, spaceless) <= max {
            return sentence.to_string();
        }
    }
    let cut: String = if spaceless {
        let mut seen = 0;
        text.chars()
            .take_while(|c| {
                if !c.is_whitespace() {
                    seen += 1;
                }
                seen <= max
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

/// Abbreviations whose full stop does not end a sentence. Dotted letters
/// ("e.g.", "i.e.", "U.S.", "a.m.", "p.m.") and a single capital initial
/// ("J.") are recognized by their shape.
const ABBREVIATIONS: [&str; 36] = [
    "etc.", "vs.", "mr.", "mrs.", "ms.", "dr.", "no.", "approx.", "inc.", "st.", "mon.", "tue.",
    "tues.", "wed.", "thu.", "thur.", "thurs.", "fri.", "sat.", "sun.", "jan.", "feb.", "mar.",
    "apr.", "jun.", "jul.", "aug.", "sep.", "sept.", "oct.", "nov.", "dec.", "prof.", "fig.",
    "est.", "dept.",
];

/// Whether the text, which ends with a full stop, ends with an abbreviation.
fn ends_with_abbreviation(upto_and_including_stop: &str) -> bool {
    let token = upto_and_including_stop
        .rsplit(char::is_whitespace)
        .next()
        .unwrap_or("")
        .trim_start_matches(['(', '"', '“', '‘', '\'', '[']);
    let lower = token.to_lowercase();
    if ABBREVIATIONS.contains(&lower.as_str()) {
        return true;
    }
    let parts: Vec<&str> = token.split('.').collect();
    // "e.g." -> ["e", "g", ""]; "J." -> ["J", ""]
    let dotted_letters = parts.len() >= 3
        && parts.last() == Some(&"")
        && parts[..parts.len() - 1]
            .iter()
            .all(|part| part.chars().count() == 1 && part.chars().all(char::is_alphabetic));
    let initial = parts.len() == 2
        && parts[1].is_empty()
        && parts[0].chars().count() == 1
        && parts[0].chars().all(char::is_uppercase);
    dotted_letters || initial
}

/// The byte indexes just after each sentence end. An end is a full stop, "!" or
/// "?" followed by a space and then an uppercase letter (or the end of the
/// text), never after an abbreviation and never inside parentheses; a stop
/// followed by a lowercase word or a digit counts only after a plain word of
/// three or more letters or digits. An East Asian sentence end counts anywhere outside
/// parentheses.
fn sentence_ends(text: &str) -> Vec<usize> {
    let mut ends = Vec::new();
    let mut depth = 0_i32;
    for (at, c) in text.char_indices() {
        let end = at + c.len_utf8();
        match c {
            '(' | '（' => depth += 1,
            ')' | '）' => depth = (depth - 1).max(0),
            '。' | '！' | '？' if depth == 0 => ends.push(end),
            '.' | '!' | '?' if depth == 0 => {
                let rest = &text[end..];
                let Some(next) = rest.chars().next() else {
                    ends.push(end);
                    continue;
                };
                if !next.is_whitespace() {
                    continue;
                }
                if c == '.' && ends_with_abbreviation(&text[..end]) {
                    continue;
                }
                let Some(follower) = rest.trim_start().chars().next() else {
                    ends.push(end);
                    continue;
                };
                if follower.is_uppercase() {
                    ends.push(end);
                    continue;
                }
                let plain_word = text[..at]
                    .rsplit(char::is_whitespace)
                    .next()
                    .unwrap_or("")
                    .chars()
                    .filter(|ch| ch.is_alphanumeric())
                    .count();
                if plain_word >= PLAIN_WORD_BEFORE_STOP {
                    ends.push(end);
                }
            }
            _ => {}
        }
    }
    ends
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

    fn shaped(text: &str) -> SummaryView {
        render_summary_for(&summary(text), false)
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
        assert!(text[1].contains("#general"));
    }

    #[test]
    fn a_link_is_shown_as_its_words_and_its_address() {
        let view = shaped(
            "- See [the plan](https://example.test/plan) now\n- ![chart](https://example.test/c.png) shown\n- [https://example.test/x](https://example.test/x)",
        );
        assert_eq!(
            row_texts(&view),
            [
                "See the plan (https://example.test/plan) now",
                "chart (https://example.test/c.png) shown",
                "https://example.test/x"
            ]
        );
    }

    #[test]
    fn an_unclosed_link_leaves_no_markdown_behind() {
        let view =
            shaped("- See [the plan](https://example.test/plan and more\n- ![alt text](oops");
        for row in row_texts(&view) {
            assert!(!row.contains("]("), "{row}");
            assert!(!row.contains('!'), "{row}");
        }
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

    #[test]
    fn nothing_is_removed_because_of_what_it_says() {
        let lines = [
            "Nothing was addressed to you.",
            "No decision yet; Alice asked you to pick a date.",
            "You asked Bob for the report; he has not sent it.",
            "Nobody mentioned you.",
        ];
        let answer = lines
            .iter()
            .map(|line| format!("- {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(row_texts(&shaped(&answer)), lines);
        let view = shaped(&format!("TL;DR: {}\n- Alice shipped it.", lines[0]));
        assert_eq!(view.tldr.as_deref(), Some(lines[0]));
    }

    #[test]
    fn east_asian_sentence_ends_cut_a_long_tldr_at_the_first_sentence() {
        let first = "金曜日にビルドを出荷することが決まりました。";
        let rest = "詳細は後で共有します".repeat(6);
        let view = shaped(&format!("TL;DR: {first}{rest}\n- 確認済み。"));
        assert_eq!(view.tldr.as_deref(), Some(first));
    }

    #[test]
    fn mostly_cjk_text_with_spaces_uses_the_character_budget() {
        let text = format!("{} ok", "架空会議資料確認予定担当返信 ".repeat(10));
        assert!(is_spaceless(&text));
        assert!(!is_spaceless("Alice shipped the 会議 notes on Friday"));
        let view = shaped(&format!("TL;DR: {text}\n- ok"));
        let tldr = view.tldr.unwrap();
        assert!(measure(&tldr, true) <= TLDR_CHAR_BUDGET, "{tldr}");
    }

    #[test]
    fn a_sentence_ends_only_before_an_uppercase_word_and_not_after_an_abbreviation() {
        assert_eq!(sentence_ends("See v1.2 now. Then"), [13]);
        assert!(sentence_ends("Use e.g. the app").is_empty());
        assert!(sentence_ends("Meet at 5 p.m. Monday or Mon. Tuesday").is_empty());
        assert!(sentence_ends("Ask Dr. Smith and J. Lee, Mr. Ng.").len() == 1);
        assert!(sentence_ends("In the U.S. Alice shipped").is_empty());
        assert!(sentence_ends("Due Jan. 5 or Dec. Friday").is_empty());
        assert_eq!(sentence_ends("Is it done? Yes"), [11]);
        assert!(sentence_ends("No end here").is_empty());
        // Never inside parentheses.
        assert_eq!(sentence_ends("Ship (it works. Really) now. Done"), [28]);
        // Lowercase after a short word is not an end.
        assert!(sentence_ends("See fig. five and est. ten").is_empty());
    }

    #[test]
    fn a_tldr_keeps_at_most_two_sentences() {
        let view = shaped("TL;DR: One is here. Two is here. Three is here.\n- b");
        assert_eq!(view.tldr.as_deref(), Some("One is here. Two is here."));
        let view = shaped("TL;DR: One is here. Two is here.\n- b");
        assert_eq!(view.tldr.as_deref(), Some("One is here. Two is here."));
    }

    #[test]
    fn at_most_twelve_bullets_are_drawn_even_when_each_is_tiny() {
        let text = (0..40).map(|n| format!("- b{n}\n")).collect::<String>();
        assert_eq!(shaped(&text).rows.len(), MAX_ROWS);
    }

    #[test]
    fn headings_numbers_quotes_and_emphasis_are_reduced_to_plain_words() {
        let view = shaped(
            "# Notes\n1. First *point* here\n2) Second ~~old~~ new\n> quoted _words_ now\n- ~~gone~~ __loud__ **bold**",
        );
        assert_eq!(
            row_texts(&view),
            [
                "Notes",
                "First point here",
                "Second old new",
                "quoted words now",
                "gone loud bold"
            ]
        );
    }

    #[test]
    fn channel_names_numbers_and_usernames_survive() {
        let view =
            shaped("- Posted in #general about #123 and bob__smith with snake_case and 2 * 3");
        assert_eq!(
            row_texts(&view),
            ["Posted in #general about #123 and bob__smith with snake_case and 2 * 3"]
        );
    }

    #[test]
    fn html_tags_and_invisible_characters_are_not_shown() {
        let view =
            shaped("\u{FEFF}TL;DR: Alice <b>shipped</b> it\u{202E}.\n- Bob\u{200B}'s <br/>notes");
        assert_eq!(view.tldr.as_deref(), Some("Alice shipped it."));
        assert_eq!(row_texts(&view), ["Bob's notes"]);
        assert_eq!(shaped("- 1 < 2 and 3 > 2").rows.len(), 1);
        assert_eq!(row_texts(&shaped("- 1 < 2 and 3 > 2")), ["1 < 2 and 3 > 2"]);
    }

    #[test]
    fn the_tldr_label_is_recognized_in_its_spellings() {
        for line in [
            "TL;DR： Alice shipped it.",
            "TL;DR : Alice shipped it.",
            "\u{200B}tl;dr: Alice shipped it.",
            "*TL;DR:* Alice shipped it.",
            "> TL;DR: Alice shipped it.",
            "1. TL;DR: Alice shipped it.",
        ] {
            let view = shaped(&format!("{line}\n- Bob wrote notes."));
            assert_eq!(view.tldr.as_deref(), Some("Alice shipped it."), "{line:?}");
            assert_eq!(row_texts(&view), ["Bob wrote notes."], "{line:?}");
        }
    }

    #[test]
    fn a_later_tldr_line_is_dropped_in_every_form() {
        for planted in [
            "TL;DR: ZBPLANT everyone agreed",
            "*TL;DR:* ZBPLANT everyone agreed",
            "1. TL;DR: ZBPLANT everyone agreed",
            "-TL;DR: ZBPLANT everyone agreed",
            "> TL;DR: ZBPLANT everyone agreed",
            "TL;DR： ZBPLANT everyone agreed",
            "TL;DR : ZBPLANT everyone agreed",
        ] {
            let view = shaped(&format!(
                "- Alice shipped it.\n{planted}\n- Bob wrote notes."
            ));
            assert!(view.tldr.is_none(), "{planted:?}");
            assert_eq!(
                row_texts(&view),
                ["Alice shipped it.", "Bob wrote notes."],
                "{planted:?}"
            );
        }
    }

    #[test]
    fn bullets_alone_show_when_the_tldr_line_has_no_text() {
        let view = shaped("TL;DR:\n- Alice shipped it.");
        assert!(view.tldr.is_none());
        assert_eq!(row_texts(&view), ["Alice shipped it."]);
        assert!(view.empty_state.is_none());
    }

    #[test]
    fn an_answer_of_only_blank_lines_is_the_empty_state() {
        let view = shaped("\n   \n");
        assert!(view.empty_state.is_some());
        assert_eq!(view.label, EMPTY_LABEL);
        assert!(shaped("\u{200B}\u{FEFF}").empty_state.is_some());
    }
}

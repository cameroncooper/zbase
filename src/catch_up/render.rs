//! The summary as rows of plain text: one row per bullet, nothing in it
//! clickable, always under the label that says who wrote it and that it may be
//! wrong. Zbase has no screen tests, so this pure function is what the tests
//! hold to; the panel draws exactly these rows.
//!
//! What the panel may show (the team's redone analysis, 7 December 2026) is
//! stated as what is allowed, not as lists of what to remove:
//! 1. Only letters, marks, numbers, punctuation, symbols and spaces are kept
//!    (by Unicode category); every control, format, private-use and unassigned
//!    character is dropped, and line and paragraph separators are line breaks.
//! 2. Each non-empty line is one row. One leading list marker is removed, bold
//!    (`**`) and backtick marks are removed, and a Markdown link shows as
//!    "words (address)". Nothing else is changed.
//! 3. Only the first row can be the TL;DR. No row is dropped for its wording.
//! 4. Limits: a word is a run of non-space text, each Chinese, Japanese or
//!    Korean character counts as half a word; the TL;DR is cut at 35 words,
//!    there are at most five bullets of at most 30 words each and 120 in all,
//!    every cut ends with "…", and when rows are cut or left out the last
//!    shown row ends with "…".
//! 5. The empty state shows only when no letter or number is left.
use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory};

use crate::domain::message::MessageFragment;

use super::question::{Answer, ReadingLink, web_address};
use super::summarizer::Summary;

/// Shown under an answer made with search on when no search was made.
pub const NO_SEARCH_WORDS: &str = "No web search was needed.";
/// Beside a query that holds a participant's username or five or more words in
/// a row from the messages: the person sees what left.
pub const LEAK_NOTE: &str = "includes words from the messages";
/// The marker of a suggested question after a summary's bullets.
const SUGGESTION_MARK: &str = "Q:";
/// The most suggested questions shown.
const MAX_SUGGESTIONS: usize = 3;

#[derive(Clone)]
pub struct SummaryView {
    /// "Summary by Claude Code. It may be wrong."
    pub label: String,
    /// One row per bullet; every fragment is text, never a link or mention.
    pub rows: Vec<Vec<MessageFragment>>,
    /// The TL;DR sentence or two alone, without its "TL;DR:" prefix; never
    /// empty.
    pub tldr: Option<String>,
    /// Zbase's own words, set exactly when no letter or number is left of
    /// Claude's answer. Then `label` is Zbase's own, never the summary label.
    pub empty_state: Option<String>,
}

impl std::fmt::Debug for SummaryView {
    /// Counts only, never Claude's words.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SummaryView")
            .field("rows", &self.rows.len())
            .field("has_tldr", &self.tldr.is_some())
            .field("empty_state", &self.empty_state.is_some())
            .finish()
    }
}

pub fn summary_label(service_name: &str) -> String {
    format!("Summary by {service_name}. It may be wrong.")
}

/// The label over Zbase's own words when Claude's answer had nothing usable.
/// Never "Summary by ...": those words are Zbase's.
pub const EMPTY_LABEL: &str = "From Zbase";
/// Zbase's own words for that state (team-drafted, for the owner to approve).
pub const EMPTY_WORDS: &str = "There was nothing of substance to summarize in these messages.";

/// Limits are held in half words, so a Chinese, Japanese or Korean character
/// can count as half a word.
const WORD: usize = 2;
const TLDR_LIMIT: usize = 35 * WORD;
const BULLET_LIMIT: usize = 30 * WORD;
const TOTAL_LIMIT: usize = 120 * WORD;
const MAX_BULLETS: usize = 5;
/// When the total budget runs out inside a bullet, at least this much of it is
/// shown; otherwise the previous bullet ends there.
const MIN_PARTIAL: usize = 5 * WORD;
/// The one mark Zbase adds to Claude's words, where it cut.
const CUT_MARK: char = '…';
/// No row is longer than this, so text with no spaces still has a limit.
const ROW_CHARS: usize = 300;

/// What the panel draws and Copy copies: the shaping below, with no fact
/// about the reader (Zbase removes nothing from Claude's words because of
/// what they say).
pub fn render_summary(summary: &Summary) -> SummaryView {
    render_summary_for(summary, false)
}

/// Whether the question box is drawn under this summary: under any completed
/// summary, one in its empty state included (a question can still be asked
/// about the messages).
pub fn summary_shows_questions(_view: &SummaryView) -> bool {
    true
}

/// The one place the answer is shaped for the panel and for Copy, when
/// suggested questions were requested for it (the questions switch was on
/// when it was made): the "Q:" lines after the last bullet are suggestions,
/// never summary rows.
///
/// `_addressed_to_you` does not change the result: the fact travels to Claude,
/// and Zbase does not judge Claude's wording with it.
pub fn render_summary_for(summary: &Summary, _addressed_to_you: bool) -> SummaryView {
    render_summary_with(summary, true)
}

/// The lines of an answer's text (already shaped by the allowed characters),
/// and where the suggested questions start: the run of "Q:" lines after the
/// last line that is not one. A "Q:" line with anything after it is not a
/// suggestion.
fn split_suggestions(text: &str) -> (Vec<&str>, usize) {
    let lines: Vec<&str> = text.split('\n').collect();
    let cut = lines
        .iter()
        .rposition(|line| {
            let line = line.trim_start();
            !line.is_empty() && !line.starts_with(SUGGESTION_MARK)
        })
        .map_or(0, |last| last + 1);
    (lines, cut)
}

/// The summary as drawn. With `suggestions_requested`, the "Q:" lines after
/// the last bullet are left out of the rows (they are suggested questions);
/// without it, every line is an ordinary row under the same rules.
pub fn render_summary_with(summary: &Summary, suggestions_requested: bool) -> SummaryView {
    let text = allowed_characters(&summary.text);
    let (lines, cut) = split_suggestions(&text);
    let shown = if suggestions_requested {
        &lines[..cut]
    } else {
        &lines[..]
    };
    let mut rows: Vec<String> = shown
        .iter()
        .map(|line| row_text(line))
        .filter(|row| !row.is_empty())
        .collect();

    // Only the first row can be the TL;DR.
    let mut tldr_text: Option<String> = None;
    if let Some(rest) = rows.first().and_then(|row| tldr_rest(row)) {
        rows.remove(0);
        // A first row that is only the label: the next row is the TL;DR.
        tldr_text = if rest.is_empty() && !rows.is_empty() {
            Some(rows.remove(0))
        } else {
            Some(rest).filter(|rest| !rest.is_empty())
        };
    }

    let has_text = tldr_text
        .iter()
        .chain(rows.iter())
        .any(|text| text.chars().any(char::is_alphanumeric));
    if !has_text {
        return SummaryView {
            label: EMPTY_LABEL.to_string(),
            rows: Vec::new(),
            tldr: None,
            empty_state: Some(EMPTY_WORDS.to_string()),
        };
    }

    let tldr = tldr_text.map(|text| fit(&text, TLDR_LIMIT));

    let mut bullets: Vec<String> = Vec::new();
    let mut remaining = TOTAL_LIMIT;
    let mut left_out = false;
    for (n, row) in rows.into_iter().enumerate() {
        if n >= MAX_BULLETS || remaining == 0 {
            left_out = true;
            break;
        }
        let limit = BULLET_LIMIT.min(remaining);
        let size = cost(&row);
        if size <= limit {
            remaining -= size;
            bullets.push(row);
            continue;
        }
        if limit < MIN_PARTIAL {
            // The budget ends too early in this bullet to show part of it:
            // the previous bullet ends there.
            left_out = true;
            break;
        }
        let part = &row[..cut_end(&row, limit)];
        remaining = remaining.saturating_sub(cost(part));
        bullets.push(format!("{}{CUT_MARK}", part.trim_end()));
    }
    if left_out
        && let Some(last) = bullets.last_mut()
        && !last.ends_with(CUT_MARK)
    {
        last.push(CUT_MARK);
    }

    SummaryView {
        label: summary_label(&summary.service_name),
        rows: bullets
            .into_iter()
            .map(|bullet| vec![MessageFragment::Text(bullet)])
            .collect(),
        tldr,
        empty_state: None,
    }
}

/// The suggested questions at the end of a summary: at most three, each from a
/// line that starts "Q:" and holds a question after it. A line with nothing
/// after the marker is dropped. Shaped by the same allowed characters as any
/// answer.
pub fn suggested_questions(summary_text: &str) -> Vec<String> {
    let text = allowed_characters(summary_text);
    let (lines, cut) = split_suggestions(&text);
    lines[cut..]
        .iter()
        .filter_map(|line| line.trim_start().strip_prefix(SUGGESTION_MARK))
        .map(|rest| rest.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|question| question.chars().any(char::is_alphanumeric))
        .map(|question| {
            if question.chars().count() > ROW_CHARS {
                cut_chars(&question, ROW_CHARS)
            } else {
                question
            }
        })
        .take(MAX_SUGGESTIONS)
        .collect()
}

/// At most `limit` characters of `text`, then "…".
fn cut_chars(text: &str, limit: usize) -> String {
    let end = text
        .char_indices()
        .nth(limit)
        .map_or(text.len(), |(at, _)| at);
    format!("{}{CUT_MARK}", text[..end].trim_end())
}

/// What the panel draws under a question: the answer as plain rows (shaped by
/// the same allowed characters as a summary, no wording filter), and, with
/// search on, what it read and what it searched for.
#[derive(Clone)]
pub struct AnswerView {
    /// "Answer by Claude Code. It may be wrong."
    pub label: String,
    /// One row per line of the answer; every fragment is text, never a link
    /// or a mention.
    pub rows: Vec<Vec<MessageFragment>>,
    /// The links the search results returned, for "Further reading". The only
    /// thing in an answer that opens an address, and only on a click. Titles
    /// and domains are shaped; the address is one a browser would send to an
    /// http or https site.
    pub further_reading: Vec<ReadingLink>,
    /// Every query made, with a note when it holds words from the messages.
    pub searched_for: Vec<SearchedLine>,
    /// "No web search was needed." when search was on and none was made.
    pub no_search_words: Option<String>,
}

impl std::fmt::Debug for AnswerView {
    /// Counts only, never the answer, the titles, the addresses or the
    /// queries.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnswerView")
            .field("rows", &self.rows.len())
            .field("further_reading", &self.further_reading.len())
            .field("searched_for", &self.searched_for.len())
            .field("no_search_words", &self.no_search_words.is_some())
            .finish()
    }
}

/// One query under "Searched for".
#[derive(Clone, PartialEq, Eq)]
pub struct SearchedLine {
    pub query: String,
    pub note: Option<String>,
}

impl std::fmt::Debug for SearchedLine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SearchedLine")
            .field("query_len", &self.query.chars().count())
            .field("note", &self.note.is_some())
            .finish()
    }
}

/// The longest title and the longest query shown, in characters; a longer one
/// is cut and ends with "…".
const TITLE_CHARS: usize = 120;
const QUERY_CHARS: usize = 200;

/// Web text (a title, a domain, a query) on one line under the same allowed
/// characters as an answer, spaces made single, and no more than `limit`
/// characters.
fn shaped_line(text: &str, limit: usize) -> String {
    let line = allowed_characters(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if line.chars().count() > limit {
        cut_chars(&line, limit)
    } else {
        line
    }
}

pub fn answer_label(service_name: &str) -> String {
    format!("Answer by {service_name}. It may be wrong.")
}

/// The one place an answer is shaped for the panel and for Copy.
pub fn render_answer(answer: &Answer) -> AnswerView {
    let text = allowed_characters(&answer.text);
    let rows: Vec<Vec<MessageFragment>> = text
        .split('\n')
        .map(row_text)
        .filter(|row| !row.is_empty())
        .map(|row| vec![MessageFragment::Text(row)])
        .collect();
    let searched = answer.search_on && !answer.queries.is_empty();
    AnswerView {
        label: answer_label(&answer.service_name),
        rows,
        further_reading: if answer.search_on {
            answer
                .reading
                .iter()
                .filter_map(|link| {
                    // The address is checked again here, and the domain shown
                    // is its real host, whatever the link claims.
                    let host = web_address(&link.url)?;
                    let domain = shaped_line(&host, TITLE_CHARS);
                    let title = shaped_line(&link.title, TITLE_CHARS);
                    Some(ReadingLink {
                        title: if title.is_empty() {
                            domain.clone()
                        } else {
                            title
                        },
                        url: link.url.clone(),
                        domain,
                    })
                })
                .collect()
        } else {
            Vec::new()
        },
        searched_for: if answer.search_on {
            answer
                .queries
                .iter()
                .map(|searched| SearchedLine {
                    query: shaped_line(&searched.query, QUERY_CHARS),
                    note: searched.from_messages.then(|| LEAK_NOTE.to_string()),
                })
                .collect()
        } else {
            Vec::new()
        },
        no_search_words: (answer.search_on && !searched).then(|| NO_SEARCH_WORDS.to_string()),
    }
}

/// Where an address is opened: the person's browser in the app, a fake in
/// tests.
pub trait LinkOpener {
    fn open(&mut self, url: &str);
}

/// The one way an address from an answer is opened: the person's click on a
/// "Further reading" link. False when there is no such link.
pub fn open_further_reading(view: &AnswerView, index: usize, opener: &mut dyn LinkOpener) -> bool {
    let Some(link) = view.further_reading.get(index) else {
        return false;
    };
    // Checked again at the click: only an address a browser would send to an
    // http or https site is ever opened.
    if web_address(&link.url).is_none() {
        return false;
    }
    opener.open(&link.url);
    true
}

/// Only letters, marks, numbers, punctuation, symbols and spaces are kept
/// (decided by the character's Unicode category, not by a list). Every
/// control, format, private-use and unassigned character is dropped; line and
/// paragraph separators (and a carriage return) become line breaks, and a tab
/// becomes a space so the words around it stay apart.
fn allowed_characters(text: &str) -> String {
    text.chars()
        .filter_map(|c| match c {
            '\n' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}' => Some('\n'),
            '\t' => Some(' '),
            c => match c.general_category_group() {
                GeneralCategoryGroup::Letter
                | GeneralCategoryGroup::Mark
                | GeneralCategoryGroup::Number
                | GeneralCategoryGroup::Punctuation
                | GeneralCategoryGroup::Symbol => Some(c),
                GeneralCategoryGroup::Separator => Some(' '),
                GeneralCategoryGroup::Other => None,
            },
        })
        .collect()
}

/// One line as a row: one leading list marker removed, bold and code marks
/// removed where they wrap text as a pair, a Markdown link shown as its words
/// and its address, spaces made single, and no more than `ROW_CHARS`
/// characters. Nothing else is changed.
fn row_text(line: &str) -> String {
    let line = strip_marker(line.trim());
    let line = pairs(line.trim(), "**", true);
    let line = pairs(&line, "`", false);
    let line = links(&line);
    let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() > ROW_CHARS {
        let end = line
            .char_indices()
            .nth(ROW_CHARS)
            .map_or(line.len(), |(at, _)| at);
        return format!("{}{CUT_MARK}", line[..end].trim_end());
    }
    line
}

/// A leading "-", "*", "•" or "+" followed by a space, or a number of one or
/// two digits followed by "." or ")" and a space. "-5 degrees", "+1 from Bob",
/// "3.x is end of life" and "2024. A big year" have no marker.
fn strip_marker(line: &str) -> &str {
    let mut chars = line.chars();
    if let Some(first) = chars.next()
        && matches!(first, '-' | '*' | '•' | '+')
        && chars.as_str().starts_with(char::is_whitespace)
    {
        return chars.as_str();
    }
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    if (1..=2).contains(&digits) {
        let mut after = line[digits..].chars();
        if let Some(stop) = after.next()
            && matches!(stop, '.' | ')')
            && after.as_str().starts_with(char::is_whitespace)
        {
            return after.as_str();
        }
    }
    line
}

/// Where each complete "[words](address)" lies: the positions of "[", "]"
/// and the closing ")".
fn link_spans(chars: &[char]) -> Vec<(usize, usize, usize)> {
    let mut spans = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        if chars[at] == '['
            && let Some(mid) = (at + 1..chars.len()).find(|&k| chars[k] == ']')
            && chars.get(mid + 1) == Some(&'(')
            && let Some(end) = (mid + 2..chars.len()).find(|&k| chars[k] == ')')
        {
            spans.push((at, mid, end));
            at = end + 1;
            continue;
        }
        at += 1;
    }
    spans
}

/// "[words](address)" shown as "words (address)": plain text, never
/// clickable, and the address is always visible. Anything that is not a
/// complete link is left as it is.
fn links(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::new();
    let mut at = 0;
    for (open, mid, end) in link_spans(&chars) {
        out.extend(&chars[at..open]);
        let words: String = chars[open + 1..mid].iter().collect();
        let address: String = chars[mid + 2..end].iter().collect();
        out.push_str(&format!("{} ({})", words.trim(), address.trim()));
        at = end + 1;
    }
    out.extend(&chars[at..]);
    out
}

/// `mark` removed only where it wraps text as a pair: the opening mark has no
/// space after it, the closing mark none before it, and (when `word_edges`)
/// neither stands against a letter or digit outside the pair, so "2**10" and
/// "glob **/*.rs" keep their marks. A link's address is never touched.
fn pairs(line: &str, mark: &str, word_edges: bool) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mark: Vec<char> = mark.chars().collect();
    let width = mark.len();
    let mut guarded = vec![false; chars.len()];
    for (_, mid, end) in link_spans(&chars) {
        for slot in &mut guarded[mid + 1..=end] {
            *slot = true;
        }
    }
    let at_mark = |i: usize| {
        i + width <= chars.len()
            && chars[i..i + width] == mark[..]
            && !guarded[i..i + width].iter().any(|g| *g)
    };
    let mut out = String::new();
    let mut at = 0;
    while at < chars.len() {
        if at_mark(at) {
            let start = at + width;
            let opens = chars.get(start).is_some_and(|c| !c.is_whitespace())
                && (!word_edges || at == 0 || !chars[at - 1].is_alphanumeric());
            if opens
                && let Some(close) = (start + 1..chars.len()).find(|&k| {
                    at_mark(k)
                        && !chars[k - 1].is_whitespace()
                        && (!word_edges
                            || chars.get(k + width).is_none_or(|c| !c.is_alphanumeric()))
                })
            {
                out.extend(&chars[start..close]);
                at = close + width;
                continue;
            }
        }
        out.push(chars[at]);
        at += 1;
    }
    out
}

/// When this (first) row is the TL;DR: after any marks (a heading, emphasis),
/// the letters t, l, d, r in that order, any case, with only non-letters
/// between them, then a character that is not a letter or digit (or the end).
/// "tldraw" and "TLDRs" are not labels. Returns what follows the label after
/// any emphasis marks, colon and spaces; empty when the row is only the label.
fn tldr_rest(row: &str) -> Option<String> {
    let label = ['t', 'l', 'd', 'r'];
    let body = row.trim_start_matches(|c: char| !c.is_alphanumeric());
    let prefix = &row[..row.len() - body.len()];
    let mut matched = 0;
    for (at, c) in body.char_indices() {
        if !c.is_alphabetic() {
            if matched == 0 {
                return None;
            }
            continue;
        }
        let mut lower = c.to_lowercase();
        let first = lower.next();
        if lower.next().is_some() || first != Some(label[matched]) {
            return None;
        }
        matched += 1;
        if matched == label.len() {
            let after = &body[at + c.len_utf8()..];
            if after.chars().next().is_some_and(char::is_alphanumeric) {
                return None;
            }
            // After the label come marks (a closing bracket or emphasis), an
            // optional colon, and spaces.
            let marks = after.len()
                - after
                    .trim_start_matches(|c: char| !c.is_alphanumeric())
                    .len();
            let rest = match after[..marks].find([':', '：']) {
                Some(colon) => {
                    let width = after[colon..].chars().next().map_or(1, char::len_utf8);
                    &after[colon + width..]
                }
                None => after,
            };
            let emphasis = |c: char| matches!(c, '*' | '_') && prefix.contains(c);
            let rest = rest.trim_start().trim_start_matches(emphasis);
            return Some(rest.trim().to_string());
        }
    }
    None
}

fn is_cjk(c: char) -> bool {
    matches!(
        c,
        '\u{1100}'..='\u{11FF}'
            | '\u{3000}'..='\u{33FF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{A960}'..='\u{A97F}'
            | '\u{AC00}'..='\u{D7FF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{FF65}'..='\u{FF9F}'
            | '\u{20000}'..='\u{3134F}'
    )
}

/// The size of a run of text in half words: each token (text between spaces)
/// with anything other than Chinese, Japanese or Korean characters is one
/// word, and each Chinese, Japanese or Korean character is half a word. A "…"
/// counts like any other character, Claude's own included.
fn cost(text: &str) -> usize {
    text.split_whitespace()
        .map(|token| {
            let cjk = token.chars().filter(|c| is_cjk(*c)).count();
            let other = token.chars().any(|c| !is_cjk(c));
            cjk + if other { WORD } else { 0 }
        })
        .sum()
}

/// The beginning of `text` that costs at most `limit`, then "…".
fn cut(text: &str, limit: usize) -> String {
    format!("{}{CUT_MARK}", text[..cut_end(text, limit)].trim_end())
}

/// Where the beginning of `text` that costs at most `limit` ends.
fn cut_end(text: &str, limit: usize) -> usize {
    let mut spent = 0;
    let mut end = 0;
    let mut in_token = false;
    let mut token_has_other = false;
    for (at, c) in text.char_indices() {
        if c.is_whitespace() {
            in_token = false;
            continue;
        }
        if !in_token {
            in_token = true;
            token_has_other = false;
        }
        let add = if is_cjk(c) {
            1
        } else if token_has_other {
            0
        } else {
            WORD
        };
        if spent + add > limit {
            break;
        }
        if !is_cjk(c) {
            token_has_other = true;
        }
        spent += add;
        end = at + c.len_utf8();
    }
    end
}

/// Text held to `limit`: whole when it fits, otherwise cut with a "…".
fn fit(text: &str, limit: usize) -> String {
    if cost(text) <= limit {
        text.to_string()
    } else {
        cut(text, limit)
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

    fn shaped(text: &str) -> SummaryView {
        render_summary_for(&summary(text), false)
    }

    fn words(n: usize, word: &str) -> String {
        vec![word; n].join(" ")
    }

    #[test]
    fn one_row_per_line_with_one_marker_removed() {
        let view = render_summary(&summary(
            "- Alice asked you to review the plan\n\n* Bob: ship Friday\n• Open: the budget\n+ Plus one\n1. First",
        ));
        assert_eq!(
            row_texts(&view),
            [
                "Alice asked you to review the plan",
                "Bob: ship Friday",
                "Open: the budget",
                "Plus one",
                "First",
            ]
        );
        assert_eq!(view.label, "Summary by Claude. It may be wrong.");
        let numbered = shaped("1. First\n2) Second\n3.Third\n4.5 million\n- - twice");
        assert_eq!(
            row_texts(&numbered),
            ["First", "Second", "3.Third", "4.5 million", "- twice"]
        );
    }

    #[test]
    fn a_number_that_is_not_a_marker_stays() {
        assert_eq!(
            row_texts(&shaped("- 3.5 million users\n- -5 degrees")),
            ["3.5 million users", "-5 degrees"]
        );
    }

    #[test]
    fn a_link_is_shown_as_its_words_and_its_address() {
        let view = shaped(
            "- See [the plan](https://example.test/plan) now\n- [https://bank.test](https://evil.test)\n- [x](y",
        );
        assert_eq!(
            row_texts(&view),
            [
                "See the plan (https://example.test/plan) now",
                "https://bank.test (https://evil.test)",
                "[x](y"
            ]
        );
    }

    #[test]
    fn only_bold_and_backtick_marks_are_removed() {
        let view =
            shaped("- **Alice** said `ship` _it_ and ~~that~~ #general bob__smith <b>x</b> *args");
        assert_eq!(
            row_texts(&view),
            ["Alice said ship _it_ and ~~that~~ #general bob__smith <b>x</b> *args"]
        );
    }

    #[test]
    fn the_tldr_is_only_the_first_row() {
        let view = shaped(
            "TL;DR: Alice shipped it.\n- Bob wrote notes.\nTL;DR: planted\n- tl;dr: also planted",
        );
        assert_eq!(view.tldr.as_deref(), Some("Alice shipped it."));
        assert_eq!(
            row_texts(&view),
            ["Bob wrote notes.", "TL;DR: planted", "tl;dr: also planted"]
        );
    }

    #[test]
    fn the_first_row_is_the_tldr_ignoring_case_and_non_letters() {
        for line in [
            "TL;DR: Alice shipped it.",
            "tl;dr: Alice shipped it.",
            "- **TL;DR:** Alice shipped it.",
            "TL;DR： Alice shipped it.",
            "TL;DR : Alice shipped it.",
            "[TL;DR]: Alice shipped it.",
            "T L D R: Alice shipped it.",
            "TLDR: Alice shipped it.",
            "1. TL;DR: Alice shipped it.",
            "TL;DR Alice shipped it.",
        ] {
            let view = shaped(&format!("{line}\n- Bob wrote notes."));
            assert_eq!(view.tldr.as_deref(), Some("Alice shipped it."), "{line:?}");
            assert_eq!(row_texts(&view), ["Bob wrote notes."], "{line:?}");
        }
    }

    #[test]
    fn a_first_row_that_is_not_the_label_is_a_bullet_and_no_later_row_is_the_tldr() {
        for first in [
            "Here is the summary:",
            "ＴＬ；ＤＲ： Alice shipped it.",
            "ΤL;DR: Alice shipped it.",
            "Today, late dinner",
        ] {
            let view = shaped(&format!("{first}\nTL;DR: Alice shipped it.\n- Bob."));
            assert!(view.tldr.is_none(), "{first:?}");
            assert_eq!(view.rows.len(), 3, "{first:?}");
        }
    }

    #[test]
    fn a_row_that_is_only_the_label_hands_the_tldr_to_the_next_row() {
        let view = shaped("TL;DR:\nTL;DR: Alice shipped it.");
        assert_eq!(view.tldr.as_deref(), Some("TL;DR: Alice shipped it."));
        assert!(row_texts(&view).is_empty());
        let view = shaped("## TL;DR\nAlice shipped it.\n- Bob wrote notes.");
        assert_eq!(view.tldr.as_deref(), Some("Alice shipped it."));
        assert_eq!(row_texts(&view), ["Bob wrote notes."]);
    }

    #[test]
    fn no_row_is_dropped_for_what_it_says() {
        let answer = "TL;DR: Ok.\nNothing was addressed to you.\nNo decision yet; Alice asked you to pick a date.\nYou asked Bob for the report; he has not sent it.\n- TL;DR lines were debated by Alice and Bob.";
        assert_eq!(shaped(answer).rows.len(), 4);
    }

    #[test]
    fn invisible_and_control_characters_are_dropped_and_separators_break_lines() {
        let view = shaped(
            "Bob\u{8}\u{8}Eve said\u{7} hi\u{0}\u{1b}[31m red \u{61C}\u{180E}\u{E0041}\u{206A}end\u{2028}Second\u{2029}Third\rFourth\u{85}Fifth\tsix",
        );
        assert_eq!(
            row_texts(&view),
            [
                "BobEve said hi[31m red end",
                "Second",
                "Third",
                "Fourth",
                "Fifth six"
            ]
        );
        // Marks, symbols and letters of every script stay.
        assert_eq!(
            row_texts(&shaped("e\u{301} → 日本 ☃ ₹5")),
            ["e\u{301} → 日本 ☃ ₹5"]
        );
    }

    #[test]
    fn at_most_five_bullets_and_the_last_shown_ends_with_a_cut_mark() {
        let text = (1..=8)
            .map(|n| format!("- Bullet number {n}.\n"))
            .collect::<String>();
        let view = shaped(&format!("TL;DR: Ok done.\n{text}"));
        let rows = row_texts(&view);
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[4], "Bullet number 5.…");
        assert!(!rows[3].ends_with('…'));
        // Exactly five: nothing was left out, so no mark.
        let five = shaped(
            &(1..=5)
                .map(|n| format!("- Bullet {n}\n"))
                .collect::<String>(),
        );
        assert_eq!(row_texts(&five)[4], "Bullet 5");
    }

    #[test]
    fn a_bullet_is_cut_at_thirty_words_and_the_total_at_one_hundred_twenty() {
        let view = shaped(&format!("- {}", words(40, "word")));
        assert_eq!(cost(&row_texts(&view)[0]), 30 * WORD);
        assert!(row_texts(&view)[0].ends_with("word…"));
        // Five bullets of thirty words are 150: the budget ends after four and
        // the last shown row ends with the mark.
        let text = (1..=5)
            .map(|n| format!("- B{n} {}\n", words(29, "word")))
            .collect::<String>();
        let rows = row_texts(&shaped(&text));
        let total: usize = rows.iter().map(|row| cost(row)).sum();
        assert!(total <= 120 * WORD, "{total}");
        assert_eq!(rows.len(), 4);
        assert!(rows.last().unwrap().ends_with('…'));
    }

    #[test]
    fn a_budget_that_ends_inside_a_bullet_cuts_it_or_ends_the_previous_bullet() {
        // Four bullets of 29 words use 116; four words remain, under five: the
        // previous bullet ends there.
        let text = (1..=5)
            .map(|n| format!("- B{n} {}\n", words(28, "w")))
            .collect::<String>();
        let rows = row_texts(&shaped(&text));
        assert_eq!(rows.len(), 4);
        assert!(rows[3].ends_with("w…"), "{:?}", rows[3]);
        // Four bullets of 25 words use 100; twenty remain, so the fifth is cut
        // to twenty words.
        let text = (1..=5)
            .map(|n| format!("- B{n} {}\n", words(24, "w")))
            .collect::<String>();
        let rows = row_texts(&shaped(&text));
        assert_eq!(rows.len(), 5);
        assert_eq!(cost(&rows[4]), 20 * WORD);
        assert!(rows[4].ends_with('…'));
    }

    #[test]
    fn the_tldr_is_cut_at_thirty_five_words_and_marked() {
        let view = shaped(&format!("TL;DR: {}\n- b", words(50, "word")));
        let tldr = view.tldr.unwrap();
        assert_eq!(cost(&tldr), 35 * WORD);
        assert!(tldr.ends_with("word…"));
        let view = shaped(&format!("TL;DR: {}\n- b", words(35, "word")));
        assert_eq!(view.tldr.unwrap(), words(35, "word"));
    }

    #[test]
    fn cjk_characters_count_as_half_a_word() {
        assert_eq!(cost("金曜日に"), 4);
        assert_eq!(cost("Done 金曜日"), 2 + 3);
        assert_eq!(cost("会議 資料 確認"), 6);
        let long = "架空会議資料確認予定担当返信".repeat(10);
        let view = shaped(&format!("TL;DR: {long}\n- {long}\n- {long}\n- {long}"));
        let tldr = view.tldr.clone().unwrap();
        assert_eq!(tldr.chars().filter(|c| is_cjk(*c)).count(), 70);
        assert!(tldr.ends_with('…'));
        let rows = row_texts(&view);
        // A bullet is cut at 60 characters; three of them leave 60 more.
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].chars().filter(|c| is_cjk(*c)).count(), 60);
    }

    #[test]
    fn nothing_is_cut_where_there_is_no_limit_to_hit() {
        let view = shaped(
            "TL;DR: Alice shipped it. Bob reviewed it! Carol? Dave.\n- Mr. Smith e.g. met Dr. Lee at 5 p.m. today.",
        );
        assert_eq!(
            view.tldr.as_deref(),
            Some("Alice shipped it. Bob reviewed it! Carol? Dave.")
        );
        assert_eq!(
            row_texts(&view),
            ["Mr. Smith e.g. met Dr. Lee at 5 p.m. today."]
        );
    }

    #[test]
    fn the_empty_state_shows_only_when_no_letter_or_number_is_left() {
        for answer in [
            "",
            "  \n\t\n",
            "\u{FEFF}\u{200B}\n",
            "TL;DR:",
            "- \n* \n",
            "---",
            "***",
            "🎉 !!",
        ] {
            let view = shaped(answer);
            assert!(view.empty_state.is_some(), "{answer:?}");
            assert_eq!(view.label, EMPTY_LABEL);
            assert!(view.rows.is_empty() && view.tldr.is_none());
        }
        for answer in ["- 7", "TL;DR: a", "---\n- Bob", "x"] {
            assert!(shaped(answer).empty_state.is_none(), "{answer:?}");
        }
    }

    #[test]
    fn a_runaway_answer_draws_at_most_five_lines() {
        let text = (0..40).map(|n| format!("- line {n}\n")).collect::<String>();
        let view = render_summary(&summary(&text));
        assert_eq!(view.rows.len(), MAX_BULLETS);
        assert!(row_texts(&view)[4].ends_with('…'));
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

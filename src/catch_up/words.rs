//! The words the Catch me up panel says about a summary's window: what the
//! Send step names, how a cut is described, how dates read. Kept apart from
//! the panel's drawing so every sentence is tested on its own.

use chrono::{Datelike, Local, TimeZone};

use super::controller::SummaryDetails;
use super::window::{Bounds, Window};

/// Said when the read point has nothing after it.
pub const NOTHING_NEW: &str = "Nothing new since your last read.";
/// Said when a time window holds no messages that could be summarized.
pub const NO_MESSAGES_IN_WINDOW: &str = "No messages in this window.";

/// "1,230".
pub fn thousands(value: usize) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// "1 message", "2 messages", "1,230 messages".
pub fn plural(count: usize, one: &str, many: &str) -> String {
    format!(
        "{} {}",
        thousands(count),
        if count == 1 { one } else { many }
    )
}

/// The clock now, in milliseconds since the epoch, for deciding whether a
/// date is in the current year.
pub fn current_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// A moment in the person's local time: "Dec 5, 4:10 PM", with the year
/// ("Jun 10, 2025, 4:10 PM") when it is not the year of `now_ms`.
pub fn moment_words(ms: i64, now_ms: i64) -> String {
    let Some(time) = Local.timestamp_millis_opt(ms).earliest() else {
        return String::new();
    };
    let this_year = Local
        .timestamp_millis_opt(now_ms)
        .earliest()
        .map(|now| now.year());
    if this_year == Some(time.year()) {
        time.format("%b %-d, %-I:%M %p").to_string()
    } else {
        time.format("%b %-d, %Y, %-I:%M %p").to_string()
    }
}

/// How a window is named in a sentence: "from the last hour", "since last
/// night", "in the last 24 hours", "since your last read", or "from Dec 5,
/// 4:10 PM to Dec 6, 9:00 AM".
pub fn window_words(window: &Window, bounds: &Bounds, now_ms: i64) -> String {
    match window {
        Window::SinceLastRead => "since your last read".to_string(),
        Window::LastHour => "from the last hour".to_string(),
        Window::SinceLastNight => "since last night".to_string(),
        Window::Last24Hours => "in the last 24 hours".to_string(),
        Window::WholeConversation => "in the whole conversation".to_string(),
        Window::Custom { start_ms, end_ms } => format!(
            "from {} to {}",
            moment_words(bounds.since_ms.unwrap_or(*start_ms), now_ms),
            moment_words(bounds.until_ms.unwrap_or(*end_ms), now_ms)
        ),
    }
}

fn about(details: &SummaryDetails) -> &'static str {
    if details.approximate { "about " } else { "" }
}

/// The pane header's second line: "42 messages since your last read".
pub fn subtitle_words(details: &SummaryDetails) -> String {
    format!(
        "{}{} {}",
        about(details),
        plural(details.covered, "message", "messages"),
        window_words(&details.window, &details.bounds, current_ms())
    )
}

/// The Send step: "Send 42 messages from 5 people (from the last hour) to
/// Claude, through Claude Code on this computer, under your own Claude
/// account, its terms and its privacy settings? Only you see the summary."
pub fn confirm_words(details: &SummaryDetails, service_name: &str) -> String {
    format!(
        "Send {}{} from {} ({}) to {}, through {service_name} on this computer, under your own {} account, its terms and its privacy settings? Only you see the summary.",
        about(details),
        plural(details.covered, "message", "messages"),
        plural(details.people, "person", "people"),
        window_words(&details.window, &details.bounds, current_ms()),
        super::service::ASSISTANT_NAME,
        super::service::ASSISTANT_NAME,
    )
}

/// What a cut summary covers, only when it was cut. From the read point:
/// "Covers the latest 1,000 of about 1,230 messages." In a time window, which
/// is not read to its start once full: "Covers the latest 1,000 messages in
/// this window; older ones were left out." Always the number actually sent.
pub fn cap_words(details: &SummaryDetails) -> Option<String> {
    if details.window.is_whole_conversation() {
        // The latest 1,000 messages of the conversation, whenever written:
        // more than that, and the older ones are left out.
        (details.older_left_out
            || details.count > details.covered
            || details.total_about > details.covered)
            .then(|| {
                format!(
                    "Covers the latest {} messages of this conversation; older ones were left out.",
                    thousands(details.covered)
                )
            })
    } else if details.window.is_time_window() {
        (details.older_left_out || details.count > details.covered).then(|| {
            format!(
                "Covers the latest {} messages in this window; older ones were left out.",
                thousands(details.covered)
            )
        })
    } else {
        (details.total_about > details.covered).then(|| {
            format!(
                "Covers the latest {} of about {} messages.",
                thousands(details.covered),
                thousands(details.total_about)
            )
        })
    }
}

/// The times a kept summary actually covered, as the panel's caption: "Covers
/// Dec 6, 3:00 PM to Dec 7, 3:00 PM." From the oldest to the newest message
/// sent, in any window (not the window's own start and end).
pub fn covered_times_words(details: &SummaryDetails) -> Option<String> {
    let now = current_ms();
    let (from, to) = (details.first_ms?, details.last_ms?);
    Some(format!(
        "Covers {} to {}.",
        moment_words(from, now),
        moment_words(to, now)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catch_up::window::SystemZone;

    fn details(window: Window, covered: usize, count: usize, total: usize) -> SummaryDetails {
        SummaryDetails {
            count,
            people: 5,
            covered,
            total_about: total,
            approximate: false,
            newest_message: Some(1017),
            window,
            bounds: crate::catch_up::window::resolve(window, 1_796_569_200_000, &SystemZone)
                .unwrap(),
            older_left_out: false,
            first_ms: None,
            last_ms: None,
            addressed_to_you: false,
        }
    }

    #[test]
    fn numbers_are_grouped_and_counted() {
        assert_eq!(thousands(7), "7");
        assert_eq!(thousands(1230), "1,230");
        assert_eq!(thousands(1_234_567), "1,234,567");
        assert_eq!(plural(1, "message", "messages"), "1 message");
        assert_eq!(plural(1230, "message", "messages"), "1,230 messages");
    }

    #[test]
    fn the_send_step_names_the_window_and_what_leaves() {
        assert_eq!(
            confirm_words(&details(Window::SinceLastRead, 42, 42, 42), "Claude Code"),
            "Send 42 messages from 5 people (since your last read) to Claude, through Claude Code on this computer, under your own Claude account, its terms and its privacy settings? Only you see the summary."
        );
        let mut one = details(Window::LastHour, 1, 1, 1);
        one.people = 1;
        one.approximate = true;
        assert_eq!(
            confirm_words(&one, "Claude Code"),
            "Send about 1 message from 1 person (from the last hour) to Claude, through Claude Code on this computer, under your own Claude account, its terms and its privacy settings? Only you see the summary."
        );
    }

    #[test]
    fn the_cap_line_is_said_only_when_cut_and_names_the_real_count() {
        assert_eq!(cap_words(&details(Window::SinceLastRead, 42, 42, 42)), None);
        assert_eq!(
            cap_words(&details(Window::SinceLastRead, 1000, 1000, 1230)).as_deref(),
            Some("Covers the latest 1,000 of about 1,230 messages.")
        );
        assert_eq!(cap_words(&details(Window::LastHour, 42, 42, 42)), None);
        assert_eq!(
            cap_words(&details(Window::LastHour, 1000, 1200, 1200)).as_deref(),
            Some("Covers the latest 1,000 messages in this window; older ones were left out.")
        );
        let mut left_out = details(Window::Last24Hours, 120, 120, 120);
        left_out.older_left_out = true;
        assert_eq!(
            cap_words(&left_out).as_deref(),
            Some("Covers the latest 120 messages in this window; older ones were left out.")
        );
    }

    #[test]
    fn the_subtitle_counts_and_names_the_window() {
        assert_eq!(
            subtitle_words(&details(Window::Last24Hours, 42, 42, 42)),
            "42 messages in the last 24 hours"
        );
        let mut approximate = details(Window::SinceLastRead, 3, 3, 3);
        approximate.approximate = true;
        assert_eq!(
            subtitle_words(&approximate),
            "about 3 messages since your last read"
        );
    }

    #[test]
    fn the_caption_names_the_times_actually_covered() {
        let at = |hour: u32| {
            Local
                .with_ymd_and_hms(2026, 12, 6, hour, 0, 0)
                .earliest()
                .unwrap()
                .timestamp_millis()
        };
        let mut shown = details(Window::Last24Hours, 3, 3, 3);
        assert_eq!(covered_times_words(&shown), None);
        shown.first_ms = Some(at(9));
        shown.last_ms = Some(at(11));
        let year = current_ms();
        let expected = format!(
            "Covers {} to {}.",
            moment_words(at(9), year),
            moment_words(at(11), year)
        );
        assert_eq!(covered_times_words(&shown), Some(expected));
    }

    #[test]
    fn the_year_is_named_only_when_it_is_not_this_year() {
        let at = |year: i32, month: u32, day: u32| {
            Local
                .with_ymd_and_hms(year, month, day, 16, 10, 0)
                .earliest()
                .unwrap()
                .timestamp_millis()
        };
        let now = at(2026, 12, 7);
        assert_eq!(moment_words(at(2026, 12, 5), now), "Dec 5, 4:10 PM");
        assert_eq!(moment_words(at(2025, 6, 10), now), "Jun 10, 2025, 4:10 PM");
    }

    #[test]
    fn the_panel_never_says_you_last_read() {
        let old = ["you", " last read"].concat();
        for words in [NOTHING_NEW, NO_MESSAGES_IN_WINDOW] {
            assert!(!words.to_lowercase().contains(&old), "{words}");
        }
        assert_eq!(NOTHING_NEW, "Nothing new since your last read.");
    }
}

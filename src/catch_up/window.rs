//! The time window a summary covers, and the arithmetic that turns a choice
//! ("Last hour", "Since last night", a custom range) into the start and end of
//! the messages read. Nothing here reads the clock or the time zone: both are
//! passed in, so every case, clock changes included, is tested exactly.

use chrono::{Duration, LocalResult, NaiveDate, NaiveDateTime, NaiveTime};

const HOUR_MS: i64 = 60 * 60 * 1000;

/// The hour "last night" starts, local time.
const LAST_NIGHT_HOUR: u32 = 18;

/// Which messages a summary covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Window {
    /// From the read point remembered when the person arrived, up to the
    /// newest message when the messages are gathered.
    SinceLastRead,
    LastHour,
    /// From 6 PM on the previous calendar day, local time.
    SinceLastNight,
    Last24Hours,
    /// The latest 1,000 messages of the conversation, whenever they were
    /// written (M8: for questions about the whole conversation).
    WholeConversation,
    /// A start and an end chosen by the person, in milliseconds since the epoch.
    Custom {
        start_ms: i64,
        end_ms: i64,
    },
}

impl Window {
    /// The fixed choices, in menu order ("Custom range…" follows them).
    pub const FIXED: [Window; 5] = [
        Window::SinceLastRead,
        Window::LastHour,
        Window::SinceLastNight,
        Window::Last24Hours,
        Window::WholeConversation,
    ];

    /// The fixed choices the window menu offers, in order: the whole
    /// conversation only while "Ask questions about messages" is on.
    pub fn menu_windows(questions_on: bool) -> Vec<Window> {
        Window::FIXED
            .iter()
            .copied()
            .filter(|window| questions_on || !window.is_whole_conversation())
            .collect()
    }

    /// The menu's words for this choice.
    pub fn label(&self) -> &'static str {
        match self {
            Window::SinceLastRead => "Since your last read",
            Window::LastHour => "Last hour",
            Window::SinceLastNight => "Since last night",
            Window::Last24Hours => "Last 24 hours",
            Window::WholeConversation => "Whole conversation",
            Window::Custom { .. } => "Custom range…",
        }
    }

    /// A window bounded by times. The whole conversation has none (it reads
    /// the newest messages up to the cap), like a read from the read point.
    pub fn is_time_window(&self) -> bool {
        !matches!(self, Window::SinceLastRead | Window::WholeConversation)
    }

    /// The whole conversation always asks first, with its count, whatever
    /// "Don't ask again" says.
    pub fn is_whole_conversation(&self) -> bool {
        matches!(self, Window::WholeConversation)
    }
}

/// The start and end of a time window, in milliseconds since the epoch: a
/// message is in the window when `since_ms <= time < until_ms`. A read point
/// window has neither; the read point bounds it instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub since_ms: Option<i64>,
    pub until_ms: Option<i64>,
}

impl Bounds {
    pub fn contains(&self, time_ms: i64) -> bool {
        self.since_ms.is_none_or(|since| time_ms >= since)
            && self.until_ms.is_none_or(|until| time_ms < until)
    }
}

/// Why a window cannot be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowError {
    /// A custom end at or before its start.
    EndNotAfterStart,
    /// A custom start that has not happened yet: nothing can be in it.
    StartInFuture,
}

impl WindowError {
    pub fn words(&self) -> &'static str {
        match self {
            WindowError::EndNotAfterStart => "The end must be after the start.",
            WindowError::StartInFuture => "No messages in this window.",
        }
    }
}

/// The local time zone, as far as windows need it. The app passes the
/// computer's own zone; tests pass zones with clock changes.
pub trait LocalZone {
    /// The moment a local date and time names: none where the clocks skip
    /// it, two where they repeat it.
    fn moment(&self, local: NaiveDateTime) -> LocalResult<i64>;
    /// The local calendar date at a moment.
    fn date_at(&self, ms: i64) -> NaiveDate;
}

/// The computer's own time zone.
pub struct SystemZone;

impl LocalZone for SystemZone {
    fn moment(&self, local: NaiveDateTime) -> LocalResult<i64> {
        use chrono::TimeZone;
        chrono::Local
            .from_local_datetime(&local)
            .map(|time| time.timestamp_millis())
    }

    fn date_at(&self, ms: i64) -> NaiveDate {
        use chrono::TimeZone;
        match chrono::Local.timestamp_millis_opt(ms) {
            LocalResult::Single(time) | LocalResult::Ambiguous(time, _) => time.date_naive(),
            LocalResult::None => chrono::Local::now().date_naive(),
        }
    }
}

/// The moment a local date and time names. Where the clocks skip it, the
/// first moment after the skip; where they repeat it, the earlier one. Never
/// "no moment": a window must always have a start.
pub fn local_moment(zone: &dyn LocalZone, date: NaiveDate, time: NaiveTime) -> i64 {
    let local = date.and_time(time);
    match zone.moment(local) {
        LocalResult::Single(ms) => ms,
        LocalResult::Ambiguous(earlier, later) => earlier.min(later),
        LocalResult::None => {
            // Clock changes skip at most a few hours; take the first local
            // minute that exists after the named one.
            (1..=4 * 60)
                .find_map(
                    |minutes| match zone.moment(local + Duration::minutes(minutes)) {
                        LocalResult::Single(ms) => Some(ms),
                        LocalResult::Ambiguous(earlier, later) => Some(earlier.min(later)),
                        LocalResult::None => None,
                    },
                )
                // A zone with no valid minute for hours: fall back to the
                // same wall time read as UTC, which is at most hours off.
                .unwrap_or_else(|| local.and_utc().timestamp_millis())
        }
    }
}

/// The start and end of a window chosen at `now_ms`. A time window ends at
/// the moment it is chosen (or at a custom end, if earlier), so messages that
/// arrive while it is summarized are not in it.
pub fn resolve(window: Window, now_ms: i64, zone: &dyn LocalZone) -> Result<Bounds, WindowError> {
    let span = |since_ms: i64| Bounds {
        since_ms: Some(since_ms),
        until_ms: Some(now_ms),
    };
    match window {
        Window::SinceLastRead | Window::WholeConversation => Ok(Bounds {
            since_ms: None,
            until_ms: None,
        }),
        Window::LastHour => Ok(span(now_ms - HOUR_MS)),
        // Elapsed time, so a clock change neither stretches nor shrinks it.
        Window::Last24Hours => Ok(span(now_ms - 24 * HOUR_MS)),
        Window::SinceLastNight => {
            let yesterday = zone.date_at(now_ms) - Duration::days(1);
            let six_pm = NaiveTime::from_hms_opt(LAST_NIGHT_HOUR, 0, 0).expect("18:00 is a time");
            Ok(span(local_moment(zone, yesterday, six_pm)))
        }
        Window::Custom { start_ms, end_ms } => {
            // An end that is not after the start is said first: it is wrong
            // however the start compares with now.
            if end_ms <= start_ms {
                return Err(WindowError::EndNotAfterStart);
            }
            if start_ms >= now_ms {
                return Err(WindowError::StartInFuture);
            }
            Ok(Bounds {
                since_ms: Some(start_ms),
                until_ms: Some(end_ms.min(now_ms)),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN_MS: i64 = 60 * 1000;

    /// A zone at a fixed offset from UTC, with optional clock changes: each
    /// change moves the offset at a UTC moment.
    struct TestZone {
        /// (UTC moment the offset starts, offset in minutes east of UTC),
        /// in time order; the first applies from the beginning.
        offsets: Vec<(i64, i64)>,
    }

    impl TestZone {
        fn fixed(minutes: i64) -> Self {
            Self {
                offsets: vec![(i64::MIN, minutes)],
            }
        }

        fn offset_at(&self, ms: i64) -> i64 {
            self.offsets
                .iter()
                .rev()
                .find(|(from, _)| ms >= *from)
                .map(|(_, offset)| *offset)
                .unwrap_or(self.offsets[0].1)
        }
    }

    impl LocalZone for TestZone {
        fn moment(&self, local: NaiveDateTime) -> LocalResult<i64> {
            let wall = local.and_utc().timestamp_millis();
            let mut found: Vec<i64> = self
                .offsets
                .iter()
                .map(|(_, offset)| wall - offset * MIN_MS)
                .filter(|ms| self.offset_at(*ms) * MIN_MS == wall - ms)
                .collect();
            found.sort();
            found.dedup();
            match found.as_slice() {
                [] => LocalResult::None,
                [one] => LocalResult::Single(*one),
                [first, .., last] => LocalResult::Ambiguous(*first, *last),
            }
        }

        fn date_at(&self, ms: i64) -> NaiveDate {
            let wall = ms + self.offset_at(ms) * MIN_MS;
            chrono::DateTime::from_timestamp_millis(wall)
                .expect("in range")
                .date_naive()
        }
    }

    fn utc_ms(text: &str) -> i64 {
        NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M")
            .expect("a test time")
            .and_utc()
            .timestamp_millis()
    }

    /// US Eastern in 2026: UTC−5, UTC−4 from 8 March 07:00 UTC, UTC−5 again
    /// from 1 November 06:00 UTC.
    fn eastern() -> TestZone {
        TestZone {
            offsets: vec![
                (i64::MIN, -300),
                (utc_ms("2026-03-08 07:00"), -240),
                (utc_ms("2026-11-01 06:00"), -300),
            ],
        }
    }

    /// A zone whose clocks jump from 18:00 to 19:00 on 10 March 2026 (UTC+2
    /// to UTC+3 at 16:00 UTC), and back from 19:00 to 18:00 on 20 March
    /// (UTC+3 to UTC+2 at 16:00 UTC), so 18:00 is skipped once and repeated once.
    fn six_pm_changes() -> TestZone {
        TestZone {
            offsets: vec![
                (i64::MIN, 120),
                (utc_ms("2026-03-10 16:00"), 180),
                (utc_ms("2026-03-20 16:00"), 120),
            ],
        }
    }

    #[test]
    fn last_hour_and_last_24_hours_are_elapsed_time_ending_now() {
        let now = utc_ms("2026-12-07 15:30");
        let zone = TestZone::fixed(-480);
        assert_eq!(
            resolve(Window::LastHour, now, &zone),
            Ok(Bounds {
                since_ms: Some(now - HOUR_MS),
                until_ms: Some(now)
            })
        );
        assert_eq!(
            resolve(Window::Last24Hours, now, &zone),
            Ok(Bounds {
                since_ms: Some(now - 24 * HOUR_MS),
                until_ms: Some(now)
            })
        );
    }

    #[test]
    fn last_24_hours_across_a_clock_change_is_still_24_hours() {
        // 8 March 2026, 12:00 Eastern daylight time: the clocks went forward
        // overnight, so the wall clock shows only 23 hours back to 13:00
        // yesterday; the window is still 24 elapsed hours.
        let now = utc_ms("2026-03-08 16:00");
        let bounds = resolve(Window::Last24Hours, now, &eastern()).unwrap();
        assert_eq!(
            bounds.until_ms.unwrap() - bounds.since_ms.unwrap(),
            24 * HOUR_MS
        );
    }

    #[test]
    fn since_last_night_starts_at_six_pm_yesterday_local_time() {
        // 7 December 2026, 9:00 Pacific (UTC−8): last night began 6 December,
        // 18:00 Pacific, which is 7 December 02:00 UTC.
        let zone = TestZone::fixed(-480);
        let now = utc_ms("2026-12-07 17:00");
        assert_eq!(
            resolve(Window::SinceLastNight, now, &zone),
            Ok(Bounds {
                since_ms: Some(utc_ms("2026-12-07 02:00")),
                until_ms: Some(now)
            })
        );
    }

    #[test]
    fn since_last_night_after_six_pm_is_still_yesterday_evening() {
        // 7 December, 23:00 Pacific: "last night" is the 6th's evening, by
        // the owner's definition (from 6 PM yesterday), not this evening.
        let zone = TestZone::fixed(-480);
        let now = utc_ms("2026-12-08 07:00");
        let bounds = resolve(Window::SinceLastNight, now, &zone).unwrap();
        assert_eq!(bounds.since_ms, Some(utc_ms("2026-12-07 02:00")));
    }

    #[test]
    fn since_last_night_uses_the_local_date_not_the_utc_date() {
        // 8 December 01:00 UTC is still 7 December, 17:00 in Pacific time, so
        // yesterday is the 6th there even though UTC says the 8th.
        let zone = TestZone::fixed(-480);
        let now = utc_ms("2026-12-08 01:00");
        let bounds = resolve(Window::SinceLastNight, now, &zone).unwrap();
        assert_eq!(bounds.since_ms, Some(utc_ms("2026-12-07 02:00")));
        // And east of UTC: 7 December 23:30 UTC is already the 8th in Tokyo.
        let tokyo = TestZone::fixed(540);
        let now = utc_ms("2026-12-07 23:30");
        let bounds = resolve(Window::SinceLastNight, now, &tokyo).unwrap();
        assert_eq!(bounds.since_ms, Some(utc_ms("2026-12-07 09:00")));
    }

    #[test]
    fn since_last_night_across_a_us_clock_change() {
        // 8 March 2026, 10:00 Eastern daylight time (14:00 UTC): yesterday's
        // 18:00 was still standard time (UTC−5), so 23:00 UTC on the 7th.
        let now = utc_ms("2026-03-08 14:00");
        let bounds = resolve(Window::SinceLastNight, now, &eastern()).unwrap();
        assert_eq!(bounds.since_ms, Some(utc_ms("2026-03-07 23:00")));
        // 2 November 2026, 10:00 Eastern standard time: yesterday's 18:00 was
        // already standard time again, 23:00 UTC.
        let now = utc_ms("2026-11-02 15:00");
        let bounds = resolve(Window::SinceLastNight, now, &eastern()).unwrap();
        assert_eq!(bounds.since_ms, Some(utc_ms("2026-11-01 23:00")));
    }

    #[test]
    fn a_skipped_six_pm_starts_at_the_first_minute_after_the_skip() {
        // On 10 March the clocks jump from 18:00 to 19:00; on the 11th, "last
        // night" starts at 19:00 local (UTC+3), which is 16:00 UTC.
        let now = utc_ms("2026-03-11 06:00");
        let bounds = resolve(Window::SinceLastNight, now, &six_pm_changes()).unwrap();
        assert_eq!(bounds.since_ms, Some(utc_ms("2026-03-10 16:00")));
    }

    #[test]
    fn a_repeated_six_pm_takes_the_earlier_one() {
        // On 20 March 18:00 to 19:00 happens twice; the earlier 18:00 is
        // UTC+3, 15:00 UTC, so the window is the longer of the two.
        let now = utc_ms("2026-03-21 06:00");
        let bounds = resolve(Window::SinceLastNight, now, &six_pm_changes()).unwrap();
        assert_eq!(bounds.since_ms, Some(utc_ms("2026-03-20 15:00")));
    }

    #[test]
    fn a_custom_end_before_or_at_its_start_is_refused() {
        let zone = TestZone::fixed(0);
        let now = utc_ms("2026-12-07 12:00");
        let start = utc_ms("2026-12-06 09:00");
        for end in [start - MIN_MS, start] {
            assert_eq!(
                resolve(
                    Window::Custom {
                        start_ms: start,
                        end_ms: end
                    },
                    now,
                    &zone
                ),
                Err(WindowError::EndNotAfterStart)
            );
        }
        assert_eq!(
            WindowError::EndNotAfterStart.words(),
            "The end must be after the start."
        );
    }

    #[test]
    fn a_custom_end_in_the_future_is_taken_as_now() {
        let zone = TestZone::fixed(0);
        let now = utc_ms("2026-12-07 12:00");
        let start = utc_ms("2026-12-07 08:00");
        let end = utc_ms("2026-12-08 08:00");
        assert_eq!(
            resolve(
                Window::Custom {
                    start_ms: start,
                    end_ms: end
                },
                now,
                &zone
            ),
            Ok(Bounds {
                since_ms: Some(start),
                until_ms: Some(now)
            })
        );
    }

    #[test]
    fn a_custom_start_in_the_future_has_no_messages() {
        let zone = TestZone::fixed(0);
        let now = utc_ms("2026-12-07 12:00");
        let start = utc_ms("2026-12-07 13:00");
        assert_eq!(
            resolve(
                Window::Custom {
                    start_ms: start,
                    end_ms: start + HOUR_MS
                },
                now,
                &zone
            ),
            Err(WindowError::StartInFuture)
        );
        assert_eq!(
            WindowError::StartInFuture.words(),
            "No messages in this window."
        );
    }

    #[test]
    fn an_end_not_after_the_start_is_said_even_when_the_start_is_in_the_future() {
        let zone = TestZone::fixed(0);
        let now = utc_ms("2026-12-07 12:00");
        let start = utc_ms("2026-12-07 13:00");
        assert_eq!(
            resolve(
                Window::Custom {
                    start_ms: start,
                    end_ms: start - HOUR_MS
                },
                now,
                &zone
            ),
            Err(WindowError::EndNotAfterStart)
        );
    }

    #[test]
    fn a_custom_range_in_the_past_is_kept_as_chosen() {
        let zone = TestZone::fixed(0);
        let now = utc_ms("2026-12-07 12:00");
        let (start, end) = (utc_ms("2026-12-05 16:10"), utc_ms("2026-12-06 09:00"));
        assert_eq!(
            resolve(
                Window::Custom {
                    start_ms: start,
                    end_ms: end
                },
                now,
                &zone
            ),
            Ok(Bounds {
                since_ms: Some(start),
                until_ms: Some(end)
            })
        );
    }

    #[test]
    fn the_read_point_window_has_no_time_bounds() {
        let bounds = resolve(Window::SinceLastRead, 0, &TestZone::fixed(0)).unwrap();
        assert_eq!(
            bounds,
            Bounds {
                since_ms: None,
                until_ms: None
            }
        );
        assert!(bounds.contains(i64::MIN) && bounds.contains(i64::MAX));
    }

    #[test]
    fn a_window_holds_its_start_and_not_its_end() {
        let bounds = Bounds {
            since_ms: Some(100),
            until_ms: Some(200),
        };
        assert!(!bounds.contains(99));
        assert!(bounds.contains(100));
        assert!(bounds.contains(199));
        assert!(!bounds.contains(200));
    }

    #[test]
    fn the_menu_reads_in_the_owners_words() {
        let labels: Vec<&str> = Window::FIXED.iter().map(Window::label).collect();
        assert_eq!(
            labels,
            [
                "Since your last read",
                "Last hour",
                "Since last night",
                "Last 24 hours",
                "Whole conversation"
            ]
        );
        assert_eq!(
            Window::Custom {
                start_ms: 0,
                end_ms: 1
            }
            .label(),
            "Custom range…"
        );
    }

    #[test]
    fn the_system_zone_round_trips_a_local_time() {
        let zone = SystemZone;
        let date = NaiveDate::from_ymd_opt(2026, 7, 15).unwrap();
        let noon = NaiveTime::from_hms_opt(12, 0, 0).unwrap();
        let ms = local_moment(&zone, date, noon);
        assert_eq!(zone.date_at(ms), date);
    }
}

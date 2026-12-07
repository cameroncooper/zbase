//! The custom range's start and end, as a person types them: a date and a time
//! each. Turns the four typed texts into a window, or says in plain words which
//! one cannot be read, so the picker can show the refusal as the person types.

use chrono::{Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike};

use super::window::{Bounds, LocalZone, Window, WindowError, local_moment, resolve};

/// The four texts of the picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RangeFields {
    pub start_date: String,
    pub start_time: String,
    pub end_date: String,
    pub end_time: String,
}

/// Which typed text cannot be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    StartDate,
    StartTime,
    EndDate,
    EndTime,
}

/// Why the range cannot be used yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RangeError {
    /// One of the texts is not a date or a time.
    Unreadable(Field),
    /// The range itself is refused (the end is not after the start, or the
    /// start has not happened yet).
    Refused(WindowError),
}

impl RangeError {
    pub fn words(&self) -> &'static str {
        match self {
            RangeError::Unreadable(Field::StartDate) => "Enter the start date like 12/6/2026.",
            RangeError::Unreadable(Field::StartTime) => "Enter the start time like 3:30 PM.",
            RangeError::Unreadable(Field::EndDate) => "Enter the end date like 12/6/2026.",
            RangeError::Unreadable(Field::EndTime) => "Enter the end time like 3:30 PM.",
            RangeError::Refused(error) => error.words(),
        }
    }

    /// Whether Summarize stays off. A start that has not happened yet is
    /// allowed: the panel then says the window has no messages.
    pub fn blocks_summarize(&self) -> bool {
        !matches!(self, RangeError::Refused(WindowError::StartInFuture))
    }
}

/// "12/6/2026" or "2026-12-06".
pub fn parse_date(text: &str) -> Option<NaiveDate> {
    let text = text.trim();
    if let Some((year, rest)) = text.split_once('-') {
        let (month, day) = rest.split_once('-')?;
        return NaiveDate::from_ymd_opt(
            year.trim()
                .parse()
                .ok()
                .filter(|_| year.trim().len() == 4)?,
            month.trim().parse().ok()?,
            day.trim().parse().ok()?,
        );
    }
    let mut parts = text.split('/');
    let (month, day, year) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || year.trim().len() != 4 {
        return None;
    }
    NaiveDate::from_ymd_opt(
        year.trim().parse().ok()?,
        month.trim().parse().ok()?,
        day.trim().parse().ok()?,
    )
}

/// "3:30 PM", "3 pm" or "15:30".
pub fn parse_time(text: &str) -> Option<NaiveTime> {
    let lower = text.trim().to_lowercase().replace('.', "");
    let (digits, meridiem) = if let Some(rest) = lower.strip_suffix("am") {
        (rest.trim(), Some(false))
    } else if let Some(rest) = lower.strip_suffix("pm") {
        (rest.trim(), Some(true))
    } else {
        (lower.as_str(), None)
    };
    let (hour, minute) = match digits.split_once(':') {
        Some((hour, minute)) => (hour.trim(), minute.trim()),
        None if meridiem.is_some() => (digits, "0"),
        None => return None,
    };
    let hour: u32 = hour.parse().ok()?;
    let minute: u32 = minute.parse().ok().filter(|minute| *minute < 60)?;
    let hour = match meridiem {
        Some(pm) => {
            if !(1..=12).contains(&hour) {
                return None;
            }
            hour % 12 + if pm { 12 } else { 0 }
        }
        None => {
            if hour > 23 {
                return None;
            }
            hour
        }
    };
    NaiveTime::from_hms_opt(hour, minute, 0)
}

/// How the picker writes a date back: "12/6/2026".
pub fn date_text(date: NaiveDate) -> String {
    date.format("%-m/%-d/%Y").to_string()
}

/// How the picker writes a time back: "3:30 PM".
pub fn time_text(time: NaiveTime) -> String {
    time.format("%-I:%M %p").to_string()
}

/// The range the picker opens with: the last 24 hours, in local time.
pub fn default_fields(now_ms: i64) -> RangeFields {
    fields_for(now_ms - 24 * 60 * 60 * 1000, now_ms)
}

/// The four texts that name a start and an end, in local time and whole
/// minutes (the seconds are not typed).
pub fn fields_for(start_ms: i64, end_ms: i64) -> RangeFields {
    let local = |ms: i64| -> NaiveDateTime {
        Local
            .timestamp_millis_opt(ms)
            .earliest()
            .map(|time| time.naive_local())
            .unwrap_or_default()
    };
    let trim = |time: NaiveDateTime| time.with_second(0).unwrap_or(time);
    let (start, end) = (trim(local(start_ms)), trim(local(end_ms)));
    RangeFields {
        start_date: date_text(start.date()),
        start_time: time_text(start.time()),
        end_date: date_text(end.date()),
        end_time: time_text(end.time()),
    }
}

/// One step up or down in a field: a day for a date, a minute for a time.
/// Text that cannot be read is left as it is.
pub fn step_field(field: Field, text: &str, up: bool) -> String {
    let sign = if up { 1 } else { -1 };
    match field {
        Field::StartDate | Field::EndDate => parse_date(text)
            .and_then(|date| date.checked_add_signed(chrono::Duration::days(sign)))
            .map(date_text),
        Field::StartTime | Field::EndTime => parse_time(text).map(|time| {
            let (stepped, _) = time.overflowing_add_signed(chrono::Duration::minutes(sign));
            time_text(stepped)
        }),
    }
    .unwrap_or_else(|| text.to_string())
}

/// One step up or down in a field of the range. A time steps a minute and,
/// when that crosses midnight (Up on 11:59 PM, Down on 12:00 AM), the date
/// beside it steps a day with it, so the moment keeps moving the same way.
/// Text that cannot be read is left as it is.
pub fn step_range(fields: &RangeFields, field: Field, up: bool) -> RangeFields {
    let mut stepped = fields.clone();
    let text = match field {
        Field::StartDate => &mut stepped.start_date,
        Field::StartTime => &mut stepped.start_time,
        Field::EndDate => &mut stepped.end_date,
        Field::EndTime => &mut stepped.end_time,
    };
    *text = step_field(field, text, up);
    let (before, date_slot, date_field) = match field {
        Field::StartTime => (
            &fields.start_time,
            &mut stepped.start_date,
            Field::StartDate,
        ),
        Field::EndTime => (&fields.end_time, &mut stepped.end_date, Field::EndDate),
        Field::StartDate | Field::EndDate => return stepped,
    };
    let sign = if up { 1 } else { -1 };
    if let Some(time) = parse_time(before) {
        let (_, crossed) = time.overflowing_add_signed(chrono::Duration::minutes(sign));
        if crossed != 0 {
            *date_slot = step_field(date_field, date_slot, up);
        }
    }
    stepped
}

/// What Summarize on the custom range does with the typed texts at `now_ms`:
/// start that window, or refuse the range with the reason to show. A start
/// that has not happened yet is not refused: the panel says it has no
/// messages.
pub fn apply_range(
    fields: &RangeFields,
    now_ms: i64,
    zone: &dyn LocalZone,
) -> Result<Window, RangeError> {
    match parse_range(fields, now_ms, zone) {
        Ok((window, _)) => Ok(window),
        Err(error) if !error.blocks_summarize() => typed_window(fields, zone),
        Err(error) => Err(error),
    }
}

/// The custom window the typed texts name, before it is checked against the
/// clock, or which text cannot be read.
pub fn typed_window(fields: &RangeFields, zone: &dyn LocalZone) -> Result<Window, RangeError> {
    let start_date =
        parse_date(&fields.start_date).ok_or(RangeError::Unreadable(Field::StartDate))?;
    let start_time =
        parse_time(&fields.start_time).ok_or(RangeError::Unreadable(Field::StartTime))?;
    let end_date = parse_date(&fields.end_date).ok_or(RangeError::Unreadable(Field::EndDate))?;
    let end_time = parse_time(&fields.end_time).ok_or(RangeError::Unreadable(Field::EndTime))?;
    Ok(Window::Custom {
        start_ms: local_moment(zone, start_date, start_time),
        end_ms: local_moment(zone, end_date, end_time),
    })
}

/// The window the typed texts name, worked out at `now_ms`, or why not.
pub fn parse_range(
    fields: &RangeFields,
    now_ms: i64,
    zone: &dyn LocalZone,
) -> Result<(Window, Bounds), RangeError> {
    let mut window = typed_window(fields, zone)?;
    // The end is typed to the minute: an end in the current minute means
    // now, seconds included, so the newest messages are not cut off.
    if let Window::Custom { start_ms, end_ms } = &mut window
        && *end_ms > *start_ms
        && *end_ms <= now_ms
        && now_ms < *end_ms + 60_000
    {
        *end_ms = now_ms;
    }
    resolve(window, now_ms, zone)
        .map(|bounds| (window, bounds))
        .map_err(RangeError::Refused)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catch_up::window::SystemZone;
    use chrono::Timelike;

    fn fields(a: &str, b: &str, c: &str, d: &str) -> RangeFields {
        RangeFields {
            start_date: a.into(),
            start_time: b.into(),
            end_date: c.into(),
            end_time: d.into(),
        }
    }

    fn at(year: i32, month: u32, day: u32, hour: u32) -> i64 {
        Local
            .with_ymd_and_hms(year, month, day, hour, 0, 0)
            .earliest()
            .unwrap()
            .timestamp_millis()
    }

    #[test]
    fn dates_are_read_as_typed() {
        let date = NaiveDate::from_ymd_opt(2026, 12, 6).unwrap();
        assert_eq!(parse_date("12/6/2026"), Some(date));
        assert_eq!(parse_date(" 12/06/2026 "), Some(date));
        assert_eq!(parse_date("2026-12-06"), Some(date));
        for bad in [
            "",
            "12/6",
            "12/6/26",
            "13/1/2026",
            "2/30/2026",
            "yesterday",
            "1/2/3/2026",
        ] {
            assert_eq!(parse_date(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn times_are_read_as_typed() {
        let at = |hour, minute| NaiveTime::from_hms_opt(hour, minute, 0);
        assert_eq!(parse_time("3:30 PM"), at(15, 30));
        assert_eq!(parse_time("3:30pm"), at(15, 30));
        assert_eq!(parse_time("3 pm"), at(15, 0));
        assert_eq!(parse_time("12:00 AM"), at(0, 0));
        assert_eq!(parse_time("12:15 PM"), at(12, 15));
        assert_eq!(parse_time("15:30"), at(15, 30));
        assert_eq!(parse_time("0:05"), at(0, 5));
        for bad in ["", "3", "13:00 PM", "0:30 AM", "3:61 PM", "24:00", "noon"] {
            assert_eq!(parse_time(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_picker_opens_on_the_last_24_hours() {
        let now = at(2026, 12, 7, 15);
        let defaults = default_fields(now);
        assert_eq!(
            defaults,
            fields("12/6/2026", "3:00 PM", "12/7/2026", "3:00 PM")
        );
        let (window, bounds) = parse_range(&defaults, now, &SystemZone).unwrap();
        assert_eq!(bounds.since_ms, Some(now - 24 * 60 * 60 * 1000));
        assert_eq!(bounds.until_ms, Some(now));
        assert!(matches!(window, Window::Custom { .. }));
    }

    #[test]
    fn an_end_in_the_current_minute_means_now_with_its_seconds() {
        let now = at(2026, 12, 7, 15) + 41_000;
        let typed = default_fields(now);
        let (window, bounds) = parse_range(&typed, now, &SystemZone).unwrap();
        assert_eq!(bounds.until_ms, Some(now));
        assert!(matches!(window, Window::Custom { end_ms, .. } if end_ms == now));
        // An end a minute or more ago stays as typed.
        let earlier = fields("12/7/2026", "1:00 PM", "12/7/2026", "2:00 PM");
        let (_, bounds) = parse_range(&earlier, now, &SystemZone).unwrap();
        assert_eq!(bounds.until_ms, Some(at(2026, 12, 7, 14)));
    }

    #[test]
    fn up_and_down_step_a_day_or_a_minute() {
        assert_eq!(step_field(Field::StartDate, "12/6/2026", true), "12/7/2026");
        assert_eq!(step_field(Field::EndDate, "12/1/2026", false), "11/30/2026");
        assert_eq!(step_field(Field::StartTime, "3:30 PM", true), "3:31 PM");
        assert_eq!(step_field(Field::EndTime, "12:00 AM", false), "11:59 PM");
        assert_eq!(step_field(Field::EndTime, "nonsense", true), "nonsense");
    }

    #[test]
    fn stepping_a_time_across_midnight_moves_the_date_too() {
        let typed = fields("12/6/2026", "11:59 PM", "12/7/2026", "12:00 AM");
        let up = step_range(&typed, Field::StartTime, true);
        assert_eq!(up, fields("12/7/2026", "12:00 AM", "12/7/2026", "12:00 AM"));
        let down = step_range(&typed, Field::EndTime, false);
        assert_eq!(
            down,
            fields("12/6/2026", "11:59 PM", "12/6/2026", "11:59 PM")
        );
        // Within the day, only the time moves; a date field only its date.
        let within = step_range(&typed, Field::StartTime, false);
        assert_eq!(within.start_date, "12/6/2026");
        assert_eq!(within.start_time, "11:58 PM");
        let day = step_range(&typed, Field::EndDate, true);
        assert_eq!(day.end_date, "12/8/2026");
        assert_eq!(day.end_time, "12:00 AM");
        // Text that cannot be read is left alone.
        let bad = fields("soon", "11:59 PM", "12/7/2026", "later");
        assert_eq!(step_range(&bad, Field::EndTime, true), bad);
        assert_eq!(step_range(&bad, Field::StartTime, true).start_date, "soon");
    }

    #[test]
    fn a_summarize_click_on_a_refused_range_says_why() {
        let now = at(2026, 12, 7, 15);
        // End before start, with the start also in the future: the end is
        // what is said.
        let typed = fields("12/8/2026", "9:00 AM", "12/8/2026", "8:00 AM");
        let error = apply_range(&typed, now, &SystemZone).unwrap_err();
        assert_eq!(error, RangeError::Refused(WindowError::EndNotAfterStart));
        assert_eq!(error.words(), "The end must be after the start.");
        let unreadable = fields("12/8/2026", "9:00 AM", "x", "8:00 AM");
        assert_eq!(
            apply_range(&unreadable, now, &SystemZone).unwrap_err(),
            RangeError::Unreadable(Field::EndDate)
        );
        // A start that has not happened yet still starts: the panel says
        // there are no messages.
        let future = fields("12/8/2026", "9:00 AM", "12/8/2026", "5:00 PM");
        assert!(matches!(
            apply_range(&future, now, &SystemZone),
            Ok(Window::Custom { .. })
        ));
    }

    /// Whenever a click is refused, the picker (which draws `parse_range`'s
    /// answer) shows the same refusal in words: never nothing.
    #[test]
    fn a_refused_click_always_has_its_words_on_screen() {
        let now = at(2026, 12, 7, 15);
        let cases = [
            fields("12/7/2026", "1:00 PM", "12/7/2026", "12:00 PM"),
            fields("12/8/2026", "9:00 AM", "12/8/2026", "8:00 AM"),
            fields("x", "9:00 AM", "12/7/2026", "10:00 AM"),
            fields("12/7/2026", "y", "12/7/2026", "10:00 AM"),
        ];
        for typed in cases {
            let clicked = apply_range(&typed, now, &SystemZone).unwrap_err();
            let drawn = parse_range(&typed, now, &SystemZone).unwrap_err();
            assert_eq!(clicked, drawn);
            assert!(!drawn.words().is_empty());
            // Summarize is off for exactly the refusals that block it.
            assert!(clicked.blocks_summarize());
        }
    }

    #[test]
    fn the_fields_of_a_range_read_back_to_it() {
        let (start, end) = (at(2026, 12, 6, 9), at(2026, 12, 6, 17));
        let typed = fields_for(start, end);
        assert_eq!(
            typed,
            fields("12/6/2026", "9:00 AM", "12/6/2026", "5:00 PM")
        );
    }

    #[test]
    fn each_unreadable_text_is_named() {
        let now = at(2026, 12, 7, 15);
        let ok = default_fields(now);
        let cases = [
            (
                RangeFields {
                    start_date: "x".into(),
                    ..ok.clone()
                },
                Field::StartDate,
            ),
            (
                RangeFields {
                    start_time: "x".into(),
                    ..ok.clone()
                },
                Field::StartTime,
            ),
            (
                RangeFields {
                    end_date: "x".into(),
                    ..ok.clone()
                },
                Field::EndDate,
            ),
            (
                RangeFields {
                    end_time: "x".into(),
                    ..ok.clone()
                },
                Field::EndTime,
            ),
        ];
        for (typed, field) in cases {
            let error = parse_range(&typed, now, &SystemZone).unwrap_err();
            assert_eq!(error, RangeError::Unreadable(field));
            assert!(error.blocks_summarize());
            assert!(error.words().ends_with('.'));
        }
    }

    #[test]
    fn an_end_not_after_the_start_is_refused_as_typed() {
        let now = at(2026, 12, 7, 15);
        for end in ["1:00 PM", "12:00 PM"] {
            let typed = fields("12/7/2026", "1:00 PM", "12/7/2026", end);
            let error = parse_range(&typed, now, &SystemZone).unwrap_err();
            assert_eq!(error, RangeError::Refused(WindowError::EndNotAfterStart));
            assert_eq!(error.words(), "The end must be after the start.");
            assert!(error.blocks_summarize());
        }
    }

    #[test]
    fn a_start_in_the_future_has_no_messages_and_is_not_blocked() {
        let now = at(2026, 12, 7, 15);
        let typed = fields("12/8/2026", "9:00 AM", "12/8/2026", "5:00 PM");
        let error = parse_range(&typed, now, &SystemZone).unwrap_err();
        assert_eq!(error, RangeError::Refused(WindowError::StartInFuture));
        assert_eq!(error.words(), "No messages in this window.");
        assert!(!error.blocks_summarize());
    }

    #[test]
    fn an_end_in_the_future_is_taken_as_now() {
        let now = at(2026, 12, 7, 15);
        let typed = fields("12/7/2026", "9:00 AM", "12/9/2026", "5:00 PM");
        let (_, bounds) = parse_range(&typed, now, &SystemZone).unwrap();
        assert_eq!(bounds.since_ms, Some(at(2026, 12, 7, 9)));
        assert_eq!(bounds.until_ms, Some(now));
    }

    #[test]
    fn times_are_written_back_the_way_they_are_read() {
        let time = NaiveTime::from_hms_opt(15, 5, 0).unwrap();
        assert_eq!(time_text(time), "3:05 PM");
        assert_eq!(parse_time(&time_text(time)), Some(time));
        let date = NaiveDate::from_ymd_opt(2026, 1, 2).unwrap();
        assert_eq!(date_text(date), "1/2/2026");
        assert_eq!(parse_date(&date_text(date)), Some(date));
        assert_eq!(time.second(), 0);
    }
}

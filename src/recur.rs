//! When a task comes up. A task repeats on the calendar, by a recurrence
//! rule (RFC 5545's RRULE, which calendars use: "every second Wednesday",
//! "the last Friday of the month", "every year on 14 March"), or a number
//! of days after it was last done. Days only: a task has no time of day,
//! and a day starts at the person's rollover hour, as studying does.
//!
//! A missed day doesn't pile up: the task waits as one open task until it
//! is done or skipped with a reason, and then comes back on its next day
//! after today, so the calendar stays as it was set.
//!
//! The rules are read by the `rrule` crate. Every date is computed at noon
//! UTC, so no time zone or daylight saving change can move it to another
//! day.

use chrono::{Datelike, Duration, NaiveDate, NaiveTime, TimeZone, Weekday};
use rrule::{Frequency, NWeekday, RRule, RRuleSet, Unvalidated};

use crate::format;

/// How many dates a rule is asked for at most at once; also how far a
/// search for the next date goes.
const MANY: u16 = 500;
/// The longest rule accepted, in characters.
pub const MAX_RULE: usize = 300;
/// The longest gap for "days after it is done": about ten years.
pub const MAX_AFTER_DAYS: u32 = 3_660;

/// How a task repeats.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Repeat {
    /// On the calendar: an RRULE (without DTSTART), counted from the
    /// task's start day.
    Rule(String),
    /// This many days after it was last done (or skipped).
    AfterDone(u32),
}

/// A task's schedule: how it repeats, from which day.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schedule {
    pub repeat: Repeat,
    pub starts_on: NaiveDate,
}

/// A day's noon in UTC, the time every date is computed at.
fn noon(day: NaiveDate) -> chrono::DateTime<rrule::Tz> {
    rrule::Tz::UTC
        .from_utc_datetime(&day.and_time(NaiveTime::MIN + Duration::hours(12)))
}

/// A rule as stored: upper case, no "RRULE:" in front, no spaces.
fn tidy_rule(rule: &str) -> String {
    let rule: String = rule.chars().filter(|c| !c.is_whitespace()).collect();
    let rule = rule.to_ascii_uppercase();
    rule.strip_prefix("RRULE:").map_or_else(|| rule.clone(), str::to_string)
}

/// The parts of a rule that only clocks use; a task has days only.
fn clock_parts(rule: &RRule<Unvalidated>) -> bool {
    matches!(
        rule.get_freq(),
        Frequency::Hourly | Frequency::Minutely | Frequency::Secondly
    ) || !rule.get_by_hour().is_empty()
        || !rule.get_by_minute().is_empty()
        || !rule.get_by_second().is_empty()
}

impl Schedule {
    /// A schedule, checked: the rule must be one, about days, and come up
    /// at least once.
    ///
    /// # Errors
    ///
    /// The words for what is wrong, for the person who wrote it.
    pub fn new(repeat: Repeat, starts_on: NaiveDate) -> Result<Self, String> {
        let repeat = match repeat {
            Repeat::Rule(rule) => {
                let rule = tidy_rule(&rule);
                if rule.chars().count() > MAX_RULE {
                    return Err(format!(
                        "the rule is too long (at most {MAX_RULE} characters)"
                    ));
                }
                let parsed: RRule<Unvalidated> = rule.parse().map_err(|e| {
                    format!("that isn't a rule AiNKI can read ({e})")
                })?;
                if clock_parts(&parsed) {
                    return Err(
                        "a task repeats by days, not hours or minutes".into()
                    );
                }
                if parsed
                    .get_until()
                    .is_some_and(|u| u.date_naive() < starts_on)
                {
                    return Err("this schedule ends before it starts".into());
                }
                Repeat::Rule(rule)
            }
            Repeat::AfterDone(0) => return Err("wait at least one day".into()),
            Repeat::AfterDone(n) if n > MAX_AFTER_DAYS => {
                return Err(format!("wait at most {MAX_AFTER_DAYS} days"));
            }
            after @ Repeat::AfterDone(_) => after,
        };
        let schedule = Self { repeat, starts_on };
        schedule.set()?;
        if schedule.first_on_or_after(starts_on).is_none() {
            return Err("this schedule never comes up".into());
        }
        Ok(schedule)
    }

    /// The rule's dates as the crate reads them, from the start day.
    fn set(&self) -> Result<Option<RRuleSet>, String> {
        match &self.repeat {
            Repeat::AfterDone(_) => Ok(None),
            Repeat::Rule(rule) => {
                let start = noon(self.starts_on).format("%Y%m%dT%H%M%SZ");
                format!("DTSTART:{start}\nRRULE:{rule}")
                    .parse::<RRuleSet>()
                    .map(Some)
                    .map_err(|e| format!("that rule doesn't work ({e})"))
            }
        }
    }

    /// The rule as the crate reads it, for describing it.
    fn rule(&self) -> Option<RRule<Unvalidated>> {
        match &self.repeat {
            Repeat::Rule(rule) => rule.parse().ok(),
            Repeat::AfterDone(_) => None,
        }
    }

    /// Up to `n` of the rule's days from `from` on (inclusive).
    fn rule_days(&self, from: NaiveDate, n: u16) -> Vec<NaiveDate> {
        let Ok(Some(set)) = self.set() else { return Vec::new() };
        // Dates fall at noon, so "after midnight" takes `from` itself.
        let from = from.max(self.starts_on);
        let after = noon(from) - Duration::hours(12);
        set.after(after)
            .all(n)
            .dates
            .iter()
            .map(chrono::DateTime::date_naive)
            .collect()
    }

    /// The first day it comes up on or after `day`; `None` once it is over.
    #[must_use]
    pub fn first_on_or_after(&self, day: NaiveDate) -> Option<NaiveDate> {
        match self.repeat {
            Repeat::AfterDone(_) => Some(day.max(self.starts_on)),
            Repeat::Rule(_) => self.rule_days(day, 1).first().copied(),
        }
    }

    /// When it is next due once the day it was due (`due`) is done or
    /// skipped on `today`: its next day after both, so missed days don't
    /// pile up. `None` when it is over.
    #[must_use]
    pub fn after_resolving(
        &self,
        due: NaiveDate,
        today: NaiveDate,
    ) -> Option<NaiveDate> {
        match self.repeat {
            Repeat::AfterDone(n) => Some(today + Duration::days(i64::from(n))),
            Repeat::Rule(_) => {
                self.first_on_or_after(due.max(today) + Duration::days(1))
            }
        }
    }

    /// When it is due under this schedule, given when it was last done or
    /// skipped (`last`), as of `today`. For a schedule that was just set
    /// or changed: what it was due under the old one doesn't count, so it
    /// starts from today.
    #[must_use]
    pub fn due_from(
        &self,
        last: Option<NaiveDate>,
        today: NaiveDate,
    ) -> Option<NaiveDate> {
        if let (Repeat::AfterDone(n), Some(last)) = (&self.repeat, last) {
            return Some(
                (last + Duration::days(i64::from(*n)))
                    .max(self.starts_on)
                    .max(today),
            );
        }
        let after_last = last.map_or(today, |l| l + Duration::days(1));
        self.first_on_or_after(today.max(after_last))
    }

    /// The next `n` days it comes up from `from` on, if each is done on
    /// its day.
    #[must_use]
    pub fn upcoming(&self, from: NaiveDate, n: u16) -> Vec<NaiveDate> {
        match self.repeat {
            Repeat::Rule(_) => self.rule_days(from, n.min(MANY)),
            Repeat::AfterDone(gap) => {
                let first = from.max(self.starts_on);
                (0..i64::from(n))
                    .map(|i| first + Duration::days(i * i64::from(gap)))
                    .collect()
            }
        }
    }

    /// The schedule in words: "Every two weeks on Wednesday", "Every year
    /// on 14 March". A rule the words don't cover is shown as it is.
    #[must_use]
    pub fn describe(&self) -> String {
        match &self.repeat {
            Repeat::AfterDone(n) => {
                format!(
                    "{} after it is done",
                    format::count_words(i64::from(*n), "day")
                )
            }
            Repeat::Rule(rule) => {
                // Read loosely here: the words fit however the rule is
                // written, as long as the form's parts say it all.
                let parsed = self.rule();
                match parsed
                    .as_ref()
                    .and_then(|r| Plan::read(r, self.starts_on).map(|p| (p, r)))
                {
                    Some((plan, r)) if Plan::says_all(r) => {
                        plan.words(self.starts_on, r)
                    }
                    _ => format!("Rule {rule}"),
                }
            }
        }
    }
}

/// Which day of the month a monthly task falls on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonthDay {
    /// The day of the month, 1 to 31, or -1 for the last day.
    Day(i8),
    /// The nth weekday (1 to 4, or -1 for the last): "the last Friday".
    Weekday(i8, Weekday),
}

/// When a repeating task stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Never,
    /// Its last possible day.
    On(NaiveDate),
    /// After this many times.
    Times(u32),
}

/// The unit a calendar task repeats by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Day,
    Week,
    Month,
    Year,
}

/// A schedule as the form sets it: the common cases by name, anything
/// else as a rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// Once, on the start day.
    Once,
    /// Every `n` units: on these weekdays (weekly; none = the start's), on
    /// this day (monthly), and on the start's day of the year (yearly).
    Every {
        unit: Unit,
        n: u16,
        weekdays: Vec<Weekday>,
        month_day: MonthDay,
        end: End,
    },
    /// Days after it is done.
    AfterDone(u32),
    /// A rule written by hand.
    Custom(String),
}

const WEEK: [Weekday; 7] = [
    Weekday::Mon,
    Weekday::Tue,
    Weekday::Wed,
    Weekday::Thu,
    Weekday::Fri,
    Weekday::Sat,
    Weekday::Sun,
];

/// A weekday as a rule writes it: "MO".
const fn rule_day(d: Weekday) -> &'static str {
    match d {
        Weekday::Mon => "MO",
        Weekday::Tue => "TU",
        Weekday::Wed => "WE",
        Weekday::Thu => "TH",
        Weekday::Fri => "FR",
        Weekday::Sat => "SA",
        Weekday::Sun => "SU",
    }
}

/// A weekday in words: "Wednesday".
#[must_use]
pub const fn weekday_name(d: Weekday) -> &'static str {
    match d {
        Weekday::Mon => "Monday",
        Weekday::Tue => "Tuesday",
        Weekday::Wed => "Wednesday",
        Weekday::Thu => "Thursday",
        Weekday::Fri => "Friday",
        Weekday::Sat => "Saturday",
        Weekday::Sun => "Sunday",
    }
}

/// "first" to "fourth", and "last" for -1.
#[must_use]
pub const fn nth_name(n: i8) -> &'static str {
    match n {
        1 => "first",
        2 => "second",
        3 => "third",
        4 => "fourth",
        5 => "fifth",
        _ => "last",
    }
}

/// An ordinal in words, as Chicago writes a day standing alone: "the
/// fifteenth".
fn ordinal(n: i8) -> String {
    const ONES: [&str; 10] = [
        "", "first", "second", "third", "fourth", "fifth", "sixth", "seventh",
        "eighth", "ninth",
    ];
    const TEENS: [&str; 10] = [
        "tenth",
        "eleventh",
        "twelfth",
        "thirteenth",
        "fourteenth",
        "fifteenth",
        "sixteenth",
        "seventeenth",
        "eighteenth",
        "nineteenth",
    ];
    let i = usize::try_from(n).unwrap_or_default();
    let pick = |words: &[&str], at: usize| {
        words.get(at).copied().unwrap_or_default().to_string()
    };
    match i {
        1..=9 => pick(&ONES, i),
        10..=19 => pick(&TEENS, i - 10),
        20 => "twentieth".into(),
        30 => "thirtieth".into(),
        21..=29 => format!("twenty-{}", pick(&ONES, i - 20)),
        31 => "thirty-first".into(),
        _ => n.to_string(),
    }
}

/// "Monday", "Monday and Friday", "Monday, Wednesday, and Friday" (the
/// serial comma, as Chicago has it).
fn and_list(words: &[&str]) -> String {
    match words {
        [] => String::new(),
        [one] => (*one).to_string(),
        [a, b] => format!("{a} and {b}"),
        [rest @ .., last] => format!("{}, and {last}", rest.join(", ")),
    }
}

impl Plan {
    /// The schedule this plan sets from `starts_on`.
    ///
    /// # Errors
    ///
    /// As [`Schedule::new`].
    pub fn schedule(&self, starts_on: NaiveDate) -> Result<Schedule, String> {
        Schedule::new(self.repeat()?, starts_on)
    }

    fn repeat(&self) -> Result<Repeat, String> {
        Ok(match self {
            Self::Once => Repeat::Rule("FREQ=DAILY;COUNT=1".into()),
            Self::AfterDone(n) => Repeat::AfterDone(*n),
            Self::Custom(rule) => Repeat::Rule(rule.clone()),
            Self::Every { unit, n, weekdays, month_day, end } => {
                if *n == 0 {
                    return Err("repeat at least every one".into());
                }
                let freq = match unit {
                    Unit::Day => "DAILY",
                    Unit::Week => "WEEKLY",
                    Unit::Month => "MONTHLY",
                    Unit::Year => "YEARLY",
                };
                let mut rule = format!("FREQ={freq}");
                if *n > 1 {
                    rule.push_str(&format!(";INTERVAL={n}"));
                }
                match unit {
                    Unit::Week if !weekdays.is_empty() => {
                        let days: Vec<&str> = WEEK
                            .iter()
                            .filter(|d| weekdays.contains(d))
                            .map(|d| rule_day(*d))
                            .collect();
                        rule.push_str(&format!(";BYDAY={}", days.join(",")));
                    }
                    Unit::Month => match month_day {
                        MonthDay::Day(d)
                            if *d == -1 || (1..=31).contains(d) =>
                        {
                            rule.push_str(&format!(";BYMONTHDAY={d}"));
                        }
                        MonthDay::Weekday(k, d)
                            if *k == -1 || (1..=4).contains(k) =>
                        {
                            rule.push_str(&format!(
                                ";BYDAY={k}{}",
                                rule_day(*d)
                            ));
                        }
                        _ => return Err("pick a day of the month".into()),
                    },
                    _ => {}
                }
                match end {
                    End::Never => {}
                    End::Times(0) => return Err("repeat at least once".into()),
                    End::Times(t) => rule.push_str(&format!(";COUNT={t}")),
                    End::On(day) => rule.push_str(&format!(
                        ";UNTIL={}Z",
                        noon(*day).format("%Y%m%dT%H%M%S")
                    )),
                }
                Repeat::Rule(rule)
            }
        })
    }

    /// The plan a schedule was set with, for showing it in the form again.
    /// A rule the form can't show is [`Plan::Custom`].
    #[must_use]
    pub fn of(schedule: &Schedule) -> Self {
        match &schedule.repeat {
            Repeat::AfterDone(n) => Self::AfterDone(*n),
            Repeat::Rule(rule) => {
                let plan = schedule
                    .rule()
                    .and_then(|r| Self::read(&r, schedule.starts_on));
                // Only when the form writes the very same rule back.
                match plan {
                    Some(p)
                        if p.repeat().ok()
                            == Some(Repeat::Rule(rule.clone())) =>
                    {
                        p
                    }
                    _ => Self::Custom(rule.clone()),
                }
            }
        }
    }

    /// Whether a rule has only the parts [`Plan`] knows, so its words
    /// leave nothing out.
    fn says_all(r: &RRule<Unvalidated>) -> bool {
        r.get_by_set_pos().is_empty()
            && r.get_by_month().is_empty()
            && r.get_by_year_day().is_empty()
            && r.get_by_week_no().is_empty()
            && r.get_week_start() == Weekday::Mon
            && match r.get_freq() {
                Frequency::Daily | Frequency::Yearly => {
                    r.get_by_weekday().is_empty()
                        && r.get_by_month_day().is_empty()
                }
                Frequency::Weekly => {
                    r.get_by_month_day().is_empty()
                        && r.get_by_weekday()
                            .iter()
                            .all(|d| matches!(d, NWeekday::Every(_)))
                }
                Frequency::Monthly => {
                    r.get_by_month_day().len() + r.get_by_weekday().len() <= 1
                        && r.get_by_weekday()
                            .iter()
                            .all(|d| matches!(d, NWeekday::Nth(1..=4 | -1, _)))
                        && r.get_by_month_day()
                            .iter()
                            .all(|d| *d == -1 || *d > 0)
                }
                _ => false,
            }
    }

    fn read(r: &RRule<Unvalidated>, starts_on: NaiveDate) -> Option<Self> {
        if r.get_count() == Some(1)
            && r.get_freq() == Frequency::Daily
            && r.get_interval() <= 1
        {
            return Some(Self::Once);
        }
        let unit = match r.get_freq() {
            Frequency::Daily => Unit::Day,
            Frequency::Weekly => Unit::Week,
            Frequency::Monthly => Unit::Month,
            Frequency::Yearly => Unit::Year,
            _ => return None,
        };
        let end = match (r.get_count(), r.get_until()) {
            (Some(t), None) => End::Times(t),
            (None, Some(u)) => End::On(u.date_naive()),
            (None, None) => End::Never,
            _ => return None,
        };
        let days = r.get_by_weekday();
        let weekdays: Vec<Weekday> = days
            .iter()
            .filter_map(|d| match d {
                NWeekday::Every(w) => Some(*w),
                NWeekday::Nth(..) => None,
            })
            .collect();
        let month_day = match (unit, r.get_by_month_day(), days) {
            (Unit::Month, [d], []) => MonthDay::Day(*d),
            (Unit::Month, [], [NWeekday::Nth(k, w)]) => {
                MonthDay::Weekday(i8::try_from(*k).ok()?, *w)
            }
            _ => MonthDay::Day(i8::try_from(starts_on.day()).ok()?),
        };
        Some(Self::Every {
            unit,
            n: r.get_interval().max(1),
            weekdays,
            month_day,
            end,
        })
    }

    /// The words for a plan that [`Plan::of`] read from `rule`.
    fn words(&self, starts_on: NaiveDate, rule: &RRule<Unvalidated>) -> String {
        let Self::Every { unit, n, weekdays, month_day, end } = self else {
            return match self {
                Self::Once => {
                    format!("Once, on {}", starts_on.format("%A, %-d %B %Y"))
                }
                _ => format!("Rule {rule}"),
            };
        };
        let n = i64::from(*n);
        let (one, many) = match unit {
            Unit::Day => ("day", "days"),
            Unit::Week => ("week", "weeks"),
            Unit::Month => ("month", "months"),
            Unit::Year => ("year", "years"),
        };
        let mut s = match n {
            1 => format!("Every {one}"),
            2 if *unit != Unit::Year => format!("Every other {one}"),
            _ => format!("Every {} {many}", format::spelled(n)),
        };
        match unit {
            Unit::Day => {}
            Unit::Week => {
                let days: Vec<&str> = if weekdays.is_empty() {
                    vec![weekday_name(starts_on.weekday())]
                } else {
                    WEEK.iter()
                        .filter(|d| weekdays.contains(d))
                        .map(|d| weekday_name(*d))
                        .collect()
                };
                s.push_str(&format!(" on {}", and_list(&days)));
            }
            Unit::Month => match month_day {
                MonthDay::Day(-1) => s.push_str(" on the last day"),
                MonthDay::Day(d) => {
                    s.push_str(&format!(" on the {}", ordinal(*d)));
                }
                MonthDay::Weekday(k, d) => {
                    s.push_str(&format!(
                        " on the {} {}",
                        nth_name(*k),
                        weekday_name(*d)
                    ));
                }
            },
            Unit::Year => {
                s.push_str(&format!(" on {}", starts_on.format("%-d %B")));
            }
        }
        match end {
            End::Never => {}
            End::Times(t) => s.push_str(&format!(
                ", {}",
                format::count_words(i64::from(*t), "time")
            )),
            End::On(day) => {
                s.push_str(&format!(", until {}", day.format("%-d %B %Y")));
            }
        }
        s
    }
}

/// A weekday from a form's value: "mo" to "su".
#[must_use]
pub fn parse_weekday(s: &str) -> Option<Weekday> {
    WEEK.into_iter().find(|d| rule_day(*d).eq_ignore_ascii_case(s))
}

/// A weekday as a form's value: "mo".
#[must_use]
pub fn weekday_value(d: Weekday) -> String {
    rule_day(d).to_ascii_lowercase()
}

/// Every weekday, Monday first.
#[must_use]
pub const fn week() -> [Weekday; 7] {
    WEEK
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "tests"
)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    fn rule(r: &str, start: &str) -> Schedule {
        Schedule::new(Repeat::Rule(r.into()), d(start)).unwrap()
    }

    fn days(v: &[NaiveDate]) -> Vec<String> {
        v.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn every_second_wednesday_counts_from_the_start_day() {
        // 2027-01-06 is a Wednesday.
        let s = rule("FREQ=WEEKLY;INTERVAL=2;BYDAY=WE", "2027-01-06");
        assert_eq!(
            days(&s.upcoming(d("2027-01-01"), 3)),
            ["2027-01-06", "2027-01-20", "2027-02-03"]
        );
        // The other week: a second task, started a week later.
        let other = rule("FREQ=WEEKLY;INTERVAL=2;BYDAY=WE", "2027-01-13");
        assert_eq!(
            days(&other.upcoming(d("2027-01-01"), 2)),
            ["2027-01-13", "2027-01-27"]
        );
        assert_eq!(s.describe(), "Every other week on Wednesday");
    }

    #[test]
    fn a_birthday_comes_every_year_on_its_day() {
        let s = Plan::Every {
            unit: Unit::Year,
            n: 1,
            weekdays: vec![],
            month_day: MonthDay::Day(14),
            end: End::Never,
        }
        .schedule(d("2027-03-14"))
        .unwrap();
        assert_eq!(
            days(&s.upcoming(d("2027-04-01"), 2)),
            ["2028-03-14", "2029-03-14"]
        );
        assert_eq!(s.describe(), "Every year on 14 March");
    }

    #[test]
    fn the_last_friday_and_the_last_day_of_the_month() {
        let s = rule("FREQ=MONTHLY;BYDAY=-1FR", "2027-01-01");
        assert_eq!(
            days(&s.upcoming(d("2027-01-01"), 2)),
            ["2027-01-29", "2027-02-26"]
        );
        assert_eq!(s.describe(), "Every month on the last Friday");
        let s = rule("FREQ=MONTHLY;BYMONTHDAY=-1", "2027-01-01");
        assert_eq!(days(&s.upcoming(d("2027-02-01"), 1)), ["2027-02-28"]);
        assert_eq!(s.describe(), "Every month on the last day");
        assert_eq!(
            rule("FREQ=MONTHLY;BYMONTHDAY=15", "2027-01-01").describe(),
            "Every month on the fifteenth"
        );
    }

    #[test]
    fn a_missed_task_waits_once_and_keeps_its_calendar() {
        let daily = rule("FREQ=DAILY", "2027-01-01");
        // Due on the 3rd, done on the 7th: next is the 8th, not the 4th.
        assert_eq!(
            daily.after_resolving(d("2027-01-03"), d("2027-01-07")),
            Some(d("2027-01-08"))
        );
        let wed = rule("FREQ=WEEKLY;BYDAY=WE", "2027-01-06");
        // Due Wednesday the 6th, done on Friday the 8th: next Wednesday.
        assert_eq!(
            wed.after_resolving(d("2027-01-06"), d("2027-01-08")),
            Some(d("2027-01-13"))
        );
    }

    #[test]
    fn days_after_done_count_from_the_day_it_was_done() {
        let s = Schedule::new(Repeat::AfterDone(3), d("2027-01-01")).unwrap();
        assert_eq!(
            s.after_resolving(d("2027-01-01"), d("2027-01-05")),
            Some(d("2027-01-08"))
        );
        assert_eq!(s.due_from(None, d("2027-01-02")), Some(d("2027-01-02")));
        assert_eq!(
            s.due_from(Some(d("2027-01-05")), d("2027-01-06")),
            Some(d("2027-01-08"))
        );
        assert_eq!(s.describe(), "three days after it is done");
    }

    #[test]
    fn a_new_schedule_starts_from_today_and_after_the_last_time() {
        let daily = rule("FREQ=DAILY", "2027-01-01");
        assert_eq!(
            daily.due_from(None, d("2027-01-05")),
            Some(d("2027-01-05"))
        );
        assert_eq!(
            daily.due_from(Some(d("2027-01-05")), d("2027-01-05")),
            Some(d("2027-01-06"))
        );
        // A start in the future waits for it.
        let later = rule("FREQ=DAILY", "2027-02-01");
        assert_eq!(
            later.due_from(None, d("2027-01-05")),
            Some(d("2027-02-01"))
        );
    }

    #[test]
    fn a_schedule_that_ends_is_over_after_its_last_day() {
        let once = Plan::Once.schedule(d("2027-01-05")).unwrap();
        assert_eq!(
            once.first_on_or_after(d("2027-01-01")),
            Some(d("2027-01-05"))
        );
        assert_eq!(
            once.after_resolving(d("2027-01-05"), d("2027-01-05")),
            None
        );
        let three = rule("FREQ=DAILY;COUNT=3", "2027-01-01");
        assert_eq!(
            three.after_resolving(d("2027-01-03"), d("2027-01-03")),
            None
        );
        let until = Plan::Every {
            unit: Unit::Day,
            n: 1,
            weekdays: vec![],
            month_day: MonthDay::Day(1),
            end: End::On(d("2027-01-03")),
        }
        .schedule(d("2027-01-01"))
        .unwrap();
        assert_eq!(
            days(&until.upcoming(d("2027-01-01"), 9)),
            ["2027-01-01", "2027-01-02", "2027-01-03"]
        );
        assert_eq!(until.describe(), "Every day, until 3 January 2027");
    }

    #[test]
    fn rules_about_hours_or_that_never_come_are_refused() {
        let bad = |r: &str| {
            Schedule::new(Repeat::Rule(r.into()), d("2027-01-01")).unwrap_err()
        };
        assert!(bad("FREQ=HOURLY").contains("days"));
        assert!(bad("FREQ=DAILY;BYHOUR=9").contains("days"));
        assert!(bad("NOT A RULE").contains("rule"));
        assert!(
            bad("FREQ=DAILY;UNTIL=20261201T000000Z")
                .contains("before it starts")
        );
        assert!(bad("FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=30").contains("never"));
        assert!(Schedule::new(Repeat::AfterDone(0), d("2027-01-01")).is_err());
    }

    #[test]
    fn hand_written_rules_are_tidied_and_kept() {
        let s = rule(" rrule:freq=yearly; bymonth=5; byday=2su ", "2027-01-01");
        assert_eq!(
            s.repeat,
            Repeat::Rule("FREQ=YEARLY;BYMONTH=5;BYDAY=2SU".into())
        );
        assert_eq!(days(&s.upcoming(d("2027-01-01"), 1)), ["2027-05-09"]);
        assert!(matches!(Plan::of(&s), Plan::Custom(_)));
        assert_eq!(s.describe(), "Rule FREQ=YEARLY;BYMONTH=5;BYDAY=2SU");
    }

    #[test]
    fn every_plan_the_form_sets_reads_back_the_same() {
        let start = d("2027-01-06");
        let plans = [
            Plan::Once,
            Plan::AfterDone(10),
            Plan::Every {
                unit: Unit::Day,
                n: 1,
                weekdays: vec![],
                month_day: MonthDay::Day(6),
                end: End::Never,
            },
            Plan::Every {
                unit: Unit::Week,
                n: 2,
                weekdays: vec![Weekday::Mon, Weekday::Fri],
                month_day: MonthDay::Day(6),
                end: End::Times(10),
            },
            Plan::Every {
                unit: Unit::Month,
                n: 3,
                weekdays: vec![],
                month_day: MonthDay::Weekday(-1, Weekday::Fri),
                end: End::On(d("2028-01-01")),
            },
            Plan::Every {
                unit: Unit::Month,
                n: 1,
                weekdays: vec![],
                month_day: MonthDay::Day(-1),
                end: End::Never,
            },
            Plan::Every {
                unit: Unit::Year,
                n: 1,
                weekdays: vec![],
                month_day: MonthDay::Day(6),
                end: End::Never,
            },
        ];
        for plan in plans {
            let s = plan.schedule(start).unwrap();
            assert_eq!(Plan::of(&s), plan, "{s:?}");
        }
    }

    #[test]
    fn weekly_words_list_the_days_in_order() {
        let s = rule("FREQ=WEEKLY;INTERVAL=3;BYDAY=FR,MO,WE", "2027-01-04");
        assert_eq!(
            s.describe(),
            "Every three weeks on Monday, Wednesday, and Friday"
        );
        assert_eq!(
            rule("FREQ=DAILY;INTERVAL=2;COUNT=5", "2027-01-04").describe(),
            "Every other day, five times"
        );
    }

    #[test]
    fn ordinals_are_spelled_out() {
        assert_eq!(ordinal(1), "first");
        assert_eq!(ordinal(12), "twelfth");
        assert_eq!(ordinal(22), "twenty-second");
        assert_eq!(ordinal(31), "thirty-first");
    }
}

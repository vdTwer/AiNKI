//! How numbers, intervals and dates are written. One place, so every page
//! (and the MCP answers) says the same thing the same way.

use chrono::Datelike;

use crate::num;
use crate::scheduler::Clock;

/// "1 card", "3 cards". English plurals by adding "s"; every word we
/// count with takes that.
pub fn count(n: i64, word: &str) -> String {
    format!("{} {}", number(n), plural(n, word))
}

/// A whole number with thousands separators: "20,000".
pub fn number(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 { format!("-{out}") } else { out }
}

/// A count in words, as running text writes it (Chicago spells out zero
/// through one hundred): "three parts", "twenty-one parts", "120 parts".
pub fn count_words(n: i64, word: &str) -> String {
    format!("{} {}", spelled(n), plural(n, word))
}

/// Zero through one hundred in words, larger numbers in figures.
pub fn spelled(n: i64) -> String {
    const ONES: [&str; 20] = [
        "zero",
        "one",
        "two",
        "three",
        "four",
        "five",
        "six",
        "seven",
        "eight",
        "nine",
        "ten",
        "eleven",
        "twelve",
        "thirteen",
        "fourteen",
        "fifteen",
        "sixteen",
        "seventeen",
        "eighteen",
        "nineteen",
    ];
    const TENS: [&str; 10] = [
        "", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy",
        "eighty", "ninety",
    ];
    let Ok(i) = usize::try_from(n) else { return number(n) };
    match i {
        0..20 => ONES.get(i).map_or_else(|| number(n), |w| (*w).to_string()),
        100 => "one hundred".into(),
        20..100 => {
            let tens = TENS.get(i / 10).copied().unwrap_or_default();
            match ONES.get(i % 10) {
                Some(one) if i % 10 > 0 => format!("{tens}-{one}"),
                _ => tens.to_string(),
            }
        }
        _ => number(n),
    }
}

/// The word alone, singular or plural for `n`.
pub fn plural(n: i64, word: &str) -> String {
    if n == 1 { word.to_string() } else { format!("{word}s") }
}

/// The word that agrees with `n`: `agree(n, "needs", "need")`. For
/// verbs and pronouns, which take no plain "s".
pub const fn agree<'a>(n: i64, one: &'a str, many: &'a str) -> &'a str {
    if n == 1 { one } else { many }
}

/// Shown where a number has no value yet.
pub const NONE: &str = "—";

/// A share as a whole percent, "91%"; the dash when there's none.
pub fn percent(v: Option<f64>) -> String {
    v.map_or_else(|| NONE.into(), |v| format!("{:.0}%", v * 100.0))
}

/// Whole minutes, rounded: "about 3 minutes"; "under a minute" below one.
pub fn minutes(m: f64) -> String {
    let n = num::f64_i64(m.round());
    if n < 1 {
        "under a minute".into()
    } else {
        format!("about {}", count(n, "minute"))
    }
}

/// Short label for a wait, e.g. "10m", "3d", "2.1mo".
pub fn interval(secs: i64) -> String {
    let secs = num::i64_f64(secs.max(0));
    if secs < 60.0 {
        "<1m".into()
    } else if secs < 3600.0 {
        format!("{:.0}m", secs / 60.0)
    } else if secs < 86_400.0 {
        format!("{:.0}h", secs / 3600.0)
    } else if secs < 30.0 * 86_400.0 {
        // Review cards are due at the start of a day, so round up.
        format!("{:.0}d", ((secs - 60.0) / 86_400.0).ceil())
    } else if secs < 365.0 * 86_400.0 {
        format!("{:.1}mo", secs / (30.44 * 86_400.0))
    } else {
        format!("{:.1}y", secs / (365.25 * 86_400.0))
    }
}

/// The same for a whole number of days.
pub fn days(d: i64) -> String {
    if d <= 0 { "0d".into() } else { interval(d * 86_400) }
}

/// Machine-readable local time, "2026-10-21 14:30". For MCP answers and
/// exports; pages use words.
pub fn iso(ts: i64, clock: &Clock) -> String {
    chrono::DateTime::from_timestamp(ts, 0).map_or_else(Default::default, |t| {
        t.with_timezone(&clock.tz).format("%Y-%m-%d %H:%M").to_string()
    })
}

/// A calendar day in words: "today", "tomorrow", "yesterday", or
/// "Friday, 18 December" (with the year when it isn't this year).
pub fn day(clock: &Clock, date: chrono::NaiveDate) -> String {
    match (date - clock.today()).num_days() {
        0 => "today".into(),
        1 => "tomorrow".into(),
        -1 => "yesterday".into(),
        _ if date.year() == clock.today().year() => {
            date.format("%A, %-d %B").to_string()
        }
        _ => date.format("%A, %-d %B %Y").to_string(),
    }
}

/// A short day label for charts: "Today", "Tue 22".
pub fn short_day(clock: &Clock, date: chrono::NaiveDate) -> String {
    match (date - clock.today()).num_days() {
        0 => "Today".into(),
        1 => "Tomorrow".into(),
        _ => date.format("%a %-d").to_string(),
    }
}

/// When something happens or happened, in words: "today at 14:30",
/// "tomorrow at 9:00", "yesterday at 8:15", "on Friday, 24 October".
/// With a time named, "today" is the calendar day, not the study day: at
/// 23:00, 0:30 is "tomorrow" even if the new study day starts at 4:00.
pub fn when(clock: &Clock, ts: i64) -> String {
    let Some(local) = chrono::DateTime::from_timestamp(ts, 0)
        .map(|t| t.with_timezone(&clock.tz))
    else {
        return String::new();
    };
    let Some(now) = chrono::DateTime::from_timestamp(clock.now, 0)
        .map(|t| t.with_timezone(&clock.tz))
    else {
        return String::new();
    };
    let time = local.format("%-H:%M");
    match (local.date_naive() - now.date_naive()).num_days() {
        0 => format!("today at {time}"),
        1 => format!("tomorrow at {time}"),
        -1 => format!("yesterday at {time}"),
        _ => format!("on {}", day(clock, clock.date_of(ts))),
    }
}

/// How long ago, in a few letters, for lists: "just now", "5 min ago",
/// "2 h ago", "yesterday", "3 d ago", "4 wk ago", then the date. Days
/// are calendar days in the user's zone.
pub fn ago(clock: &Clock, ts: i64) -> String {
    let secs = (clock.now - ts).max(0);
    let local = |t: i64| {
        chrono::DateTime::from_timestamp(t, 0)
            .map(|t| t.with_timezone(&clock.tz).date_naive())
    };
    let days = match (local(clock.now), local(ts)) {
        (Some(now), Some(then)) => (now - then).num_days(),
        _ => secs / 86_400,
    };
    match (secs, days) {
        (..60, _) => "just now".into(),
        (..3600, _) => format!("{} min ago", secs / 60),
        (_, 0) => format!("{} h ago", secs / 3600),
        (_, 1) => "yesterday".into(),
        (_, ..=13) => format!("{days} d ago"),
        (_, ..=59) => format!("{} wk ago", days / 7),
        _ => local(ts)
            .map_or_else(String::new, |d| d.format("%-d %b %Y").to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn how_long_ago() {
        // 2025-10-09 11:33 in Berlin.
        let c = Clock::new(1_760_000_000, chrono_tz::Europe::Berlin, 4);
        assert_eq!(ago(&c, c.now - 20), "just now");
        assert_eq!(ago(&c, c.now - 5 * 60), "5 min ago");
        assert_eq!(ago(&c, c.now - 2 * 3600), "2 h ago");
        assert_eq!(ago(&c, c.now - 86_400), "yesterday");
        assert_eq!(ago(&c, c.now - 3 * 86_400), "3 d ago");
        assert_eq!(ago(&c, c.now - 30 * 86_400), "4 wk ago");
        assert_eq!(ago(&c, c.now - 400 * 86_400), "4 Sep 2024");
    }

    #[test]
    fn counts_in_words() {
        assert_eq!(count_words(1, "part"), "one part");
        assert_eq!(count_words(3, "part"), "three parts");
        assert_eq!(count_words(19, "part"), "nineteen parts");
        assert_eq!(count_words(40, "part"), "forty parts");
        assert_eq!(count_words(21, "part"), "twenty-one parts");
        assert_eq!(count_words(100, "part"), "one hundred parts");
        assert_eq!(count_words(1200, "part"), "1,200 parts");
    }

    #[test]
    fn plurals_and_intervals() {
        assert_eq!(count(1, "card"), "1 card");
        assert_eq!(count(0, "card"), "0 cards");
        assert_eq!(count(20_000, "card"), "20,000 cards");
        assert_eq!(agree(1, "is", "are"), "is");
        assert_eq!(agree(0, "is", "are"), "are");
        assert_eq!(number(999), "999");
        assert_eq!(number(1_000), "1,000");
        assert_eq!(number(-1_234_567), "-1,234,567");
        assert_eq!(interval(30), "<1m");
        assert_eq!(interval(600), "10m");
        assert_eq!(interval(3 * 86_400), "3d");
        assert_eq!(days(3), "3d");
        assert_eq!(days(29), interval(29 * 86_400));
        assert_eq!(days(90), "3.0mo");
    }

    #[test]
    fn when_uses_the_calendar_day() {
        // 23:00 UTC with the study day starting at 4:00: 0:30 is tomorrow.
        let now = 1_761_606_000; // 2025-10-27 23:00 UTC
        let clock = Clock::new(now, chrono_tz::UTC, 4);
        assert_eq!(when(&clock, now + 5_400), "tomorrow at 0:30");
        assert_eq!(when(&clock, now + 1_800), "today at 23:30");
    }
}

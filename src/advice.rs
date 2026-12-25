//! The coach's advice: what is worth doing about your studying right now.
//!
//! Static rules over a snapshot of numbers (`Signals`), checked in a fixed
//! order. No model, no randomness: the same numbers give the same notes.
//! Every rule needs enough data before it speaks, and works on long
//! windows (two weeks, a month) so a note doesn't come and go from one day
//! to the next. Each note says what the coach saw, with the real numbers,
//! and one thing to do. When nothing is worth saying, it says nothing.
//!
//! The card coach (`coach`) looks at single cards; this looks at the whole.

use std::collections::{HashMap, HashSet};

use chrono::{Duration, Timelike};
use serde::Serialize;
use sqlx::types::Json;

use crate::{
    App,
    auth::Access,
    coach::{Attention, Kind},
    error::Result,
    format::{agree, count},
    num,
    scheduler::CardState,
    service::{Answer, Stats, Summary, card_in},
};

/// Recall figures need this many reviews of learned cards.
pub const MIN_RETENTION_SAMPLE: i64 = 50;
/// A tag's recall needs this many.
const MIN_TAG_SAMPLE: i64 = 30;
/// "Your usual" pace needs this many study days in the last fourteen.
pub const MIN_PACE_DAYS: i64 = 7;
/// "Not now" keeps a rule quiet this long.
pub const SNOOZE_SECS: i64 = 3 * 86_400;
/// Each new card brings about this many reviews in its first month.
const REVIEWS_PER_NEW_CARD: f64 = 10.0;

/// Every rule the coach knows, in the order it checks them. The first that
/// fires is the note on the home page.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    ExamClose,
    PileUp,
    CaughtUp,
    Late,
    Leeches,
    TagLags,
    BelowTarget,
    Sliding,
    TooSure,
    WaveComing,
    TooFast,
    HeavyDay,
    BackAfterGap,
    FewDays,
    LongSittings,
    SlowAnswers,
    NeverFitted,
    AboveTarget,
    OddTarget,
    ForgottenTag,
}

impl Rule {
    pub const ALL: [Self; 20] = [
        Self::ExamClose,
        Self::PileUp,
        Self::CaughtUp,
        Self::Late,
        Self::Leeches,
        Self::TagLags,
        Self::BelowTarget,
        Self::Sliding,
        Self::TooSure,
        Self::WaveComing,
        Self::TooFast,
        Self::HeavyDay,
        Self::BackAfterGap,
        Self::FewDays,
        Self::LongSittings,
        Self::SlowAnswers,
        Self::NeverFitted,
        Self::AboveTarget,
        Self::OddTarget,
        Self::ForgottenTag,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ExamClose => "exam_close",
            Self::PileUp => "pile_up",
            Self::CaughtUp => "caught_up",
            Self::Late => "late",
            Self::Leeches => "leeches",
            Self::TagLags => "tag_lags",
            Self::BelowTarget => "below_target",
            Self::Sliding => "sliding",
            Self::TooSure => "too_sure",
            Self::WaveComing => "wave_coming",
            Self::TooFast => "too_fast",
            Self::HeavyDay => "heavy_day",
            Self::BackAfterGap => "back_after_gap",
            Self::FewDays => "few_days",
            Self::LongSittings => "long_sittings",
            Self::SlowAnswers => "slow_answers",
            Self::NeverFitted => "never_fitted",
            Self::AboveTarget => "above_target",
            Self::OddTarget => "odd_target",
            Self::ForgottenTag => "forgotten_tag",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.as_str() == s)
    }
}

/// Recall of learned cards: how many were remembered, out of how many.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Recall {
    pub reviews: i64,
    pub remembered: i64,
}

impl Recall {
    pub fn rate(self) -> Option<f64> {
        (self.reviews > 0)
            .then(|| num::i64_f64(self.remembered) / num::i64_f64(self.reviews))
    }

    /// The rate, once there are at least `min` reviews.
    fn rate_over(self, min: i64) -> Option<f64> {
        if self.reviews >= min { self.rate() } else { None }
    }
}

/// One tag as the coach sees it: the questions carrying it (exactly it).
#[derive(Debug, Clone, Default)]
pub struct TagSignal {
    pub tag: String,
    /// Recall of learned cards, last 30 days, and what its questions aim
    /// for on average.
    pub recall: Recall,
    pub target: f64,
    /// Review and learning cards due now.
    pub due: i64,
    /// Cards never studied (not suspended).
    pub new_left: i64,
    /// New cards started in the last seven days.
    pub new_started_7d: i64,
    /// Days until its exam, when it has one (0 is today).
    pub exam_in_days: Option<i64>,
    /// Whether one of its questions has an exam date.
    pub has_exam: bool,
    /// Days since any card of it was reviewed; `None` when never.
    pub days_since_review: Option<i64>,
    /// Questions with it the card coach flagged.
    pub flagged: i64,
}

/// Everything the rules look at, gathered once.
#[derive(Debug, Clone, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts the rules read"
)]
pub struct Signals {
    /// The hour on the user's clock, 0 to 23.
    pub hour: u32,
    /// Quiet hours are on right now.
    pub quiet: bool,

    // Today.
    /// Everything studying would show today: learning, reviews, new.
    pub due_today: i64,
    pub minutes_due: i64,
    pub reviews_today: i64,

    // Backlog.
    pub overdue: i64,
    pub catch_up: bool,

    // Pace.
    /// Median reviews on a study day, last fourteen days.
    pub usual_per_day: f64,
    /// Days with reviews in the last fourteen.
    pub study_days_14: i64,
    pub new_started_7d: i64,
    /// The account's daily count of new questions.
    pub new_per_day: i64,
    /// Median session length last week, in minutes.
    pub session_minutes: Option<f64>,
    /// Median thinking time last week, in seconds.
    pub answer_seconds: Option<f64>,
    pub breaks_on: bool,

    // Habit.
    /// Days since the last review (0 is today); `None` when never.
    pub days_since_review: Option<i64>,
    pub days_studied_7: i64,
    pub reviews_7: i64,
    /// Days since the first answer (0 is today), when that falls inside
    /// the six weeks read; `None` when the history goes back further.
    pub first_answer_ago: Option<i64>,

    // Ahead.
    /// Cards falling due on each of the next seven days (tomorrow first).
    pub next_days: Vec<i64>,

    // Memory.
    pub recall_30d: Recall,
    /// Desired retention over the reviews above.
    pub target: f64,
    pub recall_recent: Recall,
    pub recall_before: Recall,
    /// When you felt sure: only with the sure check on.
    pub sure: Option<Recall>,

    // Cards.
    pub leeches: i64,
    pub other_flags: i64,

    // Setup.
    pub optimizable_reviews: i64,
    pub ever_optimized: bool,
    pub auto_optimize: bool,
    pub tags: Vec<TagSignal>,
}

impl Signals {
    /// The usual daily pace, once there are enough study days.
    fn usual(&self) -> Option<f64> {
        (self.study_days_14 >= MIN_PACE_DAYS && self.usual_per_day > 0.0)
            .then_some(self.usual_per_day)
    }

    fn new_per_day_7d(&self) -> f64 {
        num::i64_f64(self.new_started_7d) / self.week_days()
    }

    /// The days of the last seven that there is history for: a learner
    /// who started three days ago has three, not seven.
    fn week_days(&self) -> f64 {
        num::i64_f64(self.first_answer_ago.map_or(7, |a| (a + 1).clamp(1, 7)))
    }

    /// Whether the whole last week lies within the history.
    fn whole_week(&self) -> bool {
        self.first_answer_ago.is_none_or(|a| a >= 6)
    }

    /// The account's daily count of new questions, while some are left.
    fn new_limit(&self) -> i64 {
        if self.tags.iter().any(|d| d.new_left > 0) {
            self.new_per_day
        } else {
            0
        }
    }
}

/// Where a note points.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Link {
    pub href: String,
    pub label: String,
}

/// One note from the coach.
#[derive(Debug, Clone, Serialize)]
pub struct Advice {
    pub rule: Rule,
    /// What the coach saw and what to do, in a sentence or two.
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<Link>,
    /// The note's link is a form that turns catch-up mode on or off.
    #[serde(skip)]
    pub catch_up_toggle: Option<bool>,
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "every note takes an optional link; this keeps the rules short"
)]
fn link(href: impl Into<String>, label: &str) -> Option<Link> {
    Some(Link { href: href.into(), label: label.into() })
}

const fn note(rule: Rule, text: String, link: Option<Link>) -> Advice {
    Advice { rule, text, link, catch_up_toggle: None }
}

fn pct(v: f64) -> String {
    format!("{:.0}%", v * 100.0)
}

fn cards(n: i64) -> String {
    count(n, "question")
}

fn days(n: i64) -> String {
    count(n, "day")
}

/// Everything the coach would say, most important first.
pub fn advise(s: &Signals) -> Vec<Advice> {
    let mut out = Vec::new();
    for rule in Rule::ALL {
        if let Some(a) = check(rule, s) {
            out.push(a);
        }
    }
    out
}

/// Whether one rule fires, and what it says.
pub fn check(rule: Rule, s: &Signals) -> Option<Advice> {
    match rule {
        Rule::ExamClose => exam_close(s),
        Rule::PileUp => pile_up(s),
        Rule::CaughtUp => caught_up(s),
        Rule::Late => late(s),
        Rule::Leeches => leeches(s),
        Rule::TagLags => tag_lags(s),
        Rule::BelowTarget => below_target(s),
        Rule::Sliding => sliding(s),
        Rule::TooSure => too_sure(s),
        Rule::WaveComing => wave_coming(s),
        Rule::TooFast => too_fast(s),
        Rule::HeavyDay => heavy_day(s),
        Rule::BackAfterGap => back_after_gap(s),
        Rule::FewDays => few_days(s),
        Rule::LongSittings => long_sittings(s),
        Rule::SlowAnswers => slow_answers(s),
        Rule::NeverFitted => never_fitted(s),
        Rule::AboveTarget => above_target(s),
        Rule::OddTarget => odd_target(s),
        Rule::ForgottenTag => forgotten_tag(s),
    }
}

// ----- right now ------------------------------------------------------------

/// An exam within three weeks, with new cards left. The nearest one counts.
fn exam_close(s: &Signals) -> Option<Advice> {
    let d = s
        .tags
        .iter()
        .filter(|d| {
            d.new_left > 0
                && d.exam_in_days.is_some_and(|n| (0..=21).contains(&n))
        })
        .min_by_key(|d| (d.exam_in_days, &d.tag))?;
    let left = d.exam_in_days.unwrap_or(0);
    let when = match left {
        0 => "today".to_string(),
        1 => "tomorrow".to_string(),
        n => format!("in {n} days"),
    };
    let href = format!("/tags/{}", d.tag);
    if left <= 3 {
        return Some(note(
            Rule::ExamClose,
            format!(
                "Your exam for {} is {when}. Stop new questions now and review what you already know.",
                d.tag
            ),
            link(href, "Open the tag"),
        ));
    }
    let pace = s.new_per_day;
    // Two days before the exam are for reviewing only.
    let need = num::f64_i64(
        (num::i64_f64(d.new_left) / num::i64_f64((left - 2).max(1))).ceil(),
    );
    if need <= pace {
        return None;
    }
    Some(note(
        Rule::ExamClose,
        format!(
            "Your exam for {} is {when} and {} are still new. That takes {need} new questions a day; you get {pace}.",
            d.tag,
            cards(d.new_left)
        ),
        link("/settings#studying", "Change new questions"),
    ))
}

/// Many overdue cards, more than two days of work.
fn pile_up(s: &Signals) -> Option<Advice> {
    if s.catch_up || s.overdue <= 50 {
        return None;
    }
    let pace = s.usual().unwrap_or(100.0).max(20.0);
    if num::i64_f64(s.overdue) <= 2.0 * pace {
        return None;
    }
    let spread = num::f64_i64((num::i64_f64(s.overdue) / pace).ceil());
    Some(Advice {
        catch_up_toggle: Some(true),
        ..note(
            Rule::PileUp,
            format!(
                "{} piled up. Catch up over about {}, the ones you most likely still know first: a forgotten question is lost already, a remembered one is still at risk.",
                cards(s.overdue),
                days(spread)
            ),
            link("/settings#studying", "Catch up"),
        )
    })
}

fn caught_up(s: &Signals) -> Option<Advice> {
    (s.catch_up && s.overdue < 20).then(|| Advice {
        catch_up_toggle: Some(false),
        ..note(
            Rule::CaughtUp,
            "You caught up. Turn catch-up mode off to get new questions again."
                .into(),
            link("/settings", "Turn it off"),
        )
    })
}

/// Late at night with a real session ahead.
fn late(s: &Signals) -> Option<Advice> {
    let late = s.hour >= 23 || s.hour < 4;
    (late && !s.quiet && s.minutes_due > 15).then(|| {
        note(
            Rule::Late,
            "It's late. Sleep helps today's questions settle, and FSRS can wait a day. Do a short round now and the rest in the morning.".into(),
            link("/settings#studying", "Set quiet hours"),
        )
    })
}

// ----- cards that cost time -----------------------------------------------

fn leeches(s: &Signals) -> Option<Advice> {
    let all = s.leeches + s.other_flags;
    if s.leeches == 0 && s.other_flags < 5 {
        return None;
    }
    let text = if s.leeches > 0 {
        format!(
            "{} {} forgotten again and again. Fixing them saves more time than reviewing them.",
            cards(s.leeches),
            agree(s.leeches, "is", "are")
        )
    } else {
        format!(
            "{} ask a lot at once or look like another question. A quick fix saves reviews later.",
            cards(all)
        )
    };
    Some(note(Rule::Leeches, text, link("/attention", "Have a look")))
}

// ----- memory ---------------------------------------------------------------

/// The likely reason recall is short, as a sentence, and where to act.
fn cause(s: &Signals, tag: Option<&TagSignal>) -> (String, Option<Link>) {
    // When the leech note already speaks, flagged cards aren't news here.
    let leech_note = s.leeches > 0 || s.other_flags >= 5;
    if let Some(d) = tag.filter(|d| d.flagged > 0 && !leech_note) {
        return (
            format!(
                "{} with it keep slipping or ask a lot at once.",
                cards(d.flagged)
            ),
            link("/attention", "Have a look"),
        );
    }
    let new_7d =
        num::i64_f64(tag.map_or(s.new_started_7d, |d| d.new_started_7d));
    let limit = s.new_limit();
    if limit > 0 && new_7d / s.week_days() >= num::i64_f64(limit) * 0.8 {
        return (
            "Many new questions came in this week. Fewer new questions for a while usually brings it back.".into(),
            link("/settings#studying", "Change new questions"),
        );
    }
    if !s.ever_optimized && s.optimizable_reviews >= 1000 {
        return (
            "FSRS still uses its defaults. Fitting it to your reviews often helps.".into(),
            link("/settings#fsrs", "Optimize"),
        );
    }
    ("Questions that ask less are easier to keep.".into(), None)
}

/// One tag clearly under its target while the rest is fine.
fn tag_lags(s: &Signals) -> Option<Advice> {
    let short = |d: &&TagSignal| {
        d.recall.rate_over(MIN_TAG_SAMPLE).is_some_and(|r| r <= d.target - 0.07)
    };
    let lagging: Vec<&TagSignal> = s.tags.iter().filter(short).collect();
    // Several tags short is the whole picture; `below_target` speaks then.
    let [d] = lagging[..] else { return None };
    let rest = Recall {
        reviews: s.recall_30d.reviews - d.recall.reviews,
        remembered: s.recall_30d.remembered - d.recall.remembered,
    };
    // Only when the rest is known and fine; with one tag, or all short,
    // `below_target` speaks instead.
    if rest.rate_over(MIN_TAG_SAMPLE).is_none_or(|r| r < s.target - 0.05) {
        return None;
    }
    let (why, to) = cause(s, Some(d));
    Some(note(
        Rule::TagLags,
        format!(
            "Questions tagged {}: you remembered {}, you aim for {}. {why}",
            d.tag,
            pct(d.recall.rate().unwrap_or(0.0)),
            pct(d.target)
        ),
        to,
    ))
}

fn below_target(s: &Signals) -> Option<Advice> {
    let r = s.recall_30d.rate_over(MIN_RETENTION_SAMPLE)?;
    if r > s.target - 0.05 {
        return None;
    }
    let (why, to) = cause(s, None);
    Some(note(
        Rule::BelowTarget,
        format!(
            "You remembered {} of your questions; you aim for {}. {why}",
            pct(r),
            pct(s.target)
        ),
        to,
    ))
}

/// The last two weeks clearly worse than the four before.
fn sliding(s: &Signals) -> Option<Advice> {
    let now = s.recall_recent.rate_over(40)?;
    let before = s.recall_before.rate_over(40)?;
    if now > before - 0.06 {
        return None;
    }
    let why = if s.new_per_day_7d() >= 1.0 && s.new_limit() > 0 {
        " Many new questions came in lately; a few calmer days usually bring it back."
    } else if s.days_studied_7 <= 3 && s.whole_week() {
        " You studied on fewer days; short daily rounds bring it back."
    } else {
        ""
    };
    Some(note(
        Rule::Sliding,
        format!(
            "Your recall dropped from {} to {} in two weeks.{why}",
            pct(before),
            pct(now)
        ),
        link("/stats", "See your stats"),
    ))
}

fn too_sure(s: &Signals) -> Option<Advice> {
    let sure = s.sure?;
    let r = sure.rate_over(50)?;
    if r >= 0.85 {
        return None;
    }
    let one_in = num::f64_i64((1.0 / (1.0 - r)).round());
    Some(note(
        Rule::TooSure,
        format!(
            "You forget 1 in {one_in} questions you feel sure about. Knowing an answer when you see it isn't recalling it, so say it out loud before you show the answer."
        ),
        None,
    ))
}

// ----- load ahead -------------------------------------------------------------

fn wave_coming(s: &Signals) -> Option<Advice> {
    let usual = s.usual()?;
    if s.new_started_7d == 0 || s.next_days.is_empty() {
        return None;
    }
    let ahead = num::i64_f64(s.next_days.iter().sum::<i64>())
        / num::usize_f64(s.next_days.len());
    if ahead < usual * 1.3 || ahead - usual < 10.0 {
        return None;
    }
    Some(note(
        Rule::WaveComing,
        format!(
            "The next week brings about {} reviews a day, {} more than now. Pause new questions for a few days.",
            num::f64_i64(ahead.round()),
            num::f64_i64((ahead - usual).round())
        ),
        link("/settings#studying", "Change new questions"),
    ))
}

fn too_fast(s: &Signals) -> Option<Advice> {
    let usual = s.usual()?;
    let new = s.new_per_day_7d();
    if new * REVIEWS_PER_NEW_CARD <= usual * 1.5 || new < 3.0 {
        return None;
    }
    Some(note(
        Rule::TooFast,
        format!(
            "You start about {} new questions a day. Each brings about ten reviews in its first month, so your reviews will grow toward {} a day.",
            num::f64_i64(new.round()),
            num::f64_i64((new * REVIEWS_PER_NEW_CARD).round())
        ),
        link("/settings#studying", "Change new questions"),
    ))
}

fn heavy_day(s: &Signals) -> Option<Advice> {
    let usual = s.usual()?;
    (num::i64_f64(s.due_today) >= usual * 1.5 && s.minutes_due > 30).then(|| {
        note(
            Rule::HeavyDay,
            format!(
                "Today is heavier than usual: {} against about {}. Do the reviews first; new questions can wait until tomorrow.",
                cards(s.due_today),
                num::f64_i64(usual.round())
            ),
            None,
        )
    })
}

// ----- habit ---------------------------------------------------------------

fn back_after_gap(s: &Signals) -> Option<Advice> {
    let gap = s.days_since_review?;
    (gap >= 3 && s.due_today > 0).then(|| {
        note(
            Rule::BackAfterGap,
            format!(
                "Welcome back. {} waited for you, about {}. The ones you most likely still know come first.",
                cards(s.due_today),
                count(s.minutes_due.max(1), "minute")
            ),
            None,
        )
    })
}

fn few_days(s: &Signals) -> Option<Advice> {
    (s.whole_week()
        && s.days_studied_7 > 0
        && s.days_studied_7 <= 3
        && s.reviews_7 > 20)
        .then(|| {
        note(
            Rule::FewDays,
            format!(
                "You studied on {} of the last seven. A little every day works better than a lot on a few days, because the gaps are what make questions stick.",
                days(s.days_studied_7)
            ),
            None,
        )
    })
}

fn long_sittings(s: &Signals) -> Option<Advice> {
    let m = s.session_minutes?;
    (!s.breaks_on && m > 45.0).then(|| {
        note(
            Rule::LongSittings,
            format!(
                "Your sessions ran about {} minutes last week. A short break every half hour keeps you sharp.",
                num::f64_i64(m.round())
            ),
            link("/settings#studying", "Suggest breaks"),
        )
    })
}

fn slow_answers(s: &Signals) -> Option<Advice> {
    let secs = s.answer_seconds?;
    (secs > 20.0 && s.reviews_7 >= 50).then(|| {
        note(
            Rule::SlowAnswers,
            format!(
                "A question takes you about {} seconds. Questions that ask one clear thing, with a short answer, are quicker and stick better.",
                num::f64_i64(secs.round())
            ),
            None,
        )
    })
}

// ----- setup ---------------------------------------------------------------

fn never_fitted(s: &Signals) -> Option<Advice> {
    (s.optimizable_reviews >= 1000 && !s.ever_optimized && !s.auto_optimize).then(|| {
        note(
            Rule::NeverFitted,
            format!(
                "You have {} reviews, enough for FSRS to learn how you remember.",
                crate::format::number(s.optimizable_reviews)
            ),
            link("/settings#fsrs", "Optimize"),
        )
    })
}

fn above_target(s: &Signals) -> Option<Advice> {
    let r = s.recall_30d.rate_over(200)?;
    (r >= s.target + 0.04).then(|| {
        note(
            Rule::AboveTarget,
            format!(
                "You remembered {}; you aim for {}. Optimizing lets FSRS space your questions further apart.",
                pct(r),
                pct(s.target)
            ),
            link("/settings#fsrs", "Optimize"),
        )
    })
}

fn odd_target(s: &Signals) -> Option<Advice> {
    let d = s.tags.iter().find(|d| {
        (d.target > 0.95 && !d.has_exam) || (d.target > 0.0 && d.target < 0.80)
    })?;
    let text = if d.target > 0.95 {
        format!(
            "Questions tagged {} aim for {}. Above 95% the reviews grow steeply, about twice those of 90%. Worth it before an exam, rarely otherwise.",
            d.tag,
            pct(d.target)
        )
    } else {
        format!(
            "Questions tagged {} aim for {}. Below 80% you forget so much that relearning costs more than it saves.",
            d.tag,
            pct(d.target)
        )
    };
    Some(note(
        Rule::OddTarget,
        text,
        link(format!("/tags/{}#settings", d.tag), "Change it"),
    ))
}

/// A tag with questions due that you left alone while studying others.
fn forgotten_tag(s: &Signals) -> Option<Advice> {
    if s.days_since_review.is_none_or(|d| d > 2) {
        return None;
    }
    let d = s
        .tags
        .iter()
        .filter(|d| d.due >= 10 && d.days_since_review.is_some_and(|n| n >= 14))
        .max_by_key(|d| (d.due, std::cmp::Reverse(&d.tag)))?;
    let weeks = d.days_since_review.unwrap_or(14) / 7;
    Some(note(
        Rule::ForgottenTag,
        format!(
            "Questions tagged {} waited {}; {} are due.",
            d.tag,
            count(weeks, "week"),
            crate::format::number(d.due)
        ),
        link(format!("/tags/{}", d.tag), "Open it"),
    ))
}

// ----- gathering the signals -----------------------------------------------

/// Answer times count up to this long; a card left open says nothing.
const MAX_ANSWER_MS: i64 = 60_000;
/// A pause this long between answers ends a session.
const SESSION_GAP_SECS: i64 = 10 * 60;

fn median(mut v: Vec<f64>) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    let mid = v.len() / 2;
    if v.len() % 2 == 1 {
        v.get(mid).copied()
    } else {
        Some(f64::midpoint(*v.get(mid - 1)?, *v.get(mid)?))
    }
}

/// Sessions from answers as (when answered, time on the card), oldest
/// first: each one's length in minutes, from the first card showing to the
/// last answer. A pause of ten minutes or more starts a new session.
pub fn session_lengths(answers: &[(i64, i64)]) -> Vec<f64> {
    let mut out = Vec::new();
    let mut start: Option<(i64, i64)> = None;
    for &(at, ms) in answers {
        // The card was on screen before it was answered.
        let shown = at - ms.clamp(0, crate::study::COUNTED_MAX_MS) / 1000;
        start = match start {
            Some((first, last)) if shown - last < SESSION_GAP_SECS => {
                Some((first, at))
            }
            Some((first, last)) => {
                out.push(num::i64_f64(last - first) / 60.0);
                Some((shown, at))
            }
            None => Some((shown, at)),
        };
    }
    if let Some((first, last)) = start {
        out.push(num::i64_f64(last - first) / 60.0);
    }
    out
}

/// What the home page has already looked up, so it isn't fetched twice.
pub struct Known<'a> {
    /// What Today counts over everything in reach.
    pub summary: &'a Summary,
    pub stats: &'a Stats,
    pub attention: &'a [Attention],
    pub overdue: i64,
}

impl App {
    /// Everything the coach would say, most important first.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn advice(&self, access: &Access) -> Result<Vec<Advice>> {
        let summary = self.summary(access, None).await?;
        let stats = self.stats(access, None).await?;
        let attention = self.attention(access, None).await?;
        let overdue = self.overdue(access).await?;
        let known = Known {
            summary: &summary,
            stats: &stats,
            attention: &attention,
            overdue,
        };
        self.advice_from(access, &known).await
    }

    /// The same, from what the caller already has. Rules put off with
    /// "Not now" stay out.
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn advice_from(
        &self,
        access: &Access,
        known: &Known<'_>,
    ) -> Result<Vec<Advice>> {
        Ok(advice_with(access, known, self.coach_reads(access).await?))
    }

    /// Everything the coach reads from the database, fetched at once, so a
    /// page can fetch it alongside its other data and then call
    /// [`advice_with`].
    ///
    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn coach_reads(&self, access: &Access) -> Result<CoachReads> {
        let user = &access.user;
        let clock = user.clock();
        let since = clock.day_start(clock.today() - Duration::days(41));
        let snoozed = async {
            let quiet: Vec<String> =
                sqlx::query_scalar("SELECT rule FROM coach_snoozes WHERE user_id = ? AND until > ?")
                    .bind(access.user_id())
                    .bind(crate::now())
                    .fetch_all(&self.db)
                    .await?;
            Ok::<_, crate::error::AppError>(quiet)
        };
        let confidence = async {
            if user.confidence_check {
                self.confidence(access, None).await.map(Some)
            } else {
                Ok(None)
            }
        };
        let (snoozed, rows, optimizable_reviews, confidence) = tokio::try_join!(
            snoozed,
            self.coach_rows(access, since, clock.now),
            self.optimizable_reviews(access),
            confidence,
        )?;
        Ok(CoachReads { snoozed, rows, optimizable_reviews, confidence })
    }

    /// "Not now": the rule stays quiet for three days.
    ///
    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `Internal` if the database fails.
    pub async fn snooze_advice(
        &self,
        access: &Access,
        rule: Rule,
    ) -> Result<()> {
        access.require_write()?;
        sqlx::query(
            "INSERT INTO coach_snoozes (user_id, rule, until) VALUES (?, ?, ?)
             ON CONFLICT (user_id, rule) DO UPDATE SET until = excluded.until",
        )
        .bind(access.user_id())
        .bind(rule.as_str())
        .bind(crate::now() + SNOOZE_SECS)
        .execute(&self.db)
        .await?;
        Ok(())
    }

    /// # Errors
    ///
    /// `Internal` if the database fails.
    pub async fn signals(
        &self,
        access: &Access,
        known: &Known<'_>,
    ) -> Result<Signals> {
        Ok(signals_with(access, known, self.coach_reads(access).await?))
    }

    /// The rows the coach reads: answers from `since` on, and each tag in
    /// reach with its questions as they are at `now`.
    async fn coach_rows(
        &self,
        access: &Access,
        since: i64,
        now: i64,
    ) -> Result<Rows> {
        // Six weeks of answers: recall now and before, pace, sessions.
        let answers = self.answers_since(access, since);
        let today = access.user.clock().today().format("%Y-%m-%d").to_string();
        // Per tag: due now (before catch-up mode holds some back), new
        // left, the nearest exam of those new, aims, the last review. A
        // tag whose questions all rest (a paused tag) is left out.
        let tags = sqlx::query_as::<_, TagRow>(concat!(
            "SELECT t.tag,
                 COALESCE(SUM(c.suspended = 0 AND c.state != 0 AND c.due <= ?2), 0) AS due,
                 COALESCE(SUM(c.suspended = 0 AND c.state = 0), 0) AS new_left,
                 MIN(CASE WHEN c.suspended = 0 AND c.state = 0 AND c.exam_date >= ?3 THEN c.exam_date END) AS exam,
                 MAX(c.exam_date IS NOT NULL) AS has_exam,
                 AVG(c.desired_retention) AS target,
                 MAX((SELECT MAX(r.reviewed_at) FROM review_log r
                      WHERE r.card_id = c.id AND r.rating > 0 AND r.source != 'import')) AS last
             FROM card_tags t JOIN cards c ON c.id = t.card_id
             WHERE c.user_id = ?1 AND ",
            card_in!("c.id", "4"),
            " GROUP BY t.tag HAVING SUM(c.suspended = 0) > 0 ORDER BY t.tag"
        ))
        .bind(access.user_id())
        .bind(now)
        .bind(today)
        .bind(access.scope_json())
        .fetch_all(&self.db);
        let card_tags = sqlx::query_scalar::<_, Json<Vec<(i64, String)>>>(
            "SELECT json_group_array(json_array(t.card_id, t.tag))
             FROM card_tags t JOIN cards c ON c.id = t.card_id WHERE c.user_id = ?",
        )
        .bind(access.user_id())
        .fetch_one(&self.db);
        // First looks of the last week: time on cards with no answer.
        let looks = sqlx::query_as::<_, (i64, i64)>(concat!(
            "SELECT first_look_at, first_look_ms FROM cards c
             WHERE user_id = ?1 AND first_look_at >= ?2 AND first_look_ms IS NOT NULL AND ",
            card_in!("c.id", "3")
        ))
        .bind(access.user_id())
        .bind(now - 8 * 86_400)
        .bind(access.scope_json())
        .fetch_all(&self.db);
        let (answers, tags, Json(card_tags), looks) = tokio::try_join!(
            answers,
            async { Ok(tags.await?) },
            async { Ok(card_tags.await?) },
            async { Ok(looks.await?) }
        )?;
        let mut by_card: HashMap<i64, Vec<String>> = HashMap::new();
        for (card, tag) in card_tags {
            by_card.entry(card).or_default().push(tag);
        }
        Ok(Rows { answers, tags, card_tags: by_card, looks })
    }
}

/// What the coach reads from the database (see `App::coach_reads`).
pub struct CoachReads {
    snoozed: Vec<String>,
    rows: Rows,
    optimizable_reviews: i64,
    confidence: Option<crate::study::Confidence>,
}

/// The coach's notes from what is known and what was read, most important
/// first. Rules put off with "Not now" stay out. No database.
pub fn advice_with(
    access: &Access,
    known: &Known<'_>,
    reads: CoachReads,
) -> Vec<Advice> {
    let snoozed = reads.snoozed.clone();
    let mut notes = advise(&signals_with(access, known, reads));
    notes.retain(|n| !snoozed.iter().any(|q| q == n.rule.as_str()));
    notes
}

/// The signals the rules read. No database.
fn signals_with(
    access: &Access,
    known: &Known<'_>,
    reads: CoachReads,
) -> Signals {
    let CoachReads { rows, optimizable_reviews, confidence, .. } = reads;
    let user = &access.user;
    let clock = user.clock();
    let today = clock.today();

    let ago = |at: i64| (today - clock.date_of(at)).num_days();

    let Rows { answers, tags, card_tags, looks } = rows;
    let mut s = Signals {
        hour: chrono::DateTime::from_timestamp(clock.now, 0)
            .map_or(12, |t| t.with_timezone(&clock.tz).hour()),
        quiet: crate::study::quiet_until(user, clock.now).is_some(),
        reviews_today: known.stats.reviews_today,
        overdue: known.overdue,
        catch_up: user.catch_up,
        new_per_day: user.new_per_day,
        breaks_on: user.session_minutes != 0,
        next_days: known
            .stats
            .forecast
            .iter()
            .skip(1)
            .take(7)
            .map(|(_, n)| *n)
            .collect(),
        leeches: num::usize_i64(
            known
                .attention
                .iter()
                .filter(|a| a.flags.iter().any(|f| f.kind == Kind::Leech))
                .count(),
        ),
        optimizable_reviews,
        ever_optimized: user.optimized_at.is_some()
            || user.fsrs_params_updated_at.is_some(),
        auto_optimize: user.auto_optimize,
        days_since_review: answers.last().map(|r| ago(r.reviewed_at)),
        ..Default::default()
    };
    s.other_flags = num::usize_i64(known.attention.len()) - s.leeches;
    if let Some(c) = confidence {
        s.sure = Some(Recall { reviews: c.sure, remembered: c.sure_recalled });
    }
    let mut tally =
        Tally::of(&answers, ago, &card_tags, user.desired_retention);
    tally.add_looks(looks, |at| ago(at) < 7);
    tally.add_to(&mut s, clock.start_of_today(), user.desired_retention);
    s.tags = tag_signals(&tags, &tally, known, today, ago);
    s.due_today = known.summary.due_total();
    s.minutes_due = known.stats.minutes_for(s.due_today);
    s
}

/// What `App::coach_rows` reads.
struct Rows {
    answers: Vec<Answer>,
    tags: Vec<TagRow>,
    /// The tags of each card.
    card_tags: HashMap<i64, Vec<String>>,
    /// First looks of the last week: when, and their time.
    looks: Vec<(i64, i64)>,
}

/// One tag with its questions, as `App::coach_rows` reads it.
#[derive(sqlx::FromRow)]
struct TagRow {
    tag: String,
    /// Due now, before catch-up mode's cap.
    due: i64,
    new_left: i64,
    /// The nearest exam date of its new questions, today or later.
    exam: Option<chrono::NaiveDate>,
    has_exam: bool,
    target: f64,
    last: Option<i64>,
}

/// What six weeks of answers add up to, counted without the database.
#[derive(Default)]
struct Tally {
    /// Answers on each of the last 14 days, today first.
    per_day: [i64; 14],
    reviews_7: i64,
    /// The new cards started in the last 7 days, in all and per tag.
    new_7d: HashSet<i64>,
    new_7d_tag: HashMap<String, HashSet<i64>>,
    recall_30d: Recall,
    recall_recent: Recall,
    recall_before: Recall,
    recall_tag: HashMap<String, Recall>,
    /// The aims of the questions behind each of the 30 days' reviews, summed.
    target_sum: f64,
    /// When each answer of the last 7 days came, and how long it took.
    answers_7d: Vec<(i64, i64)>,
    seconds_7d: Vec<f64>,
    /// The oldest answer's age in days.
    first_ago: Option<i64>,
}

impl Tally {
    /// `ago` gives an answer's age in days; `card_tags` each card's tags;
    /// `aim` the aim of an answer whose card is gone.
    fn of(
        answers: &[Answer],
        ago: impl Fn(i64) -> i64,
        card_tags: &HashMap<i64, Vec<String>>,
        aim: f64,
    ) -> Self {
        let mut t = Self {
            first_ago: answers.first().map(|r| ago(r.reviewed_at)),
            ..Self::default()
        };
        let tags_of = |r: &Answer| {
            card_tags.get(&r.card_id).map_or(&[][..], Vec::as_slice)
        };
        for r in answers {
            let ago = ago(r.reviewed_at);
            if let Some(day) =
                usize::try_from(ago).ok().and_then(|a| t.per_day.get_mut(a))
            {
                *day += 1;
            }
            if ago < 7 {
                t.reviews_7 += 1;
                t.answers_7d.push((r.reviewed_at, r.duration_ms.unwrap_or(0)));
                if let Some(ms) =
                    r.duration_ms.filter(|ms| *ms > 0 && r.measured)
                {
                    t.seconds_7d
                        .push(num::i64_f64(ms.min(MAX_ANSWER_MS)) / 1000.0);
                }
                if r.state_before == CardState::New {
                    t.new_7d.insert(r.card_id);
                    for tag in tags_of(r) {
                        t.new_7d_tag
                            .entry(tag.clone())
                            .or_default()
                            .insert(r.card_id);
                    }
                }
            }
            if r.state_before != CardState::Review {
                continue;
            }
            let ok = i64::from(r.rating > 1);
            let add = |c: &mut Recall| {
                c.reviews += 1;
                c.remembered += ok;
            };
            if ago < 30 {
                add(&mut t.recall_30d);
                for tag in tags_of(r) {
                    add(t.recall_tag.entry(tag.clone()).or_default());
                }
                t.target_sum += r.aim.unwrap_or(aim);
            }
            add(if ago < 14 {
                &mut t.recall_recent
            } else {
                &mut t.recall_before
            });
        }
        t
    }

    /// Sessions hold first looks too: (when, time on the card), those
    /// that `keep` keeps by time.
    fn add_looks(
        &mut self,
        looks: Vec<(i64, i64)>,
        keep: impl Fn(i64) -> bool,
    ) {
        self.answers_7d.extend(looks.into_iter().filter(|&(at, _)| keep(at)));
        self.answers_7d.sort_unstable();
    }

    /// Fills in the signals that come from the answers alone.
    /// `aim` is what new questions aim for, the target before any review.
    fn add_to(&self, s: &mut Signals, start_today: i64, aim: f64) {
        let study_days: Vec<f64> = self
            .per_day
            .iter()
            .filter(|n| **n > 0)
            .map(|n| num::i64_f64(*n))
            .collect();
        s.study_days_14 = num::usize_i64(study_days.len());
        s.usual_per_day = median(study_days).unwrap_or(0.0);
        s.days_studied_7 = num::usize_i64(
            self.per_day.iter().take(7).filter(|n| **n > 0).count(),
        );
        s.reviews_7 = self.reviews_7;
        // The six weeks read start 41 days back: an older first answer
        // could lie before them.
        s.first_answer_ago = self.first_ago.filter(|a| *a < 41);
        s.new_started_7d = num::usize_i64(self.new_7d.len());
        s.answer_seconds = (self.seconds_7d.len() >= 20)
            .then(|| median(self.seconds_7d.clone()))
            .flatten();
        // Today's session may still be going; only whole ones count.
        let whole: Vec<(i64, i64)> = self
            .answers_7d
            .iter()
            .copied()
            .filter(|(at, _)| *at < start_today)
            .collect();
        let sessions = session_lengths(&whole);
        s.session_minutes =
            (sessions.len() >= 3).then(|| median(sessions)).flatten();
        (s.recall_30d, s.recall_recent, s.recall_before) =
            (self.recall_30d, self.recall_recent, self.recall_before);
        s.target = if s.recall_30d.reviews > 0 {
            self.target_sum / num::i64_f64(s.recall_30d.reviews)
        } else {
            aim
        };
    }
}

/// One signal per tag in use; a paused tag was set aside on purpose, so
/// the coach leaves it be (`App::coach_rows` leaves it out).
fn tag_signals(
    rows: &[TagRow],
    tally: &Tally,
    known: &Known<'_>,
    today: chrono::NaiveDate,
    ago: impl Fn(i64) -> i64,
) -> Vec<TagSignal> {
    let mut flagged: HashMap<&str, i64> = HashMap::new();
    for a in known.attention {
        for t in &a.card.tags {
            *flagged.entry(t.as_str()).or_default() += 1;
        }
    }
    rows.iter()
        .map(|r| TagSignal {
            tag: r.tag.clone(),
            has_exam: r.has_exam,
            recall: tally.recall_tag.get(&r.tag).copied().unwrap_or_default(),
            target: r.target,
            due: r.due,
            new_left: r.new_left,
            new_started_7d: tally
                .new_7d_tag
                .get(&r.tag)
                .map_or(0, |c| num::usize_i64(c.len())),
            exam_in_days: r
                .exam
                .map(|e| (e - today).num_days())
                .filter(|n| *n >= 0),
            days_since_review: r.last.map(&ago),
            flagged: flagged.get(r.tag.as_str()).copied().unwrap_or(0),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(s: &Signals) -> Vec<Rule> {
        advise(s).into_iter().map(|a| a.rule).collect()
    }

    fn first(s: &Signals) -> Option<Rule> {
        advise(s).first().map(|a| a.rule)
    }

    /// A steady learner: 100 reviews on each of the last fourteen days, on
    /// target, nothing wrong.
    fn steady() -> Signals {
        Signals {
            hour: 10,
            due_today: 100,
            minutes_due: 20,
            reviews_today: 40,
            usual_per_day: 100.0,
            study_days_14: 14,
            new_started_7d: 35,
            session_minutes: Some(20.0),
            answer_seconds: Some(8.0),
            days_since_review: Some(1),
            days_studied_7: 7,
            reviews_7: 700,
            next_days: vec![100; 7],
            recall_30d: Recall { reviews: 2000, remembered: 1800 },
            target: 0.9,
            recall_recent: Recall { reviews: 900, remembered: 810 },
            recall_before: Recall { reviews: 1100, remembered: 990 },
            optimizable_reviews: 5000,
            ever_optimized: true,
            tags: vec![TagSignal {
                tag: "spanish".into(),
                recall: Recall { reviews: 2000, remembered: 1800 },
                target: 0.9,
                due: 100,
                new_left: 500,
                new_started_7d: 35,
                days_since_review: Some(1),
                ..Default::default()
            }],
            new_per_day: 20,
            ..Default::default()
        }
    }

    #[test]
    fn a_steady_learner_hears_nothing() {
        assert_eq!(rules(&steady()), vec![]);
    }

    #[test]
    fn a_new_user_hears_nothing() {
        assert_eq!(rules(&Signals::default()), vec![]);
    }

    #[test]
    fn rules_parse_back() {
        for r in Rule::ALL {
            assert_eq!(Rule::parse(r.as_str()), Some(r));
        }
        assert_eq!(Rule::parse("nope"), None);
    }

    #[test]
    fn the_order_is_fixed() {
        let mut sorted = Rule::ALL;
        sorted.sort();
        assert_eq!(sorted, Rule::ALL);
    }

    #[test]
    fn exam_needs_more_new_questions_than_the_daily_count_allows() {
        let mut s = steady();
        s.tags[0].exam_in_days = Some(12);
        s.tags[0].new_left = 300;
        let a = advise(&s);
        assert_eq!(a[0].rule, Rule::ExamClose);
        assert!(a[0].text.contains("30 new questions a day"), "{}", a[0].text);
        // Enough time at the daily count: nothing to say.
        s.tags[0].new_left = 100;
        assert_eq!(first(&s), None);
        // Far away: nothing either.
        s.tags[0].new_left = 1000;
        s.tags[0].exam_in_days = Some(40);
        assert_eq!(first(&s), None);
    }

    #[test]
    fn exam_in_the_last_days_stops_new_cards() {
        let mut s = steady();
        s.tags[0].exam_in_days = Some(2);
        let a = advise(&s);
        assert_eq!(a[0].rule, Rule::ExamClose);
        assert!(
            a[0].text.contains("in 2 days")
                && a[0].text.contains("Stop new questions")
        );
        s.tags[0].exam_in_days = Some(0);
        assert!(advise(&s)[0].text.contains("is today"));
    }

    #[test]
    fn pile_up_offers_catch_up() {
        let mut s = steady();
        s.overdue = 450;
        let a = advise(&s);
        assert_eq!(a[0].rule, Rule::PileUp);
        assert_eq!(a[0].catch_up_toggle, Some(true));
        assert!(a[0].text.contains("about 5 days"), "{}", a[0].text);
        // Two days of work or less is no pile-up.
        s.overdue = 180;
        assert_eq!(first(&s), None);
        // Already catching up: no pile-up note, and not caught up yet.
        s.overdue = 450;
        s.catch_up = true;
        assert_eq!(first(&s), None);
        s.overdue = 10;
        assert_eq!(first(&s), Some(Rule::CaughtUp));
    }

    #[test]
    fn late_only_with_real_work_and_outside_quiet_hours() {
        let mut s = steady();
        s.hour = 23;
        assert_eq!(first(&s), Some(Rule::Late));
        s.hour = 3;
        assert_eq!(first(&s), Some(Rule::Late));
        s.hour = 4;
        assert_eq!(first(&s), None);
        s.hour = 23;
        s.minutes_due = 10;
        assert_eq!(first(&s), None);
        s.minutes_due = 30;
        s.quiet = true;
        assert_eq!(first(&s), None);
    }

    #[test]
    fn one_leech_counts_but_one_long_card_does_not() {
        let mut s = steady();
        s.other_flags = 2;
        assert_eq!(first(&s), None);
        s.other_flags = 5;
        assert_eq!(first(&s), Some(Rule::Leeches));
        s.other_flags = 0;
        s.leeches = 1;
        let a = advise(&s);
        assert_eq!(a[0].rule, Rule::Leeches);
        assert!(a[0].text.starts_with("1 question is"));
    }

    fn two_tags() -> Signals {
        let mut s = steady();
        let mut french = s.tags[0].clone();
        french.tag = "french".into();
        french.recall = Recall { reviews: 200, remembered: 160 };
        french.new_started_7d = 0;
        s.tags.push(french);
        s.recall_30d = Recall { reviews: 2200, remembered: 1960 };
        s
    }

    #[test]
    fn one_lagging_tag_is_named_with_its_cause() {
        let mut s = two_tags();
        s.tags[1].flagged = 4;
        s.other_flags = 4;
        let a = advise(&s);
        assert_eq!(a[0].rule, Rule::TagLags);
        assert!(
            a[0].text.starts_with(
                "Questions tagged french: you remembered 80%, you aim for 90%. 4 questions"
            ),
            "{}",
            a[0].text
        );
        // With the leech note above it, the tag note names another cause.
        s.leeches = 1;
        let a = advise(&s);
        assert_eq!(a[1].rule, Rule::TagLags);
        assert!(!a[1].text.contains("keep slipping"), "{}", a[1].text);
        s.leeches = 0;
        // Too few reviews with that tag: nothing.
        s.tags[1].recall = Recall { reviews: 20, remembered: 10 };
        assert_eq!(first(&s), None);
    }

    #[test]
    fn a_single_short_tag_is_below_target() {
        let mut s = steady();
        s.recall_30d = Recall { reviews: 2000, remembered: 1600 };
        s.tags[0].recall = s.recall_30d;
        s.new_started_7d = 0;
        assert_eq!(first(&s), Some(Rule::BelowTarget));
    }

    #[test]
    fn short_everywhere_is_below_target_not_one_tag() {
        let mut s = two_tags();
        s.tags[0].recall = Recall { reviews: 2000, remembered: 1600 };
        s.recall_30d = Recall { reviews: 2200, remembered: 1760 };
        assert_eq!(first(&s), Some(Rule::BelowTarget));
    }

    #[test]
    fn below_target_names_the_likely_cause() {
        let mut s = steady();
        s.recall_30d = Recall { reviews: 1000, remembered: 800 };
        s.tags[0].recall = Recall::default();
        // 35 new cards in 7 days against a limit of 20: not many.
        let a = advise(&s);
        assert_eq!(a[0].rule, Rule::BelowTarget);
        assert!(a[0].text.contains("Questions that ask less"), "{}", a[0].text);
        // Close to the limit every day: too many new cards.
        s.new_started_7d = 140;
        assert!(advise(&s)[0].text.contains("Many new questions"));
        // Never fitted with plenty of reviews: optimize.
        s.new_started_7d = 0;
        s.ever_optimized = false;
        assert_eq!(advise(&s)[0].link.as_ref().unwrap().href, "/settings#fsrs");
        // Too little data: silence.
        s.recall_30d = Recall { reviews: 30, remembered: 10 };
        assert!(!rules(&s).contains(&Rule::BelowTarget));
    }

    #[test]
    fn sliding_compares_two_windows() {
        let mut s = steady();
        s.recall_before = Recall { reviews: 400, remembered: 364 };
        s.recall_recent = Recall { reviews: 200, remembered: 168 };
        let a = advise(&s);
        assert_eq!(a[0].rule, Rule::Sliding);
        assert!(
            a[0].text.starts_with("Your recall dropped from 91% to 84%"),
            "{}",
            a[0].text
        );
        s.recall_recent = Recall { reviews: 30, remembered: 10 };
        assert_eq!(first(&s), None);
    }

    #[test]
    fn too_sure_only_with_the_sure_check() {
        let mut s = steady();
        s.sure = Some(Recall { reviews: 120, remembered: 100 });
        let a = advise(&s);
        assert_eq!(a[0].rule, Rule::TooSure);
        assert!(a[0].text.contains("1 in 6"), "{}", a[0].text);
        s.sure = Some(Recall { reviews: 120, remembered: 110 });
        assert_eq!(first(&s), None);
    }

    #[test]
    fn a_wave_ahead_from_new_cards() {
        let mut s = steady();
        s.next_days = vec![140; 7];
        let a = advise(&s);
        assert_eq!(a[0].rule, Rule::WaveComing);
        assert!(a[0].text.contains("about 140 reviews a day, 40 more"));
        // Without new cards it is no wave to stop.
        s.new_started_7d = 0;
        s.tags[0].new_started_7d = 0;
        assert_eq!(first(&s), None);
    }

    #[test]
    fn a_new_learner_is_measured_over_the_days_since_starting() {
        // Started three days ago and studied on all three: no "few days".
        let mut s = steady();
        s.days_studied_7 = 3;
        s.reviews_7 = 300;
        s.first_answer_ago = Some(2);
        assert_eq!(first(&s), None);
        // 98 new cards in three days is 33 a day, not 14.
        let mut s = steady();
        s.new_started_7d = 98;
        assert_eq!(first(&s), None);
        s.first_answer_ago = Some(2);
        assert_eq!(first(&s), Some(Rule::TooFast));
        assert!(advise(&s)[0].text.contains("about 33 new questions a day"));
    }

    #[test]
    fn too_fast_is_ten_reviews_per_new_card() {
        let mut s = steady();
        s.new_started_7d = 140; // 20 a day: 200 reviews against 100 usual
        assert_eq!(first(&s), Some(Rule::TooFast));
        s.new_started_7d = 98; // 14 a day: 140, under 150
        assert_eq!(first(&s), None);
        // Not enough study days for a usual pace.
        s.new_started_7d = 140;
        s.study_days_14 = 5;
        assert!(!rules(&s).contains(&Rule::TooFast));
    }

    #[test]
    fn heavy_day() {
        let mut s = steady();
        s.due_today = 160;
        s.minutes_due = 35;
        assert_eq!(first(&s), Some(Rule::HeavyDay));
        s.minutes_due = 25;
        assert_eq!(first(&s), None);
    }

    #[test]
    fn welcome_back_without_blame() {
        let mut s = steady();
        s.days_since_review = Some(4);
        let a = advise(&s);
        assert_eq!(a[0].rule, Rule::BackAfterGap);
        assert!(a[0].text.starts_with(
            "Welcome back. 100 questions waited for you, about 20 minutes."
        ));
    }

    #[test]
    fn habits() {
        let mut s = steady();
        s.days_studied_7 = 3;
        s.reviews_7 = 300;
        assert_eq!(first(&s), Some(Rule::FewDays));

        let mut s = steady();
        s.session_minutes = Some(60.0);
        assert_eq!(first(&s), Some(Rule::LongSittings));
        s.breaks_on = true;
        assert_eq!(first(&s), None);

        let mut s = steady();
        s.answer_seconds = Some(25.0);
        assert_eq!(first(&s), Some(Rule::SlowAnswers));
    }

    #[test]
    fn setup() {
        let mut s = steady();
        s.ever_optimized = false;
        assert_eq!(first(&s), Some(Rule::NeverFitted));
        s.auto_optimize = true;
        assert_eq!(first(&s), None);

        let mut s = steady();
        s.recall_30d = Recall { reviews: 1000, remembered: 950 };
        s.tags[0].recall = s.recall_30d;
        assert_eq!(first(&s), Some(Rule::AboveTarget));

        // A tag's questions aiming oddly high or low, by their average
        // aim; recall is kept at the aim, so nothing else speaks.
        let mut s = steady();
        s.tags[0].target = 0.97;
        s.tags[0].recall = Recall { reviews: 2000, remembered: 1940 };
        s.recall_30d = s.tags[0].recall;
        s.target = 0.97;
        assert_eq!(first(&s), Some(Rule::OddTarget));
        assert!(
            advise(&s)[0]
                .text
                .starts_with("Questions tagged spanish aim for 97%.")
        );
        s.tags[0].has_exam = true;
        assert_eq!(first(&s), None);
        s.tags[0].target = 0.75;
        s.target = 0.75;
        s.tags[0].recall = Recall { reviews: 2000, remembered: 1500 };
        s.recall_30d = s.tags[0].recall;
        assert_eq!(first(&s), Some(Rule::OddTarget));
    }

    #[test]
    fn a_forgotten_tag() {
        let mut s = two_tags();
        s.tags[1].recall = s.tags[0].recall;
        s.recall_30d = Recall { reviews: 4000, remembered: 3600 };
        s.tags[1].days_since_review = Some(21);
        s.tags[1].due = 120;
        let a = advise(&s);
        assert_eq!(a[0].rule, Rule::ForgottenTag);
        assert_eq!(
            a[0].text,
            "Questions tagged french waited 3 weeks; 120 are due."
        );
        // Away from everything: welcome back speaks instead.
        s.days_since_review = Some(5);
        assert!(!rules(&s).contains(&Rule::ForgottenTag));
    }

    #[test]
    fn urgent_beats_tuning() {
        let mut s = steady();
        s.ever_optimized = false;
        s.hour = 23;
        s.leeches = 2;
        assert_eq!(
            rules(&s),
            vec![Rule::Late, Rule::Leeches, Rule::NeverFitted]
        );
    }

    #[test]
    fn notes_never_use_dashes() {
        let mut s = two_tags();
        s.hour = 23;
        s.overdue = 900;
        s.leeches = 3;
        s.tags[0].exam_in_days = Some(10);
        s.tags[1].flagged = 2;
        s.sure = Some(Recall { reviews: 100, remembered: 70 });
        for a in advise(&s) {
            assert!(
                !a.text.contains('—') && !a.text.contains(" - "),
                "{}",
                a.text
            );
        }
    }
    #[test]
    fn first_looks_join_the_sessions() {
        let mut t = Tally {
            answers_7d: vec![(100, 5_000), (700, 5_000)],
            ..Tally::default()
        };
        // The look at 50 is too old.
        t.add_looks(vec![(400, 9_000), (50, 1)], |at| at >= 100);
        assert_eq!(t.answers_7d, [(100, 5_000), (400, 9_000), (700, 5_000)]);
    }

    #[test]
    fn sessions_split_at_ten_minute_pauses() {
        let t = 1_000_000;
        // Two answers a minute apart, the first after 10 s on its card,
        // then a long pause, then one more.
        let s = session_lengths(&[
            (t, 10_000),
            (t + 60, 30_000),
            (t + 3600, 5_000),
        ]);
        assert_eq!(s.len(), 2);
        assert!((s[0] - 70.0 / 60.0).abs() < 0.01, "{s:?}");
        assert!((s[1] - 5.0 / 60.0).abs() < 0.01, "{s:?}");
        // A card left open for an hour counts as five minutes.
        assert!((session_lengths(&[(t, 3_600_000)])[0] - 5.0).abs() < 0.01);
        // Nine minutes between answers, but the second card took four of
        // them: one session.
        assert_eq!(session_lengths(&[(t, 0), (t + 540, 240_000)]).len(), 1);
        assert_eq!(session_lengths(&[(t, 0), (t + 830, 240_000)]).len(), 1);
        assert_eq!(session_lengths(&[(t, 0), (t + 900, 240_000)]).len(), 2);
        assert_eq!(session_lengths(&[]), [] as [f64; 0]);
    }

    #[test]
    fn medians() {
        assert_eq!(median(vec![]), None);
        assert_eq!(median(vec![3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median(vec![4.0, 1.0, 2.0, 3.0]), Some(2.5));
    }
}

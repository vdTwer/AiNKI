//! The Stats page and its charts.

use crate::service::Stats;
#[allow(
    clippy::wildcard_imports,
    reason = "a page sees the shared web plumbing and its sibling pages, as when they were one file"
)]
use crate::web::*;

#[derive(Deserialize)]
pub(crate) struct StatsQuery {
    pub(crate) deck: Option<i64>,
    /// "week" (the default), "month" or "year".
    pub(crate) range: Option<String>,
}

/// Everything the Stats page shows, for all decks or one.
pub(crate) struct StatsPage {
    pub(crate) deck: Option<Deck>,
    pub(crate) s: Stats,
    pub(crate) cal: crate::tuning::Calibration,
    pub(crate) sure: study::Confidence,
    pub(crate) retention: Vec<insight::DeckRetention>,
    /// The week ahead, with the cards that come back after you study them.
    pub(crate) outlook: Outlook,
    /// What studying asks for today, as on Home.
    pub(crate) total_due: i64,
    /// The answers of the chosen stretch, against the one before.
    pub(crate) period: crate::service::Period,
    /// The decks shown, with their aims.
    pub(crate) decks: Vec<(Deck, f64)>,
}

impl StatsPage {
    async fn load(
        app: &App,
        access: &Access,
        deck: Option<i64>,
        days: i64,
    ) -> Result<Self, AppError> {
        let the_deck = async {
            match deck {
                Some(id) => app.deck(access, id).await.map(Some),
                None => Ok(None),
            }
        };
        let active: Vec<_> = app
            .deck_summaries(access)
            .await?
            .into_iter()
            .filter(|d| {
                d.deck.status != DeckStatus::Archived
                    && deck.is_none_or(|id| id == d.deck.id)
            })
            .collect();
        // The forecast is mostly arithmetic on its own thread, so it reads
        // first and then runs while the other reads wait on the database.
        let (outlook, the_deck, s, cal, sure, retention, period, presets) = tokio::try_join!(
            app.outlook(access, &active),
            the_deck,
            app.stats(access, deck),
            app.calibration(access, deck),
            app.confidence(access, deck),
            app.deck_retention(access),
            app.period(access, deck, days),
            app.list_presets(access),
        )?;
        let total_due =
            active.iter().map(crate::service::DeckSummary::due_total).sum();
        let retention = retention
            .into_iter()
            .filter(|d| d.reviews > 0 && deck.is_none_or(|id| id == d.deck_id))
            .collect();
        let decks = active
            .iter()
            .map(|d| {
                let aim = presets
                    .iter()
                    .find(|p| p.id == d.deck.preset_id)
                    .map_or(0.9, |p| p.desired_retention);
                (d.deck.clone(), aim)
            })
            .collect();
        Ok(Self {
            deck: the_deck,
            s,
            cal,
            sure,
            retention,
            outlook,
            total_due,
            period,
            decks,
        })
    }

    /// A deck's aim (desired retention).
    fn aim_of(&self, deck_id: i64) -> f64 {
        self.decks
            .iter()
            .find(|(d, _)| d.id == deck_id)
            .map_or(0.9, |(_, aim)| *aim)
    }

    /// The aim the stretch's recall answers to: each deck's aim, weighted
    /// by its answers when due.
    fn aim(&self) -> Option<f64> {
        let due = &self.period.due;
        let n: i64 = due.iter().map(|d| d.reviews).sum();
        (n > 0).then(|| {
            due.iter()
                .map(|d| self.aim_of(d.deck_id) * num::i64_f64(d.reviews))
                .sum::<f64>()
                / num::i64_f64(n)
        })
    }
}

pub(crate) async fn stats_page(
    State(app): State<AppState>,
    user: WebUser,
    Flash(msg): Flash,
    Query(q): Query<StatsQuery>,
) -> WebResult {
    let range = match q.range.as_deref() {
        Some("month") => "month",
        Some("year") => "year",
        _ => "week",
    };
    let days = match range {
        "month" => 30,
        "year" => 364,
        _ => 7,
    };
    let d = StatsPage::load(&app, &user.access(), q.deck, days).await?;
    let u = &user.0;
    let deck_q = q.deck.map_or_else(String::new, |id| format!("deck={id}&"));
    let body = html! {
        (flash(msg.as_deref()))
        @if let Some(deck) = &d.deck { p.crumb { a href=(format!("/decks/{}", deck.id)) { (deck_plain(&deck.name)) } " /" } }
        div.stats-head {
            h1 { "Stats" }
            nav.ranges aria-label="Stretch" {
                @for (v, l) in [("week", "Week"), ("month", "Month"), ("year", "Year")] {
                    a href=(format!("/stats?{deck_q}range={v}")) aria-current=[(range == v).then_some("page")] { (l) }
                }
            }
        }
        (stats_facts(&d, range))
        div.stats-grid {
            (reviews_chart(u, &d)) (week_chart(u, &d)) (recall_by_deck(&d)) (sure_chart(&d)) (time_chart(&d)) (cards_chart(&d))
        }
        // The exact numbers, folded under the charts.
        details.numbers {
            summary { "All the numbers" }
            (numbers_today(&d)) (numbers_retention(&d)) (numbers_cards(&d)) (numbers_model(&d))
            (numbers_sure(&d))
        }
    };
    Ok(layout_in(Nav::Stats, "Stats", Some(u), body).into_response())
}

/// "3h 12m", "27m", "40s".
fn duration_words(ms: i64) -> String {
    let m = ms / 60_000;
    if m >= 60 {
        format!("{}h {}m", m / 60, m % 60)
    } else if m > 0 {
        format!("{m}m")
    } else {
        format!("{}s", ms / 1000)
    }
}

fn stats_facts(d: &StatsPage, range: &str) -> Markup {
    let p = &d.period;
    let change = (p.comparable && p.previous > 0).then(|| {
        num::f64_i64(
            ((num::i64_f64(p.reviews) / num::i64_f64(p.previous) - 1.0)
                * 100.0)
                .round(),
        )
    });
    // Each "this week" goes back only as far as its data does.
    let since = |d: Option<chrono::NaiveDate>| {
        d.map(|d| format!("since {}", d.format("%-d %b")))
    };
    let span = since(p.since).unwrap_or_else(|| format!("this {range}"));
    // Time per day over the days time was measured on.
    let per_day = (p.timed_days > 0).then(|| {
        num::f64_i64(
            (num::i64_f64(p.ms) / num::i64_f64(p.timed_days) / 60_000.0)
                .round(),
        )
    });
    let time_note = match per_day {
        None => "not measured".to_string(),
        Some(0) => "under a minute a day".to_string(),
        Some(m) => format!("{m} min a day"),
    };
    let time_note = match since(p.timed_since) {
        Some(s) => format!("{time_note} {s}"),
        None => time_note,
    };
    let recall = p.recall();
    let aim = d.aim();
    html! {
        dl.facts4 {
            div.recall {
                dt data-tip=(format!("Learned questions you remembered when they came due, {span}: {} of {}.", format::number(recall.recalled), format::number(recall.reviews))) { "Recall" }
                dd { (format::percent(recall.share())) }
                @match aim {
                    Some(a) => { dd.note { "aim " (format::percent(Some(a))) } },
                    None => { dd.note { "nothing due yet" } },
                }
            }
            div {
                dt { "Reviews" }
                dd { (format::number(p.reviews)) }
                dd.note {
                    @match change {
                        Some(c) => { (if c >= 0 { "+" } else { "" }) (c) "% on last " (range) },
                        None => { (span) },
                    }
                }
            }
            div {
                dt { "Time" }
                dd { (duration_words(p.ms)) }
                dd.note data-tip="Time on questions, as measured, divided over the days since it was first measured." { (time_note) }
            }
            div {
                dt data-tip="Days in a row with at least one review." { "Streak" }
                dd { (d.s.streak_days) }
                dd.note { (format::plural(d.s.streak_days, "day")) " in a row" }
            }
        }
    }
}

fn reviews_chart(user: &User, d: &StatsPage) -> Markup {
    let p = &d.period;
    let bars = &p.bars;
    let most = bars.iter().map(|(_, n)| *n).max().unwrap_or(0).max(1);
    let avg = num::i64_f64(p.reviews) / num::i64_f64(p.active_days.max(1));
    let avg =
        if avg < 10.0 { format!("{avg:.1}") } else { format!("{avg:.0}") };
    let clock = user.clock();
    let weekly = p.bar_days > 1;
    // The bars go back to the first review, not to days before it.
    let title = match p.since {
        Some(d) => format!("Reviews since {}", d.format("%-d %b")),
        None if weekly => format!("Reviews, last {} weeks", bars.len()),
        None => format!("Reviews, last {} days", bars.len()),
    };
    let label = |day: chrono::NaiveDate| {
        if weekly {
            format!("Week of {}", day.format("%-d %b"))
        } else if day == clock.today() {
            "Today".into()
        } else {
            day.format("%a %-d %b").to_string()
        }
    };
    // The first bar's day, with its year once the bars span one.
    let long = num::usize_i64(bars.len()) * p.bar_days > 300;
    let first = bars.first().map(|(day, _)| {
        day.format(if long { "%b %Y" } else { "%-d %b" }).to_string()
    });
    html! {
        section.chart {
            div.chart-head { h2 { (title) } span.num data-tip="Reviews a day, over the days since your first review if that came later." { (avg) " a day" } }
            div.bars role="img" aria-label=(format!("{title}, {} in all", p.reviews)) {
                @for (i, (day, n)) in bars.iter().enumerate() {
                    span.today[i + 1 == bars.len()].none[*n == 0] data-tip=(format!("{}: {}", label(*day), count(*n, "review"))) style=(format!("height: {}px", if *n == 0 { 2 } else { (n * 96 / most).max(2) })) {}
                }
            }
            div.axis { span { @if let Some(f) = &first { (f) } } span { (if weekly { "this week" } else { "today" }) } }
        }
    }
}

fn week_chart(user: &User, d: &StatsPage) -> Markup {
    let clock = user.clock();
    let days: Vec<(chrono::NaiveDate, i64)> = d
        .outlook
        .days
        .iter()
        .take(7)
        .enumerate()
        .map(|(i, &n)| {
            let n = if i == 0 { d.total_due } else { num::f64_i64(n.round()) };
            (clock.today() + chrono::Duration::days(num::usize_i64(i)), n)
        })
        .collect();
    let most = days.iter().map(|(_, n)| *n).max().unwrap_or(0).max(1);
    let total = about(num::i64_f64(d.total_due) + d.outlook.later());
    html! {
        section.chart {
            div.chart-head { h2 data-tip=(WHY_OUTLOOK) { "Next seven days" } span.num { "about " (format::number(total)) } }
            div.week role="img" aria-label=(format!("Questions due on each of the next seven days, about {total} in all")) {
                @for (i, (date, n)) in days.iter().enumerate() {
                    span.day.today[i == 0] data-tip=(format!("{}: {}", format::short_day(&clock, *date), count(*n, "question"))) {
                        span.n { (n) }
                        span.bar style=(format!("height: {}px", (n * 76 / most).max(2))) {}
                    }
                }
            }
            div.week-days { @for (date, _) in &days { span { (date.format("%a")) } } }
        }
    }
}

fn recall_by_deck(d: &StatsPage) -> Markup {
    // Decks with answers when due, in the order of the deck list.
    let rows: Vec<(&Deck, crate::service::DeckRecall, f64)> = d
        .decks
        .iter()
        .filter_map(|(deck, aim)| {
            d.period
                .due
                .iter()
                .find(|r| r.deck_id == deck.id)
                .map(|r| (deck, *r, *aim))
        })
        .collect();
    let few = |r: &crate::service::DeckRecall| r.reviews < insight::MIN_SAMPLE;
    let below: Vec<String> = rows
        .iter()
        .filter(|(_, r, a)| !few(r) && r.share().is_some_and(|s| s < *a))
        .map(|(dk, ..)| deck_plain(&dk.name))
        .collect();
    let aims: Vec<f64> = rows.iter().map(|(_, _, a)| *a).collect();
    let one_aim = aims
        .first()
        .filter(|a| aims.iter().all(|b| (*b - **a).abs() < 1e-9))
        .copied();
    html! {
        @if !rows.is_empty() {
            section.chart {
                div.chart-head { h2 data-tip="Of the learned questions that came due in each namespace, the share you remembered." { "Recall by namespace" } }
                div.rows {
                    @for (deck, r, aim) in &rows {
                        @let share = r.share().unwrap_or(0.0);
                        a.row.low[!few(r) && share < *aim].grey[few(r)] href=(format!("/decks/{}", deck.id)) {
                            span.name data-tip=(deck_plain(&deck.name)) { (deck_parts(&deck.name).last().copied().unwrap_or(&deck.name)) }
                            span.track data-tip=(format!("Remembered {} of {} when due, aim {}{}", r.recalled, r.reviews, format::percent(Some(*aim)), if few(r) { ". Too few to say much." } else { "." })) {
                                span.fill style=(format!("width: {:.0}%", share * 100.0)) {}
                                span.tick style=(format!("left: {:.0}%", aim * 100.0)) {}
                            }
                            span.num { (format::percent(Some(share))) }
                        }
                    }
                }
                p.note {
                    "Blue tick = "
                    @if let Some(a) = one_aim { "your " (format::percent(Some(a))) " aim." } @else { "each namespace's aim." }
                    @match below.as_slice() {
                        [] => " No namespace is clearly below it.",
                        [one] => { " " (one) " is below it." },
                        _ => { " " (below.len()) " namespaces are below it." },
                    }
                    @if rows.iter().any(|(_, r, _)| few(r)) { " Grey namespaces had fewer than " (insight::MIN_SAMPLE) " questions due." }
                }
            }
        }
    }
}

fn sure_chart(d: &StatsPage) -> Markup {
    html! {
        @if let (Some(a), Some(b)) = (d.sure.sure_pct(), d.sure.unsure_pct()) {
            section.chart {
                div.chart-head { h2 { "How sure you were" } }
                div.rows {
                    div.row data-tip=(format!("You remembered {} of the {} answers where you felt sure.", d.sure.sure_recalled, d.sure.sure)) {
                        span.name { "Felt sure" } span.track.thick { span.fill style=(format!("width: {a:.0}%")) {} } span.num { (format!("{a:.0}%")) }
                    }
                    div.row.grey data-tip=(format!("You remembered {} of the {} answers where you weren't sure.", d.sure.unsure_recalled, d.sure.unsure)) {
                        span.name { "Felt unsure" } span.track.thick { span.fill style=(format!("width: {b:.0}%")) {} } span.num { (format!("{b:.0}%")) }
                    }
                }
                p.note {
                    "Right " (format!("{a:.0}%")) " when you felt sure, " (format!("{b:.0}%")) " when you didn't. "
                    @if a - b >= 15.0 { "Your sense is well tuned." } @else { "Feeling sure says little; testing yourself is the better guide." }
                }
            }
        }
    }
}

/// "0.8 s", "12 s", "2.5 min": a thinking time, short.
fn seconds(ms: i64) -> String {
    let (n, unit) = time_parts(ms);
    format!("{n} {unit}")
}

/// A thinking time's number and unit, for `seconds`.
fn time_parts(ms: i64) -> (String, &'static str) {
    let s = num::i64_f64(ms) / 1000.0;
    if s < 10.0 {
        (format!("{s:.1}"), "s")
    } else if s < 120.0 {
        (format!("{s:.0}"), "s")
    } else {
        (format!("{:.1}", s / 60.0), "min")
    }
}

/// Thinking times on a log scale, the median's bar in the middle.
fn time_chart(d: &StatsPage) -> Markup {
    let Some(t) = &d.period.times else { return html! {} };
    let total: i64 = t.counts.iter().sum();
    let most = t.counts.iter().copied().max().unwrap_or(0).max(1);
    let range = |i: usize| {
        let ends =
            (i.checked_sub(1).and_then(|k| t.edges.get(k)), t.edges.get(i));
        match ends {
            (None, Some(hi)) => format!("under {}", seconds(*hi)),
            (Some(lo), None) => format!("{} or more", seconds(*lo)),
            (Some(lo), Some(hi)) => {
                // "2.7–3.6 s": the unit once when both ends share it.
                let ((l, lu), (h, hu)) = (time_parts(*lo), time_parts(*hi));
                if lu == hu {
                    format!("{l}–{h} {hu}")
                } else {
                    format!("{l} {lu}–{h} {hu}")
                }
            }
            (None, None) => String::new(),
        }
    };
    let first = t.edges.first().copied().unwrap_or(0);
    let last = t.edges.last().copied().unwrap_or(0);
    html! {
        section.chart {
            div.chart-head { h2 data-tip="From the question showing to you turning it over, as your browser measured it. Paused time and time in another tab are left out. Bars grow by the same factor, so your median sits in the middle." { "Thinking time" } span.num { "median " (seconds(t.median_ms)) } }
            div.bars.short role="img" aria-label=(format!("Questions by thinking time, {total} in all, median {}", seconds(t.median_ms))) {
                @for (i, n) in t.counts.iter().enumerate() {
                    span.today[i == crate::service::TimeBins::MIDDLE] data-tip=(format!("{}: {}", range(i), count(*n, "question"))) style=(format!("height: {}px", if *n == 0 { 2 } else { (n * 64 / most).max(2) })) {}
                }
            }
            div.axis { span { "<" (seconds(first)) } span { (seconds(t.median_ms)) } span { (seconds(last)) "+" } }
        }
    }
}

fn cards_chart(d: &StatsPage) -> Markup {
    let s = &d.s;
    let total = s.total.max(1);
    let parts = [
        ("known", s.review, "learned"),
        ("learning", s.learning, "learning"),
        ("new", s.new, "new"),
        ("paused", s.suspended, "paused"),
    ];
    html! {
        @if s.total > 0 {
            section.chart {
                div.chart-head { h2 { "Your " (count(s.total, "question")) } }
                div.stack role="img" aria-label=(parts.iter().map(|(_, n, l)| format!("{n} {l}")).collect::<Vec<_>>().join(", ")) {
                    @for (k, n, l) in parts { @if n > 0 { span class=(k) data-tip=(format!("{} {l}", format::number(n))) style=(format!("width: {:.2}%", num::i64_f64(n) * 100.0 / num::i64_f64(total))) {} } }
                }
                div.legend {
                    @for (k, n, l) in parts { span class=(k) { span.num { (format::number(n)) } br; span.l { (l) } } }
                }
            }
        }
    }
}

fn numbers_today(d: &StatsPage) -> Markup {
    let s = &d.s;
    html! {
    h2 { "Today" }
    dl.stats-inline {
        div { dt { (format::plural(s.cards_today, "Question")) " studied" } dd { (format::number(s.cards_today)) } }
        div { dt { (format::plural(num::f64_i64(s.minutes_today.round()), "Minute")) } dd { (num::f64_i64(s.minutes_today.round())) } }
        div { dt { (format::plural(s.streak_days, "Day")) " in a row" } dd { (s.streak_days) } }
    }
    h2 { "Memory" }
    dl.kv {
        dt { "Reviews, last 30 days" } dd { (format::number(s.reviews_30d)) }
        dt { "Recalled when due, last 30 days" } dd { (format::percent(s.true_retention_30d)) " (" (count(s.retention_sample_30d, "review")) ")" }
        dt { "Average recall chance now" } dd { (format::percent(s.average_retrievability)) }
    }
    }
}

fn numbers_retention(d: &StatsPage) -> Markup {
    let retention = &d.retention;
    html! {
    @if !retention.is_empty() {
        div.fit {
            table.retention {
                thead { tr { th { "Namespace" } th.num { "Aim" } th.num { "Remembered" } th.num { "Reviews" } } }
                tbody {
                    @for d in retention {
                        tr.short[d.short()] {
                            th scope="row" { a href=(format!("/decks/{}", d.deck_id)) { (deck_plain(&d.deck_name)) } }
                            td.num { (format::percent(Some(d.target))) }
                            td.num { (format::percent(d.actual)) }
                            td.num { (format::number(d.reviews)) }
                        }
                    }
                }
            }
        }
        p.muted.small { "Reviews of learned questions in the last 30 days. Fewer than " (insight::MIN_SAMPLE) " say little." }
    }
    }
}

fn numbers_cards(d: &StatsPage) -> Markup {
    let s = &d.s;
    html! {
    h2 { "Questions" }
    dl.kv {
        dt { "New" } dd { (format::number(s.new)) }
        dt { "Learning" } dd { (format::number(s.learning)) }
        dt { "Review" } dd { (format::number(s.review)) }
        dt { "Suspended" } dd { (format::number(s.suspended)) }
        dt { "Total" } dd { (format::number(s.total)) }
    }
    }
}

fn numbers_model(d: &StatsPage) -> Markup {
    let cal = &d.cal;
    html! {
    h2 id="model" { "How well FSRS knows you" }
    @if cal.reviews < 50 {
        p.muted { "After a few dozen reviews of learned questions, this shows how well FSRS predicts your memory." }
    } @else {
        p {
            "Over the last year, FSRS expected you to remember " (format::percent(Some(cal.predicted)))
            " of your reviews; you remembered " (format::percent(Some(cal.actual))) "."
            @if (cal.predicted - cal.actual).abs() <= 0.03 { " That's a close fit." }
            @else if cal.actual < cal.predicted { " You forget a little more than it thinks; optimizing helps." }
            @else { " You remember more than it thinks; optimizing helps." }
        }
        div.fit {
            table.calibration {
                thead { tr { th { "Expected" } th.num { "Remembered" } th.num { "Reviews" } } }
                tbody {
                    @for b in &cal.bins {
                        tr {
                            th scope="row" { (b.from) "–" (b.to) "%" }
                            td.num { (format::percent(Some(b.actual))) }
                            td.num { (format::number(b.reviews)) }
                        }
                    }
                }
            }
        }
    }
    }
}

fn numbers_sure(d: &StatsPage) -> Markup {
    let sure = &d.sure;
    html! {
    @if sure.sure + sure.unsure > 0 {
        h2 id="sure" { "When you felt sure" }
        p {
            @if let Some(p) = sure.sure_pct() {
                "When you felt sure, you remembered " (format!("{p:.0}%")) " (" (count(sure.sure, "answer")) "). "
            }
            @if let Some(p) = sure.unsure_pct() {
                "When you weren't, " (format!("{p:.0}%")) " (" (count(sure.unsure, "answer")) ")."
            }
        }
        @if let (Some(a), Some(b)) = (sure.sure_pct(), sure.unsure_pct()) {
            p.muted.small {
                @if a - b >= 15.0 { "Your sense of what you know is a good guide." }
                @else { "Feeling sure says little about whether you remember. Testing yourself is the better guide." }
            }
        }
    }
    }
}

/// Rounds a forecast the way people say it: whole cards below a hundred,
/// two significant figures above.
pub(crate) const fn about(n: f64) -> i64 {
    let n = num::f64_i64(n.max(0.0).round());
    if n < 100 {
        return n;
    }
    let step = 10i64.pow(n.ilog10() - 1);
    (n + step / 2) / step * step
}

pub(crate) const WHY_OUTLOOK: &str = "Questions come back after you study them: a miss the next day, a young one a few days later. The forecast counts them too, if you study every day and add no more.";

#[cfg(test)]
mod tests {
    use super::about;

    #[test]
    fn forecasts_round_the_way_people_say_them() {
        assert_eq!(about(0.4), 0);
        assert_eq!(about(42.5), 43);
        assert_eq!(about(99.4), 99);
        assert_eq!(about(312.4), 310);
        assert_eq!(about(315.0), 320);
        assert_eq!(about(1_234.0), 1_200);
    }
}

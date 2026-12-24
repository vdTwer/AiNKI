//! The home page, with the namespaces and the coach's notes.

#[allow(
    clippy::wildcard_imports,
    reason = "a page sees the shared web plumbing and its sibling pages, as when they were one file"
)]
use crate::web::*;
use crate::{
    outlook::Outlook,
    service::{DeckSummary, Stats},
    share::IncomingShare,
};

/// Everything the home page shows, fetched once.
pub(crate) struct Home {
    pub(crate) decks: Vec<DeckSummary>,
    pub(crate) archived: usize,
    pub(crate) shares: Vec<IncomingShare>,
    pub(crate) stats: Stats,
    pub(crate) total_due: i64,
    pub(crate) overdue: i64,
    pub(crate) quiet: Option<i64>,
    pub(crate) notes: Vec<Advice>,
}

impl Home {
    async fn load(app: &App, access: &Access) -> Result<Self, AppError> {
        // Everything that doesn't depend on anything else, at once.
        let (summaries, stats, flagged, overdue, shares, reads) = tokio::try_join!(
            app.deck_summaries(access),
            app.stats(access, None),
            app.attention(access, None),
            app.overdue(access),
            app.incoming_shares(access),
            app.coach_reads(access),
        )?;
        let (archived, decks): (Vec<_>, Vec<_>) = summaries
            .into_iter()
            .partition(|d| d.deck.status == DeckStatus::Archived);
        let known = advice::Known {
            decks: &decks,
            stats: &stats,
            attention: &flagged,
            overdue,
        };
        let notes = advice::advice_with(access, &known, reads);
        Ok(Self {
            total_due: decks.iter().map(DeckSummary::due_total).sum(),
            archived: archived.len(),
            shares,
            overdue,
            quiet: study::quiet_until(&access.user, now()),
            notes,
            decks,
            stats,
        })
    }

    /// The short line under the headline: time, today's recall, streak.
    /// The recall is what FSRS predicts you'd remember of every learned
    /// card right now, and leads to Stats.
    pub(crate) fn facts(&self) -> Option<Markup> {
        let s = &self.stats;
        let minutes = (self.total_due > 0)
            .then(|| count(s.minutes_for(self.total_due).max(1), "minute"));
        let recall = s.average_retrievability;
        if minutes.is_none() && recall.is_none() {
            return None;
        }
        Some(html! {
            @if let Some(m) = minutes { "About " (m) ". " }
            @if let Some(r) = recall {
                "You'd recall " a.recall.go href="/stats" { (format::percent(Some(r))) } " of everything right now."
            }
        })
    }
}

pub(crate) async fn home(
    State(app): State<AppState>,
    user: WebUser,
    Flash(msg): Flash,
) -> WebResult {
    let access = user.access();
    let h = Home::load(&app, &access).await?;
    let u = &user.0;
    // Done for today: what tomorrow and the week ask for.
    let ahead = if h.total_due == 0 && !h.decks.is_empty() {
        let active: Vec<_> = h
            .decks
            .iter()
            .filter(|d| d.deck.status == DeckStatus::Active)
            .cloned()
            .collect();
        Some(app.outlook(&access, &active).await?)
    } else {
        None
    };
    let body = html! {
        (flash(msg.as_deref()))
        section.today aria-label="Today" {
            p.date { @if u.catch_up { "Catching up · " } (format::short_date(&u.clock())) }
            @if h.total_due > 0 {
                (home_due(u, &h))
            } @else if let Some(o) = &ahead {
                (home_done(&h, o))
            } @else if h.archived > 0 {
                h1 { "Every namespace is archived." }
                p.facts { "Restore one to study it again." }
            } @else {
                h1 { "Welcome, " (capitalize(&u.username)) "." }
                p.facts { a href="/cards/new" { "Write your first question" } " or " a href="/docs/new" { "a doc" } ", or bring your Anki decks from " a href="/import" { "Import" } "." }
            }
            (catch_up_note(u, h.overdue))
        }
        @if h.total_due > 0 { @if let Some(n) = h.notes.first() { (coach_row(n)) } }
        (home_shares(&h.shares))
        (home_decks(&h))
    };
    Ok(page(Some(Nav::Decks), "Today", Some(u), Some("home"), body)
        .into_response())
}

/// Today's progress as the segmented bar: done out of done plus due.
fn day_bar(done: i64, due: i64) -> Markup {
    let total = (done + due).max(1);
    let pct = done * 100 / total;
    html! {
        div.progress.mini role="img" aria-label=(format!("{done} of {} done", done + due)) {
            div.bar style=(format!("width: {pct}%")) {}
        }
    }
}

fn home_due(user: &User, h: &Home) -> Markup {
    html! {
        h1 { span.count { (h.total_due) " " (format::plural(h.total_due, "question")) } " today." }
        @if let Some(f) = h.facts() { p.facts { (f) } }
        @if let Some(t) = h.quiet {
            p.facts { "Quiet hours until " (format::when(&user.clock(), t)) "." }
        } @else {
            div.go-row {
                a.btn.primary href="/study" { "Study" }
                (day_bar(h.stats.reviews_today, h.total_due))
            }
        }
    }
}

fn home_done(h: &Home, o: &Outlook) -> Markup {
    let s = &h.stats;
    let tomorrow = num::f64_i64(o.days.get(1).copied().unwrap_or(0.0).round());
    let week = super::stats::about(o.later());
    html! {
        h1.all-done { "All done for today." }
        p.facts {
            @if s.cards_today > 0 {
                (count(s.cards_today, "question")) " in " (format::minutes(s.minutes_today).trim_start_matches("about ")) ". "
            }
            "Tomorrow: " (format::number(tomorrow))
            @if week > 0 { ", probably about " (format::number(week)) " this week" }
            "."
        }
        @if s.reviews_today > 0 { div.go-row { (day_bar(s.reviews_today, 0)) } }
        dl.facts3 {
            div { dt data-tip="Today's questions you knew the first time they came up." { "Right today" } dd { (format::percent(s.right_today)) } }
            div.recall { dt data-tip="What you'd remember of every learned question right now." { "Recall now" } dd { a href="/stats" { (format::percent(s.average_retrievability)) } } }
            div { dt { "Streak" } dd { (count(s.streak_days, "day")) } }
        }
    }
}

/// The coach's one note on Home, as a row between hairlines: what it saw,
/// where to look, and Not now.
fn coach_row(a: &Advice) -> Markup {
    html! {
        div.coach-row.tip data-rule=(a.rule.as_str()) {
            span.bang aria-hidden="true" { "!" }
            span.grow { (a.text) }
            @if let Some(on) = a.catch_up_toggle {
                form.inline method="post" action="/settings/catch-up" {
                    @if on { input type="hidden" name="on" value="1"; }
                    button.link type="submit" { (a.link.as_ref().map_or(if on { "Catch up" } else { "Turn it off" }, |l| l.label.as_str())) }
                }
            } @else if let Some(l) = &a.link {
                a.go href=(l.href) { (l.label) }
            }
            form.inline.not-now method="post" action="/coach/not-now" {
                input type="hidden" name="rule" value=(a.rule.as_str());
                input type="hidden" name="back" value="/";
                button.link type="submit" title="Hide this note for three days" { "Not now" }
            }
        }
    }
}

fn home_shares(shares: &[IncomingShare]) -> Markup {
    html! {
    @if !shares.is_empty() {
        section.shares {
            p.label { "Shared with you" }
            @for sh in shares {
                div.share-row {
                    span { (deck_title(&sh.deck_name)) }
                    span.faint { "from " (sh.from) " · " (count(sh.cards, "question")) }
                    span.grow {}
                    form.inline method="post" action=(format!("/shares/{}/accept", sh.id)) {
                        button.link type="submit" title="You get your own copy; later changes by the sender don't carry over." { "Accept" }
                    }
                    form.inline method="post" action=(format!("/shares/{}/decline", sh.id)) {
                        button.link.faint type="submit" { "Decline" }
                    }
                }
            }
        }
    }
    }
}

fn home_decks(h: &Home) -> Markup {
    // Home is for studying: a namespace with no questions has nothing here.
    let decks: Vec<&DeckSummary> =
        h.decks.iter().filter(|d| d.total > 0).collect();
    let archived = h.archived;
    html! {
    @if !decks.is_empty() {
        section.deck-list {
            p.label { span { "Namespaces" } span { "Due · new" } }
            ul.decks {
                @for d in decks {
                    @let due = d.learning_due + d.review_due;
                    @let done = d.due_total() == 0 && d.total > d.suspended;
                    li.done[done] {
                        a.row href=(format!("/decks/{}", d.deck.id)) {
                            span.deck-name { (deck_title(&d.deck.name)) }
                            @if d.deck.status == DeckStatus::Paused {
                                span.faint { "Paused" }
                            }
                            span.leader aria-hidden="true" {}
                            @if done {
                                span.num title="Done for today" { (done_check(14, "done-check")) }
                            } @else {
                                span.num title=(format!("{due} due, {} new", d.new_today)) { (format::number(due)) " · " (format::number(d.new_today)) }
                            }
                        }
                    }
                }
            }
        }
    }
    p.home-links {
        a.go href="/cards/new" { "New question" }
        a.quiet href="/docs/new" { "New doc" }
        a.quiet href="/import" { "Import" }
        @if archived > 0 {
            a.quiet href="/decks/archived" { "Archived (" (archived) ")" }
        }
    }
    }
}

#[derive(Deserialize)]
pub(crate) struct NotNowForm {
    pub(crate) rule: String,
    pub(crate) back: Option<String>,
}

/// "Not now" on a coach note: quiet for three days, back where it was.
pub(crate) async fn coach_not_now(
    State(app): State<AppState>,
    user: WebUser,
    Form(f): Form<NotNowForm>,
) -> WebResult {
    let rule = advice::Rule::parse(&f.rule)
        .ok_or_else(|| AppError::bad("unknown note"))?;
    app.snooze_advice(&user.access(), rule).await?;
    let back = if f.back.as_deref() == Some("/stats") { "/stats" } else { "/" };
    Ok(redirect_msg(back, "The coach will keep that to itself for three days."))
}

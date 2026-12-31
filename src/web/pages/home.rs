//! Today: how much is due, the streak, the two things to do (study, or
//! write something new), the coach's one note, today's tasks, and what
//! you were working on: recent docs and open questions. Nothing else.

#[allow(
    clippy::wildcard_imports,
    reason = "a page sees the shared web plumbing and its sibling pages, as when they were one file"
)]
use crate::web::*;
use crate::{
    service::{DocFilter, DocSummary, Offer, Task, TaskEntry},
    share::IncomingShare,
};

/// Recent docs and open questions Today lists, each.
const LISTED: usize = 5;

/// Everything Today shows, fetched once.
pub(crate) struct Home {
    pub(crate) summary: Summary,
    pub(crate) shares: Vec<IncomingShare>,
    pub(crate) streak: i64,
    pub(crate) overdue: i64,
    pub(crate) quiet: Option<i64>,
    pub(crate) notes: Vec<Advice>,
    pub(crate) docs: Vec<DocSummary>,
    pub(crate) offers: Vec<Offer>,
    pub(crate) tasks: Vec<Task>,
    pub(crate) finished: Vec<(Task, TaskEntry)>,
}

impl Home {
    async fn load(app: &App, access: &Access) -> Result<Self, AppError> {
        let recent = DocFilter {
            limit: Some(num::usize_i64(LISTED)),
            ..DocFilter::default()
        };
        // Everything that doesn't depend on anything else, at once.
        let (
            summary,
            stats,
            flagged,
            overdue,
            shares,
            reads,
            docs,
            offers,
            tasks,
            finished,
        ) = tokio::try_join!(
            app.summary(access, None),
            app.stats(access, None),
            app.attention(access, None),
            app.overdue(access),
            app.incoming_shares(access),
            app.coach_reads(access),
            app.docs(access, &recent),
            app.offers(access),
            app.open_tasks(access),
            app.tasks_finished_today(access),
        )?;
        let known = advice::Known {
            summary: &summary,
            stats: &stats,
            attention: &flagged,
            overdue,
        };
        let notes = advice::advice_with(access, &known, reads);
        Ok(Self {
            shares,
            streak: stats.streak_days,
            overdue,
            quiet: study::quiet_until(&access.user, now()),
            notes,
            docs,
            offers,
            summary,
            tasks,
            finished,
        })
    }

    /// Nothing written yet: no questions, docs or open questions.
    const fn empty(&self) -> bool {
        self.summary.total == 0
            && self.docs.is_empty()
            && self.offers.is_empty()
            && self.tasks.is_empty()
            && self.finished.is_empty()
    }
}

/// The streak's step: 1 to 6 days plain, 7 to 29 a little heavier, 30 to
/// 99 the slow hologram, 100 and more the same a bit faster and aglow.
pub(crate) const fn streak_step(days: i64) -> &'static str {
    match days {
        ..=6 => "s1",
        7..=29 => "s2",
        30..=99 => "s3",
        _ => "s4",
    }
}

/// The streak at the right of the big line: a flame and the number,
/// nothing at 0. The words are for hovering and screen readers.
pub(crate) fn streak(days: i64) -> Markup {
    let words = format!("{} in a row", count(days, "day"));
    html! {
        @if days > 0 {
            p class=(format!("streak {}", streak_step(days))) title=(words) aria-label=(words) {
                span.fl aria-hidden="true" {}
                b { (format::number(days)) }
            }
        }
    }
}

/// What to write next: a question, or a doc.
fn new_control() -> Markup {
    html! {
        span.new-split role="group" aria-label="New" {
            a href="/cards/new" { span.mark.q aria-hidden="true" {} "Question" }
            a href="/docs/new" { span.mark.doc aria-hidden="true" {} "Doc" }
            a href="/tasks/new" { span.mark.task aria-hidden="true" {} "Task" }
        }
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
    let due = h.summary.due_total();
    let body = html! {
        (flash(msg.as_deref()))
        section.today aria-label="Today" {
            div.top {
                @if due > 0 {
                    h1 { span.count { (format::number(due)) " " (format::plural(due, "question")) } " today." }
                } @else if !h.tasks.is_empty() {
                    @let n = num::usize_i64(h.tasks.len());
                    h1 { span.count { (format::number(n)) " " (format::plural(n, "task")) } " today." }
                } @else if h.empty() {
                    h1 { "Welcome, " (capitalize(&u.username)) "." }
                } @else {
                    h1.all-done { "All done." (done_check(28, "done-check")) }
                }
                (streak(h.streak))
            }
            div.go-row {
                @if due > 0 {
                    @if let Some(t) = h.quiet {
                        p.facts { "Quiet hours until " (format::when(&u.clock(), t)) "." }
                    } @else {
                        a.btn.primary href="/study" { "Study" }
                    }
                } @else if !h.tasks.is_empty() {
                    a.btn.primary href="/tasks/run" { "Start" }
                }
                (new_control())
                @if h.empty() { a.quiet href="/import" { "Import" } }
            }
            (catch_up_note(u, h.overdue))
        }
        @if due > 0 { @if let Some(n) = h.notes.first() { (coach_row(n)) } }
        (home_shares(&h.shares))
        (today_tasks(&u.clock(), &h.tasks, &h.finished))
        (recent_docs(u, &h.docs))
        (open_questions(&h.offers))
    };
    Ok(page(Some(Nav::Today), "Today", Some(u), Some("home"), body)
        .into_response())
}

fn recent_docs(user: &User, docs: &[DocSummary]) -> Markup {
    let clock = user.clock();
    html! {
        @if !docs.is_empty() {
            section.home-list aria-labelledby="recent-docs" {
                div.list-head { h2 #recent-docs { "Recent docs" } a href="/library" { "All docs" } }
                ul.list {
                    @for d in docs {
                        li { a.row href=(format!("/docs/{}", d.id)) {
                            span.mark.doc aria-hidden="true" {}
                            span.grow { (d.title) }
                            span.when { (format::ago(&clock, d.updated_at)) }
                        } }
                    }
                }
            }
        }
    }
}

/// The open questions, best to answer first (ready ones lead), and how
/// many there are in all.
fn open_questions(offers: &[Offer]) -> Markup {
    html! {
        @if !offers.is_empty() {
            section.home-list aria-labelledby="open-questions" {
                div.list-head {
                    h2 #open-questions { "Open questions · " (format::number(num::usize_i64(offers.len()))) }
                    a href="/library/open" { "All open" }
                }
                ul.list {
                    @for o in offers.iter().take(LISTED) {
                        li { a.row href=(format!("/library/open#q{}", o.question.id)) {
                            span.mark.open aria-hidden="true" {}
                            span.grow.serif { (markdown::plain(&o.question.front)) }
                            @if o.readiness.is_ready() { span.ready { "ready" } }
                        } }
                    }
                }
            }
        }
    }
}

/// The coach's one note on Today, as a row between hairlines: what it
/// saw, where to look, and Not now.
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

/// A share waiting for an answer: one line each.
fn home_shares(shares: &[IncomingShare]) -> Markup {
    html! {
        @for sh in shares {
            div.share-row {
                span { (sh.from) " shares " (tag_link(&sh.tag)) }
                span.faint { (count(sh.questions, "question")) @if sh.docs > 0 { ", " (count(sh.docs, "doc")) } }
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

#[cfg(test)]
mod tests {
    use super::{streak, streak_step};

    #[test]
    fn the_streak_grows_in_four_steps() {
        let steps: Vec<&str> =
            [1, 6, 7, 29, 30, 99, 100, 400].map(streak_step).to_vec();
        assert_eq!(steps, ["s1", "s1", "s2", "s2", "s3", "s3", "s4", "s4"]);
        // None at 0; the number is all that shows, the words only on hover.
        assert_eq!(streak(0).into_string(), "");
        let html = streak(12).into_string();
        assert!(html.contains(r#"class="streak s2""#), "{html}");
        assert!(html.contains(r#"title="12 days in a row""#), "{html}");
        assert!(html.contains("<b>12</b>"), "{html}");
        assert!(!html.contains(">12 days"), "{html}");
    }
}

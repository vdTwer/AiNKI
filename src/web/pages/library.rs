//! Library: everything you know and want to know. All lists the docs
//! with how many questions and open questions each holds; a tag picked
//! in the tag row narrows it to what carries the tag (or one under it):
//! its docs, and its questions and open questions, those in docs
//! included. Untagged narrows it to what carries none. Open lists every
//! open question, the ones ready to answer first, with a field to ask a
//! new one; each is answered, dropped or put in a doc right where it is.

use std::collections::HashMap;

use crate::service::{
    Counts, DocFilter, DocSummary, LibraryCounts, Offer, OpenQuestion,
    Readiness, TagCount,
};
#[allow(
    clippy::wildcard_imports,
    reason = "a page sees the shared web plumbing and its sibling pages, as when they were one file"
)]
use crate::web::*;

/// How many ready open questions Open shows on top.
const READY_SHOWN: usize = 3;
/// Questions a filtered Library lists.
const QUESTIONS_SHOWN: i64 = 100;

/// The two tabs under the title.
fn tabs(open: bool, tag: Option<&str>) -> Markup {
    let q = tag.map_or_else(String::new, |t| format!("?tag={}", urlenc(t)));
    html! {
        nav.tabs aria-label="Library" {
            a href=(format!("/library{q}")) aria-current=[(!open).then_some("page")] { "All" }
            a href=(format!("/library/open{q}")) aria-current=[open.then_some("page")] { "Open" }
        }
    }
}

/// The page title, with what a Library grows by; with a tag picked, its
/// study button and page.
fn head(tag: Option<&str>, due: i64) -> Markup {
    html! {
        div.lib-head {
            h1 { "Library" }
            p.lib-new {
                @if let Some(t) = tag.filter(|t| *t != UNTAGGED) {
                    @if due > 0 { a href=(format!("/study?tag={}", urlenc(t))) { "Study " (t) } }
                    a href=(tag_href(t)) { "Tag settings" }
                } @else {
                    a href="/cards/new" { "New question" }
                    a href="/docs/new" { "New doc" }
                }
            }
        }
    }
}

/// The filter that picks what carries no tag; no tag can be called so.
const UNTAGGED: &str = "Untagged";

/// The tag row: every tag in use, and Untagged.
fn tag_row(tags: &[TagCount], on: Option<&str>, open: bool) -> Markup {
    let base = if open { "/library/open" } else { "/library" };
    html! {
        @if !tags.is_empty() {
            nav.doc-tags aria-label="Tags" {
                @for t in tags {
                    a.tag href=(format!("{base}?tag={}", urlenc(&t.tag))) aria-current=[(on == Some(t.tag.as_str())).then_some("page")]
                        title=(format!("{}, {}, {}", count(t.questions, "question"), count(t.open_questions, "open question"), count(t.docs, "doc"))) { (t.tag) }
                }
                a.untagged href=(format!("{base}?tag={UNTAGGED}")) aria-current=[(on == Some(UNTAGGED)).then_some("page")] { "Untagged" }
                @if on.is_some() { a.quiet href=(base) { "Everything" } }
            }
        }
    }
}

/// A doc's counts, as Library shows them: "14 · 1".
fn counts(c: Counts) -> Markup {
    html! {
        span.counts title=(format!("{}, {}", count(c.questions, "question"), count(c.open, "open question"))) {
            (format::number(c.questions)) " · " (format::number(c.open))
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct LibraryQuery {
    tag: Option<String>,
}

impl LibraryQuery {
    /// The tag asked for, as the server keeps it, or Untagged.
    fn tag(&self) -> Option<String> {
        let t = self.tag.as_deref().map(str::trim).filter(|t| !t.is_empty())?;
        if t == UNTAGGED {
            Some(UNTAGGED.into())
        } else {
            ainki_core::tag::tag(t)
        }
    }
}

/// The old address of the docs list leads to Library.
pub(crate) async fn docs_moved(Query(q): Query<LibraryQuery>) -> Response {
    let to = q.tag().map_or_else(
        || "/library".to_string(),
        |t| format!("/library?tag={}", urlenc(&t)),
    );
    Redirect::permanent(&to).into_response()
}

/// The docs, by title, each with its tags (unless one tag is picked) and
/// its counts.
fn docs_shelf(
    docs: &[DocSummary],
    with_tags: bool,
    numbers: &LibraryCounts,
) -> Markup {
    html! {
        @if !docs.is_empty() {
            section.shelf {
                div.shelf-head {
                    h2.label { "Docs · " (format::number(num::usize_i64(docs.len()))) }
                    span.kicker aria-hidden="true" { "Questions · open" }
                }
                ul.list.shelf-list {
                    @for d in docs {
                        li { a.row href=(format!("/docs/{}", d.id)) {
                            span.mark.doc aria-hidden="true" {}
                            span.grow { (d.title) }
                            @if with_tags { @for t in &d.tags { span.tag.small { (t) } } }
                            (counts(numbers.docs.get(&d.id).copied().unwrap_or_default()))
                        } }
                    }
                }
            }
        }
    }
}

pub(crate) async fn library_page(
    State(app): State<AppState>,
    user: WebUser,
    Flash(msg): Flash,
    Query(q): Query<LibraryQuery>,
) -> WebResult {
    let access = user.access();
    let tag = q.tag();
    let untagged = tag.as_deref() == Some(UNTAGGED);
    let real = tag.as_deref().filter(|_| !untagged);
    let filter =
        DocFilter { tag: real.map(str::to_string), untagged, limit: None };
    let cards = CardFilter {
        tag: real.map(str::to_string),
        untagged,
        // Unfiltered, the docs hold theirs: only the free ones are listed.
        free: tag.is_none(),
        limit: Some(QUESTIONS_SHOWN),
        ..CardFilter::default()
    };
    let (mut docs, tags, numbers, (questions, total), offers, summary) = tokio::try_join!(
        app.docs(&access, &filter),
        app.tags(&access),
        app.library_counts(&access),
        app.list_cards(&access, &cards),
        app.offers(&access),
        app.summary(&access, real),
    )?;
    docs.sort_by_key(|d| d.title.to_lowercase());
    let titles: HashMap<i64, &str> =
        docs.iter().map(|d| (d.id, d.title.as_str())).collect();
    let open: Vec<&Offer> = offers
        .iter()
        .filter(|o| tag.is_some() && carries(&o.question.tags, tag.as_deref()))
        .collect();
    let clock = user.0.clock();
    let label = |n: i64| match (&tag, untagged) {
        (_, true) => format!("Questions without tags · {}", format::number(n)),
        (Some(t), _) => format!("Questions tagged {t} · {}", format::number(n)),
        (None, _) => format!("Questions in no doc · {}", format::number(n)),
    };
    Ok(layout_in(
        Nav::Library,
        "Library",
        Some(&user.0),
        html! {
            (flash(msg.as_deref()))
            (head(tag.as_deref(), summary.due_total()))
            (tabs(false, tag.as_deref()))
            (tag_row(&tags, tag.as_deref(), false))
            @if docs.is_empty() && total == 0 && open.is_empty() {
                p.muted { @if tag.is_some() { "Nothing here carries this tag." } @else { "Nothing here yet. Add a question, or write a doc." } }
            }
            (docs_shelf(&docs, tag.is_none(), &numbers))
            @if total > 0 || !open.is_empty() {
                section.shelf {
                    div.shelf-head {
                        h2.label { (label(total)) }
                        span.kicker aria-hidden="true" { "Due" }
                    }
                    ul.list.shelf-list {
                        @for o in &open {
                            li { a.row href=(format!("/library/open#q{}", o.question.id)) {
                                span.mark.open aria-hidden="true" {}
                                span.grow.serif { (markdown::plain(&o.question.front)) }
                                @if o.readiness.is_ready() { span.ready { "ready" } }
                            } }
                        }
                        @for c in &questions {
                            li { a.row href=(format!("/cards/{}", c.id)) {
                                span.mark.q aria-hidden="true" {}
                                span.grow.serif { @if c.front.is_empty() { "[image]" } @else { (truncate(&c.front, 90)) } }
                                @if let Some(title) = c.doc_id.and_then(|d| titles.get(&d)) {
                                    span.tag.small { "in " (title) }
                                } @else if c.doc_id.is_some() {
                                    span.tag.small { "in a doc" }
                                }
                                span.when {
                                    @if c.suspended { "paused" } @else if c.card_state() == CardState::New { "new" } @else { (due_short(&clock, c.due)) }
                                }
                            } }
                        }
                    }
                    @if total > QUESTIONS_SHOWN {
                        p.faint.small { "The newest " (QUESTIONS_SHOWN) " of " (format::number(total)) ". "
                            @if let Some(t) = real { a href=(tag_href(t)) { "All of them" } } @else { "Press / to find any." } }
                    }
                }
            }
            @if tag.is_none() && numbers.loose.open > 0 {
                p.small.muted { a href="/library/open" { (count(numbers.loose.open, "open question")) } " in no doc." }
            }
        },
    )
    .into_response())
}

/// Whether tags `tags` match the filter: carrying it (or one under it),
/// or for Untagged, carrying none.
fn carries(tags: &[String], filter: Option<&str>) -> bool {
    match filter {
        None => true,
        Some(UNTAGGED) => tags.is_empty(),
        Some(f) => tags.iter().any(|t| ainki_core::tag::covers(f, t)),
    }
}

/// Why an open question is shown where it is, in a few words.
fn why(o: &Offer, now: i64) -> String {
    match o.readiness {
        Readiness::Waiting { days } => format!("waiting {days} days"),
        Readiness::Ready { solid, of } => {
            format!("{solid} of {of} nearby solid")
        }
        Readiness::NotYet { solid, of } => {
            match (now - o.question.created_at) / 86_400 {
                0 => "asked today".into(),
                1 => "asked yesterday".into(),
                _ => format!("{solid} of {of} nearby solid"),
            }
        }
        Readiness::Alone if o.question.doc_id.is_none() => {
            "put it in a doc".into()
        }
        Readiness::Alone => "nothing near it yet".into(),
    }
}

/// One open question: click it to answer it here, drop it, or (without a
/// doc) start a doc with it. `back` is the page to come back to.
pub(crate) fn open_row(
    o: &Offer,
    docs: &HashMap<i64, &str>,
    now: i64,
    back: &str,
) -> Markup {
    let q: &OpenQuestion = &o.question;
    html! {
        details.open-q id=(format!("q{}", q.id)) {
            summary {
                span.mark.open aria-hidden="true" {}
                span.grow { (markdown::plain(&q.front)) }
                span.muted.where {
                    @if let Some(title) = q.doc_id.and_then(|d| docs.get(&d)) { (title) } @else { "no doc" }
                }
                span.muted.why { (why(o, now)) }
            }
            div.open-a {
                form.answer method="post" action=(format!("/open/{}/answer", q.id)) {
                    input type="hidden" name="back_to" value=(back);
                    label.sr-only for=(format!("a{}", q.id)) { "Answer" }
                    textarea id=(format!("a{}", q.id)) name="back" rows="3" required placeholder="The answer. It becomes a question, first tested tomorrow." {}
                    div.form-foot {
                        button.btn.primary type="submit" { "Save answer" }
                        @if let Some(d) = q.doc_id {
                            a.muted href=(format!("/docs/{d}")) { "Open the doc" }
                        }
                        span.grow {}
                        button.link.muted type="submit" formaction=(format!("/open/{}/drop", q.id)) formnovalidate { "Drop" }
                    }
                }
                @if q.doc_id.is_none() {
                    form.into-doc method="post" action=(format!("/open/{}/doc", q.id)) {
                        label { span.muted { "Start a doc with it" }
                            input type="text" name="title" required maxlength=(ainki_core::doc::TITLE_MAX) placeholder="Title";
                        }
                        button.btn type="submit" { "Start the doc" }
                    }
                }
            }
        }
    }
}

pub(crate) async fn library_open_page(
    State(app): State<AppState>,
    user: WebUser,
    Flash(msg): Flash,
    Query(q): Query<LibraryQuery>,
) -> WebResult {
    let access = user.access();
    let tag = q.tag();
    let all = DocFilter::default();
    let (offers, docs, tags) = tokio::try_join!(
        app.offers(&access),
        app.docs(&access, &all),
        app.tags(&access),
    )?;
    let titles: HashMap<i64, &str> =
        docs.iter().map(|d| (d.id, d.title.as_str())).collect();
    let t = now();
    let shown: Vec<&Offer> = offers
        .iter()
        .filter(|o| carries(&o.question.tags, tag.as_deref()))
        .collect();
    let mut ready = Vec::new();
    let mut rest = Vec::new();
    for o in &shown {
        if o.readiness.is_ready() && ready.len() < READY_SHOWN {
            ready.push(*o);
        } else {
            rest.push(*o);
        }
    }
    // The rest: those in docs by doc, then those in none, oldest first.
    rest.sort_by_key(|o| {
        (
            o.question.doc_id.is_none(),
            o.question
                .doc_id
                .and_then(|d| titles.get(&d))
                .map(|t| t.to_lowercase()),
            o.question.created_at,
        )
    });
    // Asked here, a question carries the tag the page is filtered by.
    let asked_tags: Vec<String> =
        tag.iter().filter(|t| *t != UNTAGGED).cloned().collect();
    let known: Vec<String> = tags.iter().map(|t| t.tag.clone()).collect();
    let back = tag.as_deref().map_or_else(
        || "/library/open".to_string(),
        |t| format!("/library/open?tag={}", urlenc(t)),
    );
    Ok(layout_in(
        Nav::Library,
        "Open questions",
        Some(&user.0),
        html! {
            (flash(msg.as_deref()))
            (head(None, 0))
            (tabs(true, tag.as_deref()))
            (tag_row(&tags, tag.as_deref(), true))
            form.ask method="post" action="/library/open" {
                input type="hidden" name="back_to" value=(back);
                label.sr-only for="ask" { "Ask a question" }
                input #ask type="text" name="front" required autofocus placeholder="Ask something you want to be able to answer";
                div.ask-in { (tags_field(&asked_tags, &known)) }
                button.btn.primary type="submit" { "Ask" }
            }
            @if shown.is_empty() {
                p.muted { "No open questions" @if tag.is_some() { " here" } ". Ask one above, or leave the answer empty when you add a question." }
            }
            @if !ready.is_empty() {
                section.shelf {
                    h2.label { "Ready" }
                    @for o in &ready { (open_row(o, &titles, t, &back)) }
                }
            }
            @if !rest.is_empty() {
                section.shelf {
                    @if !ready.is_empty() { h2.label { "The rest" } }
                    @for o in &rest { (open_row(o, &titles, t, &back)) }
                }
            }
            @if !shown.is_empty() {
                p.faint.small.open-foot { "Click a question to answer it here. Drop one when it no longer interests you. No due dates, nothing overdue." }
            }
        },
    )
    .into_response())
}

#[derive(Deserialize)]
pub(crate) struct AskForm {
    front: String,
    #[serde(default)]
    tags: String,
    back_to: Option<String>,
}

pub(crate) async fn library_ask(
    State(app): State<AppState>,
    user: WebUser,
    Form(f): Form<AskForm>,
) -> WebResult {
    let access = user.access();
    let to = back_to(f.back_to.as_deref());
    let asked = async {
        if f.front.trim().is_empty() {
            return Err(AppError::bad("write the question"));
        }
        let tags = ainki_core::tag::set(&f.tags).map_err(AppError::bad)?;
        app.add_open_question(&access, &f.front, &tags).await
    }
    .await;
    match asked {
        Ok(_) => {
            Ok(redirect_msg(to, "Asked. It waits here until it has an answer."))
        }
        Err(e) => Ok(redirect_msg(to, &fixable(&e).ok_or(e)?)),
    }
}

#[derive(Deserialize)]
pub(crate) struct AnswerForm {
    back: String,
    back_to: Option<String>,
}

/// Where to go after answering: a page of this site, else Open.
fn back_to(to: Option<&str>) -> String {
    to.filter(|t| t.starts_with('/') && !t.starts_with("//"))
        .unwrap_or("/library/open")
        .to_string()
}

pub(crate) async fn open_answer(
    State(app): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    Form(f): Form<AnswerForm>,
) -> WebResult {
    let access = user.access();
    let to = back_to(f.back_to.as_deref());
    match app.answer_open_question(&access, id, &f.back).await {
        Ok(_) => Ok(redirect_msg(
            to,
            "Answered. It is a question now, first tested tomorrow.",
        )),
        Err(e) => {
            Ok(redirect_msg(format!("{to}#q{id}"), &fixable(&e).ok_or(e)?))
        }
    }
}

pub(crate) async fn open_drop(
    State(app): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    Form(f): Form<AnswerForm>,
) -> WebResult {
    let access = user.access();
    app.drop_open_question(&access, id).await?;
    Ok(redirect_msg(back_to(f.back_to.as_deref()), "Dropped."))
}

#[derive(Deserialize)]
pub(crate) struct IntoDocForm {
    title: String,
}

pub(crate) async fn open_into_doc(
    State(app): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    Form(f): Form<IntoDocForm>,
) -> WebResult {
    let access = user.access();
    match app.open_question_into_doc(&access, id, &f.title).await {
        Ok(doc) => {
            Ok(Redirect::to(&format!("/docs/{}", doc.id)).into_response())
        }
        Err(e) => Ok(redirect_msg(
            format!("/library/open#q{id}"),
            &fixable(&e).ok_or(e)?,
        )),
    }
}

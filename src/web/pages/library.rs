//! Library: everything you know and want to know, by namespace (deck).
//! All lists each namespace's docs with how many questions and open
//! questions each holds, and what is in no doc. Open lists every open
//! question, the ones ready to answer first, with a field to ask a new
//! one; each is answered, dropped or put in a doc right where it is.

use std::collections::HashMap;

use crate::service::{
    Counts, DocFilter, DocSummary, Offer, OpenQuestion, Readiness,
};
#[allow(
    clippy::wildcard_imports,
    reason = "a page sees the shared web plumbing and its sibling pages, as when they were one file"
)]
use crate::web::*;

/// How many ready open questions Open shows on top.
const READY_SHOWN: usize = 3;

/// The two tabs under the title.
fn tabs(open: bool) -> Markup {
    html! {
        nav.tabs aria-label="Library" {
            a href="/library" aria-current=[(!open).then_some("page")] { "All" }
            a href="/library/open" aria-current=[open.then_some("page")] { "Open" }
        }
    }
}

/// The page title, with the two things a Library can grow by.
fn head(new_doc: &str, can_add: bool) -> Markup {
    html! {
        div.lib-head {
            h1 { "Library" }
            @if can_add {
                p.lib-new {
                    a href=(new_doc) { "New doc" }
                    a href="/decks/new" { "New namespace" }
                }
            }
        }
    }
}

/// A doc's or a deck's counts, as Library shows them: "14 · 1".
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
    deck: Option<i64>,
}

/// The old address of the docs list leads to Library.
pub(crate) async fn docs_moved(Query(q): Query<LibraryQuery>) -> Response {
    let mut to = "/library".to_string();
    let mut sep = '?';
    if let Some(t) = q.tag.filter(|t| !t.trim().is_empty()) {
        to.push_str(&format!("{sep}tag={}", urlenc(&t)));
        sep = '&';
    }
    if let Some(d) = q.deck {
        to.push_str(&format!("{sep}deck={d}"));
    }
    Redirect::permanent(&to).into_response()
}

pub(crate) async fn library_page(
    State(app): State<AppState>,
    user: WebUser,
    Flash(msg): Flash,
    Query(q): Query<LibraryQuery>,
) -> WebResult {
    let access = user.access();
    let tag =
        q.tag.filter(|t| !t.trim().is_empty()).map(|t| t.trim().to_lowercase());
    let filter = DocFilter { deck_id: q.deck, tag: tag.clone() };
    let (docs, tags, decks, numbers) = tokio::try_join!(
        app.docs(&access, &filter),
        app.doc_tags(&access),
        app.decks(&access),
        app.library_counts(&access),
    )?;
    let mut decks = open_decks(decks, q.deck);
    decks.sort_by_key(|d| deck_plain(&d.name).to_lowercase());
    let mut by_deck: HashMap<i64, Vec<&DocSummary>> = HashMap::new();
    for d in &docs {
        by_deck.entry(d.deck_id).or_default().push(d);
    }
    for list in by_deck.values_mut() {
        list.sort_by_key(|d| d.title.to_lowercase());
    }
    // A namespace shows when it has a doc, or (unfiltered) anything else.
    let shown: Vec<(&Deck, &[&DocSummary], Option<Counts>)> = decks
        .iter()
        .filter(|d| q.deck.is_none_or(|id| id == d.id))
        .filter_map(|d| {
            let list = by_deck.get(&d.id).map_or(&[][..], Vec::as_slice);
            let loose =
                numbers.loose.get(&d.id).copied().filter(|c| {
                    tag.is_none() && (c.questions > 0 || c.open > 0)
                });
            (!list.is_empty() || loose.is_some()).then_some((d, list, loose))
        })
        .collect();
    let new_href = q.deck.map_or_else(
        || "/docs/new".to_string(),
        |d| format!("/docs/new?deck={d}"),
    );
    Ok(layout_in(
        Nav::Library,
        "Library",
        Some(&user.0),
        html! {
            (flash(msg.as_deref()))
            (head(&new_href, !decks.is_empty()))
            (tabs(false))
            @if !tags.is_empty() {
                nav.doc-tags aria-label="Tags" {
                    @for (t, n) in &tags {
                        a href=(format!("/library?tag={}", urlenc(t))) aria-current=[(tag.as_deref() == Some(t.as_str())).then_some("page")] title=(count(*n, "doc")) { (t) }
                    }
                }
            }
            @if let Some(t) = &tag {
                p.lede { "Docs tagged " span.tag-name { (t) } ". " a href="/library" { "Everything" } }
            }
            @if decks.is_empty() {
                p.muted { "Everything lives in a namespace. " a href="/decks/new" { "Make a namespace" } " first." }
            } @else if shown.is_empty() {
                p.muted { @if tag.is_some() { "No doc has this tag." } @else { "Nothing here yet. Add a question, or write a doc." } }
            }
            @for (deck, list, loose) in &shown {
                section.shelf {
                    div.shelf-head {
                        h2.label { a href=(format!("/decks/{}", deck.id)) { (deck_plain(&deck.name)) } }
                        span.kicker aria-hidden="true" { "Questions · open" }
                    }
                    ul.list.shelf-list {
                        @for d in *list {
                            li { a.row href=(format!("/docs/{}", d.id)) {
                                span.mark.doc aria-hidden="true" {}
                                span.grow { (d.title) }
                                (counts(numbers.docs.get(&d.id).copied().unwrap_or_default()))
                            } }
                        }
                        @if let Some(c) = loose {
                            li { a.row href=(format!("/decks/{}", deck.id)) {
                                span.mark.q aria-hidden="true" {}
                                span.grow.muted { "Without a doc" }
                                (counts(*c))
                            } }
                        }
                    }
                }
            }
        },
    )
    .into_response())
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
) -> WebResult {
    let access = user.access();
    let all = DocFilter::default();
    let (offers, decks, docs, last) = tokio::try_join!(
        app.offers(&access),
        app.decks(&access),
        app.docs(&access, &all),
        app.last_used_deck(&access),
    )?;
    let decks = open_decks(decks, None);
    let titles: HashMap<i64, &str> =
        docs.iter().map(|d| (d.id, d.title.as_str())).collect();
    let t = now();
    let (ready, rest): (Vec<&Offer>, Vec<&Offer>) = {
        let mut ready = Vec::new();
        let mut rest = Vec::new();
        for o in &offers {
            if o.readiness.is_ready() && ready.len() < READY_SHOWN {
                ready.push(o);
            } else {
                rest.push(o);
            }
        }
        (ready, rest)
    };
    let mut sorted = decks.clone();
    sorted.sort_by_key(|d| deck_plain(&d.name).to_lowercase());
    let groups: Vec<(&Deck, Vec<&Offer>)> = sorted
        .iter()
        .filter_map(|d| {
            let mut list: Vec<&Offer> = rest
                .iter()
                .copied()
                .filter(|o| o.question.deck_id == d.id)
                .collect();
            list.sort_by_key(|o| {
                (o.question.doc_id.is_none(), o.question.created_at)
            });
            (!list.is_empty()).then_some((d, list))
        })
        .collect();
    let into = last.or_else(|| decks.first().map(|d| d.id));
    Ok(layout_in(
        Nav::Library,
        "Open questions",
        Some(&user.0),
        html! {
            (flash(msg.as_deref()))
            (head("/docs/new", !decks.is_empty()))
            (tabs(true))
            @if decks.is_empty() {
                p.muted { "Open questions live in namespaces. " a href="/decks/new" { "Make a namespace" } " first." }
            } @else {
                form.ask method="post" action="/library/open" {
                    label.sr-only for="ask" { "Ask a question" }
                    input #ask type="text" name="front" required autofocus placeholder="Ask something you want to be able to answer";
                    span.select {
                        select name="deck_id" aria-label="In" {
                            @for d in &decks { option value=(d.id) selected[Some(d.id) == into] { (deck_plain(&d.name)) } }
                        }
                    }
                    button.btn.primary type="submit" { "Ask" }
                }
            }
            @if offers.is_empty() && !decks.is_empty() {
                p.muted { "No open questions. Ask one above, or leave the answer empty when you add a question." }
            }
            @if !ready.is_empty() {
                section.shelf {
                    h2.label { "Ready" }
                    @for o in &ready { (open_row(o, &titles, t, "/library/open")) }
                }
            }
            @for (deck, list) in &groups {
                section.shelf {
                    h2.label { (deck_plain(&deck.name)) }
                    @for o in list { (open_row(o, &titles, t, "/library/open")) }
                }
            }
            @if !offers.is_empty() {
                p.faint.small.open-foot { "Click a question to answer it here. Drop one when it no longer interests you. No due dates, nothing overdue." }
            }
        },
    )
    .into_response())
}

#[derive(Deserialize)]
pub(crate) struct AskForm {
    deck_id: i64,
    front: String,
}

pub(crate) async fn library_ask(
    State(app): State<AppState>,
    user: WebUser,
    Form(f): Form<AskForm>,
) -> WebResult {
    let access = user.access();
    match app.add_open_question(&access, f.deck_id, &f.front).await {
        Ok(_) => Ok(redirect_msg(
            "/library/open",
            "Asked. It waits here until it has an answer.",
        )),
        Err(e) => Ok(redirect_msg("/library/open", &fixable(&e).ok_or(e)?)),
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
